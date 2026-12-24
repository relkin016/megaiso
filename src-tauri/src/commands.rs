//! Tauri-команди: тонкий шар між frontend та доменною логікою.

use crate::domain::bootspec;
use crate::domain::devices::{self, BlockDevice};
use crate::domain::guard::{self, Assessment};
use crate::domain::hashing::Algos;
use crate::domain::iso9660::IsoInfo;
use crate::domain::plan::{self, BuildFacts, BuildOptions, BuildPlan, IsoFormat, WritePlan, WriteRequest};
use crate::domain::session::{BaseEntry, ChangeSummary, DirTreeNode, NodeId, NodeView, Session};
use crate::error::{lock, AppError, AppResult};
use crate::helper::{self, HelperJob};
use crate::image::{self, ImageKind, OpenedImage};
use crate::jobs::{self, BuildJob, ExtractItem};
use crate::system::{self, DirListing, Place};
use crate::tasks::{LogLine, TaskInfo, TaskManager};
use crate::tools::{self, Tool, ToolStatus};
use crate::wim::{self, ComposeRequest, WimInfo};
use crate::writer;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, State};

pub struct SessionState {
    pub session: Session,
    pub base: Option<Arc<OpenedImage>>,
}

pub struct AppState {
    pub session: Mutex<Option<SessionState>>,
    pub tasks: Arc<TaskManager>,
}

impl Default for AppState {
    fn default() -> Self {
        Self { session: Mutex::new(None), tasks: TaskManager::new() }
    }
}

fn with_session<T>(state: &AppState, f: impl FnOnce(&mut SessionState) -> AppResult<T>) -> AppResult<T> {
    let mut g = lock(&state.session);
    let s = g.as_mut().ok_or_else(|| AppError::with_hint("Образ не відкрито", "Відкрийте ISO або створіть новий образ"))?;
    f(s)
}

// ============================ Загальне ============================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: String,
    platform: String,
    arch: String,
    privileged: bool,
    can_elevate: bool,
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: writer::APP_VERSION.into(),
        platform: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        privileged: tools::is_privileged(),
        can_elevate: tools::can_elevate(),
    }
}

#[tauri::command]
pub fn tools_status() -> Vec<ToolStatus> {
    tools::status_all()
}

#[tauri::command]
pub fn fs_list(path: String, show_hidden: bool) -> AppResult<DirListing> {
    system::list_dir(&path, show_hidden)
}

#[tauri::command]
pub fn fs_places() -> Vec<Place> {
    system::places()
}

#[tauri::command]
pub fn fs_home() -> String {
    dirs::home_dir().map(|p| p.display().to_string()).unwrap_or_else(|| "/".into())
}

#[tauri::command]
pub fn save_text_file(path: String, content: String) -> AppResult<()> {
    std::fs::write(&path, content).map_err(|e| AppError::new(format!("Не вдалося зберегти {path}: {e}")))
}

// ============================ Сесія ============================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    volume_id: String,
    base_path: Option<String>,
    base_size: Option<u64>,
    kind: String,
    iso: Option<IsoInfo>,
    warnings: Vec<String>,
    summary: ChangeSummary,
    /// Архітектури, під які образ завантажується (за EFI-завантажувачами): x64, ARM64…
    arches: Vec<String>,
}

fn info_of(s: &SessionState) -> SessionInfo {
    SessionInfo {
        volume_id: s.session.volume_id.clone(),
        base_path: s.base.as_ref().map(|b| b.path.display().to_string()),
        base_size: s.base.as_ref().map(|b| b.file_size),
        kind: match s.base.as_ref().map(|b| &b.kind) {
            None => "new".into(),
            Some(ImageKind::Iso9660) => "iso9660".into(),
            Some(ImageKind::Udf(r)) => format!("udf:{r}"),
            Some(ImageKind::SevenZip(f)) => format!("7z:{f}"),
        },
        iso: s.base.as_ref().and_then(|b| b.iso.clone()),
        warnings: s.base.as_ref().map(|b| b.warnings.clone()).unwrap_or_default(),
        summary: s.session.summary(),
        arches: s.base.as_ref().map(|b| crate::domain::grub::arches(&b.paths())).unwrap_or_default(),
    }
}

#[tauri::command]
pub fn session_new(state: State<'_, AppState>, volume_id: String) -> SessionInfo {
    let vid = if volume_id.trim().is_empty() { "NEW_IMAGE".to_string() } else { volume_id };
    let s = SessionState { session: Session::new_empty(&vid), base: None };
    let info = info_of(&s);
    *lock(&state.session) = Some(s);
    info
}

#[tauri::command]
pub async fn session_open(state: State<'_, AppState>, app: AppHandle, path: String) -> AppResult<SessionInfo> {
    let p = PathBuf::from(&path);
    let img = tauri::async_runtime::spawn_blocking(move || image::open_image(&p))
        .await
        .map_err(|e| AppError::new(e.to_string()))??;
    let entries: Vec<BaseEntry> = img
        .entries
        .iter()
        .map(|e| BaseEntry { path: e.path.clone(), is_dir: e.is_dir, size: e.size, mtime: e.mtime })
        .collect();
    let session = Session::from_base(&img.label(), &entries);
    state.tasks.log(&app, "info", None, format!("Відкрито {path}: {} записів", img.entries.len()));
    for w in &img.warnings {
        state.tasks.log(&app, "warn", None, w.clone());
    }
    let s = SessionState { session, base: Some(Arc::new(img)) };
    let info = info_of(&s);
    *lock(&state.session) = Some(s);
    Ok(info)
}

#[tauri::command]
pub fn session_close(state: State<'_, AppState>) {
    *lock(&state.session) = None;
}

#[tauri::command]
pub fn session_info(state: State<'_, AppState>) -> Option<SessionInfo> {
    lock(&state.session).as_ref().map(info_of)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Crumb {
    id: NodeId,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirView {
    dir_id: NodeId,
    path: String,
    crumbs: Vec<Crumb>,
    entries: Vec<NodeView>,
    summary: ChangeSummary,
}

#[tauri::command]
pub fn session_list(state: State<'_, AppState>, dir_id: NodeId) -> AppResult<DirView> {
    with_session(&state, |s| {
        let entries = s.session.list(dir_id).map_err(AppError::new)?;
        Ok(DirView {
            dir_id,
            path: s.session.path_of(dir_id),
            crumbs: s.session.breadcrumbs(dir_id).into_iter().map(|(id, name)| Crumb { id, name }).collect(),
            entries,
            summary: s.session.summary(),
        })
    })
}

#[tauri::command]
pub fn session_tree(state: State<'_, AppState>) -> AppResult<DirTreeNode> {
    with_session(&state, |s| Ok(s.session.dir_tree()))
}

#[tauri::command]
pub fn session_add(state: State<'_, AppState>, app: AppHandle, dir_id: NodeId, paths: Vec<String>) -> AppResult<Vec<String>> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let warnings = with_session(&state, |s| s.session.add_host_paths(dir_id, &paths).map_err(AppError::new))?;
    state.tasks.log(&app, "info", None, format!("Додано елементів: {}", paths.len()));
    for w in &warnings {
        state.tasks.log(&app, "warn", None, w.clone());
    }
    Ok(warnings)
}

#[tauri::command]
pub fn session_mkdir(state: State<'_, AppState>, dir_id: NodeId, name: String) -> AppResult<NodeId> {
    with_session(&state, |s| s.session.mkdir(dir_id, &name).map_err(AppError::new))
}

#[tauri::command]
pub fn session_rename(state: State<'_, AppState>, id: NodeId, name: String) -> AppResult<()> {
    with_session(&state, |s| s.session.rename(id, &name).map_err(AppError::new))
}

#[tauri::command]
pub fn session_delete(state: State<'_, AppState>, ids: Vec<NodeId>) -> AppResult<usize> {
    with_session(&state, |s| s.session.delete(&ids).map_err(AppError::new))
}

#[tauri::command]
pub fn session_restore(state: State<'_, AppState>, ids: Vec<NodeId>) -> AppResult<usize> {
    with_session(&state, |s| s.session.restore(&ids).map_err(AppError::new))
}

#[tauri::command]
pub fn session_set_label(state: State<'_, AppState>, label: String) -> AppResult<()> {
    if label.chars().count() > 32 {
        return Err(AppError::new("Мітка тому не може бути довшою за 32 символи"));
    }
    with_session(&state, |s| {
        s.session.volume_id = label;
        Ok(())
    })
}

// ============================ Збірка ============================

/// Завантаження за каталогом El Torito вихідного образу.
pub fn catalog_boot(b: &OpenedImage, live: &[String]) -> bootspec::BootSpec {
    let files: Vec<bootspec::CatalogFile> = b
        .boot_files()
        .into_iter()
        .map(|f| bootspec::CatalogFile {
            platform: f.entry.platform,
            media: f.entry.media,
            sectors: f.entry.sectors,
            path: f.path,
            info_table: f.info_table,
            hidden: f.hidden.map(|x| (x.pos, x.len)),
        })
        .collect();
    bootspec::from_catalog(&files, b.boot_catalog_path().as_deref(), live)
}

struct PreparedBuild {
    plan: BuildPlan,
    ops: Vec<crate::domain::session::XOp>,
    format: IsoFormat,
    boot: bootspec::BootSpec,
}

fn compute_build_plan(s: &SessionState, opts: &BuildOptions) -> PreparedBuild {
    let ops = s.session.edit_ops();
    let out = PathBuf::from(&opts.output);
    let out_dir = out.parent().map(Path::to_path_buf).unwrap_or_default();
    let base = s.base.as_ref();
    let live: Vec<String> = s.session.live_paths().into_keys().collect();
    let base_has_udf = base.is_some_and(|b| b.is_udf());
    let format = plan::resolve_format(
        opts.format,
        base_has_udf,
        base.is_some(),
        bootspec::looks_like_windows(&live),
        s.session.largest_file(),
    );
    let boot = bootspec::choose(bootspec::detect(&live, opts.efi_no_prompt), base.map(|b| catalog_boot(b, &live)));
    let tool = match format {
        IsoFormat::Udf => jobs::detect_udf_tool().map(|(t, _)| t.name().to_string()),
        _ => tools::require(Tool::Xorriso).map(|_| "xorriso".to_string()),
    }
    .map_err(|e| (e.message, e.hint.unwrap_or_default()));
    let facts = BuildFacts {
        has_base: base.is_some(),
        base_path: base.map(|b| b.path.display().to_string()),
        base_is_iso: base.is_some_and(|b| b.xorriso_indev_ok()),
        base_has_boot: base.and_then(|b| b.iso.as_ref()).is_some_and(|i| i.has_el_torito),
        base_has_udf,
        base_content_size: base.map(|b| b.content_size()).unwrap_or(0),
        summary: s.session.summary(),
        largest_file: s.session.largest_file(),
        missing_sources: s.session.missing_sources(),
        format,
        tool,
        boot: boot.clone(),
        non_bmp_names: live.iter().filter(|p| jobs::has_non_bmp(p.rsplit('/').next().unwrap_or(""))).count(),
        output_exists: out.exists(),
        output_dir_exists: out_dir.is_dir(),
        output_dir_writable: out_dir.is_dir() && system::dir_writable(&out_dir),
        free_space: system::free_space(&out_dir),
        op_count: ops.len(),
    };
    let preview: Vec<String> = ops.iter().take(300).map(|o| o.describe()).collect();
    PreparedBuild { plan: plan::plan_build(opts, &facts, preview), ops, format, boot }
}

#[tauri::command]
pub fn build_plan(state: State<'_, AppState>, opts: BuildOptions) -> AppResult<BuildPlan> {
    with_session(&state, |s| Ok(compute_build_plan(s, &opts).plan))
}

#[tauri::command]
pub fn build_start(state: State<'_, AppState>, app: AppHandle, opts: BuildOptions) -> AppResult<u64> {
    let (prep, base) = with_session(&state, |s| {
        s.session.volume_id = opts.volume_id.clone();
        Ok((compute_build_plan(s, &opts), s.base.clone()))
    })?;
    if !prep.plan.can_proceed {
        return Err(AppError::new("Збірку заблоковано перевірками — відкрийте попередній перегляд"));
    }
    let name = Path::new(&opts.output).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let job = BuildJob { opts, base, ops: prep.ops, estimated: prep.plan.estimated_size, format: prep.format, boot: prep.boot };
    Ok(state.tasks.spawn(&app, "build", format!("Збірка {name}"), true, move |ctx| jobs::run_build(ctx, job)))
}

// ============================ WIM / ESD ============================

#[tauri::command]
pub async fn wim_info(path: String) -> AppResult<WimInfo> {
    tauri::async_runtime::spawn_blocking(move || wim::info(Path::new(&path)))
        .await
        .map_err(|e| AppError::new(e.to_string()))?
}

#[tauri::command]
pub fn wim_compose(state: State<'_, AppState>, app: AppHandle, req: ComposeRequest) -> AppResult<u64> {
    wim::validate(&req).map_err(AppError::new)?;
    tools::require(Tool::Wimlib)?;
    let name = Path::new(&req.output).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(state.tasks.spawn(&app, "wim", format!("WIM/ESD → {name}"), true, move |ctx| wim::run_compose(ctx, req)))
}

#[tauri::command]
pub fn wim_default_names(items: Vec<(String, String)>) -> Vec<String> {
    wim::default_names(&items)
}

/// Замінює файл образу (наприклад, sources/install.wim) локальним файлом, можливо з іншим іменем
/// (install.wim → install.esd): старий елемент позначається видаленим, новий додається поруч.
#[tauri::command]
pub fn session_replace_file(state: State<'_, AppState>, id: NodeId, host_path: String) -> AppResult<()> {
    with_session(&state, |s| s.session.replace_with_host(id, Path::new(&host_path)).map_err(AppError::new))
}

/// Шлях у системному тимчасовому каталозі для проміжних файлів (розпакований WIM тощо).
#[tauri::command]
pub fn temp_dir() -> AppResult<String> {
    let d = std::env::temp_dir().join(format!("megaiso-{}", std::process::id()));
    std::fs::create_dir_all(&d)?;
    Ok(d.display().to_string())
}

// ============================ Розпакування ============================

#[tauri::command]
pub fn extract_start(state: State<'_, AppState>, app: AppHandle, ids: Vec<NodeId>, dest_dir: String) -> AppResult<u64> {
    let (items, base) = with_session(&state, |s| {
        let mut items = Vec::new();
        for id in &ids {
            let n = s.session.node(*id).ok_or_else(|| AppError::new(format!("Елемент #{id} не знайдено")))?;
            if s.session.is_deleted(*id) {
                continue;
            }
            items.push(ExtractItem {
                name: n.name.clone(),
                source: s.session.extract_source(*id).map_err(AppError::new)?,
                size: s.session.subtree_size(*id),
            });
        }
        Ok((items, s.base.clone()))
    })?;
    if items.is_empty() {
        return Err(AppError::new("Немає елементів для витягування"));
    }
    let title = if items.len() == 1 { format!("Витягування {}", items[0].name) } else { format!("Витягування {} елементів", items.len()) };
    let dest = PathBuf::from(dest_dir);
    Ok(state.tasks.spawn(&app, "extract", title, true, move |ctx| jobs::run_extract(ctx, base, items, dest)))
}

// ============================ Хеші та порівняння ============================

#[tauri::command]
pub fn hash_start(state: State<'_, AppState>, app: AppHandle, paths: Vec<String>, algos: Algos, expected: Option<String>) -> AppResult<u64> {
    if paths.is_empty() {
        return Err(AppError::new("Не вибрано файлів"));
    }
    let title = if paths.len() == 1 {
        format!("Хеш {}", Path::new(&paths[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    } else {
        format!("Хеші {} файлів", paths.len())
    };
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    Ok(state.tasks.spawn(&app, "hash", title, false, move |ctx| jobs::run_hash(ctx, paths, algos, expected)))
}

#[tauri::command]
pub fn compare_start(state: State<'_, AppState>, app: AppHandle, a: String, b: String, deep: bool) -> AppResult<u64> {
    let title = format!(
        "Порівняння {} ↔ {}",
        Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        Path::new(&b).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    );
    Ok(state.tasks.spawn(&app, "compare", title, false, move |ctx| jobs::run_compare(ctx, a.into(), b.into(), deep)))
}

// ============================ Пристрої та запис ============================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicesView {
    disks: Vec<BlockDevice>,
    assessments: BTreeMap<String, Assessment>,
}

#[tauri::command]
pub async fn devices_list() -> AppResult<DevicesView> {
    let disks = tauri::async_runtime::spawn_blocking(system::list_block_devices)
        .await
        .map_err(|e| AppError::new(e.to_string()))??;
    let mut assessments = BTreeMap::new();
    for d in &disks {
        for dev in d.walk() {
            if dev.kind != devices::DevKind::Other {
                assessments.insert(dev.path.clone(), guard::assess(dev, d));
            }
        }
    }
    Ok(DevicesView { disks, assessments })
}

fn make_write_plan(req: &WriteRequest) -> AppResult<WritePlan> {
    let disks = system::list_block_devices()?;
    let (dev, disk) = devices::locate(&disks, &req.target_path)
        .ok_or_else(|| AppError::new(format!("Пристрій {} не знайдено — оновіть перелік", req.target_path)))?;
    let (facts, _) = writer::image_facts(Path::new(&req.image_path))?;
    let env = writer::env_facts(req, false);
    Ok(plan::plan_write(req, dev, disk, &facts, &env))
}

#[tauri::command]
pub async fn write_plan(req: WriteRequest) -> AppResult<WritePlan> {
    tauri::async_runtime::spawn_blocking(move || make_write_plan(&req))
        .await
        .map_err(|e| AppError::new(e.to_string()))?
}

#[tauri::command]
pub async fn write_start(state: State<'_, AppState>, app: AppHandle, req: WriteRequest, confirm: String) -> AppResult<u64> {
    let req2 = req.clone();
    let p = tauri::async_runtime::spawn_blocking(move || make_write_plan(&req2))
        .await
        .map_err(|e| AppError::new(e.to_string()))??;
    if !p.can_proceed {
        return Err(AppError::new("Запис заблоковано перевірками безпеки"));
    }
    if confirm.trim() != p.target.confirm_name {
        return Err(AppError::with_hint(
            "Підтвердження не збігається з іменем пристрою",
            format!("Введіть точно: {}", p.target.confirm_name),
        ));
    }
    let title = format!("Запис на {} ({})", p.target.confirm_name, plan::human(p.target.size));
    let job = HelperJob { req, confirm: p.target.confirm_name.clone(), expected_size: p.target.size };
    Ok(state.tasks.spawn(&app, "write", title, true, move |ctx| helper::run_privileged(ctx, job)))
}

// ============================ Задачі ============================

#[tauri::command]
pub fn tasks_list(state: State<'_, AppState>) -> Vec<TaskInfo> {
    state.tasks.list()
}

#[tauri::command]
pub fn task_cancel(state: State<'_, AppState>, id: u64) -> bool {
    state.tasks.cancel(id)
}

#[tauri::command]
pub fn tasks_clear(state: State<'_, AppState>) {
    state.tasks.clear_finished()
}

#[tauri::command]
pub fn logs_get(state: State<'_, AppState>) -> Vec<LogLine> {
    state.tasks.logs()
}
