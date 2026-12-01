//! Tauri-команди: тонкий шар між frontend та доменною логікою.

use crate::domain::devices::{self, BlockDevice};
use crate::domain::guard::{self, Assessment};
use crate::domain::hashing::Algos;
use crate::domain::iso9660::IsoInfo;
use crate::domain::plan::{self, BuildFacts, BuildOptions, BuildPlan, WritePlan, WriteRequest};
use crate::domain::session::{BaseEntry, ChangeSummary, DirTreeNode, NodeId, NodeView, Session};
use crate::error::{lock, AppError, AppResult};
use crate::helper::{self, HelperJob};
use crate::image::{self, ImageKind, OpenedImage};
use crate::jobs::{self, BuildJob, ExtractItem};
use crate::system::{self, DirListing, Place};
use crate::tasks::{LogLine, TaskInfo, TaskManager};
use crate::tools::{self, Tool, ToolStatus};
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
    privileged: bool,
    can_elevate: bool,
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: writer::APP_VERSION.into(),
        platform: std::env::consts::OS.into(),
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
}

fn info_of(s: &SessionState) -> SessionInfo {
    SessionInfo {
        volume_id: s.session.volume_id.clone(),
        base_path: s.base.as_ref().map(|b| b.path.display().to_string()),
        base_size: s.base.as_ref().map(|b| b.file_size),
        kind: match s.base.as_ref().map(|b| &b.kind) {
            None => "new".into(),
            Some(ImageKind::Iso9660) => "iso9660".into(),
            Some(ImageKind::SevenZip(f)) => format!("7z:{f}"),
        },
        iso: s.base.as_ref().and_then(|b| b.iso.clone()),
        warnings: s.base.as_ref().map(|b| b.warnings.clone()).unwrap_or_default(),
        summary: s.session.summary(),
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

fn compute_build_plan(s: &SessionState, opts: &BuildOptions) -> (BuildPlan, Vec<crate::domain::session::XOp>) {
    let ops = s.session.edit_ops();
    let out = PathBuf::from(&opts.output);
    let out_dir = out.parent().map(Path::to_path_buf).unwrap_or_default();
    let base = s.base.as_ref();
    let facts = BuildFacts {
        has_base: base.is_some(),
        base_path: base.map(|b| b.path.display().to_string()),
        base_is_iso: base.is_some_and(|b| b.xorriso_indev_ok()),
        base_has_boot: base.and_then(|b| b.iso.as_ref()).is_some_and(|i| i.has_el_torito),
        base_has_udf: base.and_then(|b| b.iso.as_ref()).is_some_and(|i| i.has_udf),
        base_content_size: base.map(|b| b.content_size()).unwrap_or(0),
        summary: s.session.summary(),
        largest_file: s.session.largest_file(),
        missing_sources: s.session.missing_sources(),
        xorriso: tools::require(Tool::Xorriso).map(|_| ()).map_err(|e| (e.message, e.hint.unwrap_or_default())),
        output_exists: out.exists(),
        output_dir_exists: out_dir.is_dir(),
        output_dir_writable: out_dir.is_dir() && system::dir_writable(&out_dir),
        free_space: system::free_space(&out_dir),
        op_count: ops.len(),
    };
    let preview: Vec<String> = ops.iter().take(300).map(|o| o.describe()).collect();
    (plan::plan_build(opts, &facts, preview), ops)
}

#[tauri::command]
pub fn build_plan(state: State<'_, AppState>, opts: BuildOptions) -> AppResult<BuildPlan> {
    with_session(&state, |s| Ok(compute_build_plan(s, &opts).0))
}

#[tauri::command]
pub fn build_start(state: State<'_, AppState>, app: AppHandle, opts: BuildOptions) -> AppResult<u64> {
    let (plan, ops, base) = with_session(&state, |s| {
        s.session.volume_id = opts.volume_id.clone();
        let (p, ops) = compute_build_plan(s, &opts);
        Ok((p, ops, s.base.clone()))
    })?;
    if !plan.can_proceed {
        return Err(AppError::new("Збірку заблоковано перевірками — відкрийте попередній перегляд"));
    }
    let name = Path::new(&opts.output).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let job = BuildJob { opts, base, ops, estimated: plan.estimated_size };
    Ok(state.tasks.spawn(&app, "build", format!("Збірка {name}"), true, move |ctx| jobs::run_build(ctx, job)))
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
