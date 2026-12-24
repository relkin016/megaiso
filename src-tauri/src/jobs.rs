//! Реалізація фонових задач: збірка ISO (xorriso / genisoimage з UDF / oscdimg) з SHA-256 результату,
//! розпакування, хеші, порівняння образів.

use crate::domain::compare::{self, FileSig};
use crate::domain::hashing::{self, Algos};
use crate::domain::iso9660;
use crate::domain::bootspec::BootSpec;
use crate::domain::plan::{human, BuildOptions, IsoFormat};
use crate::domain::session::{ExtractSource, XOp};
use crate::error::{AppError, AppResult};
use crate::image::{self, ImageKind, OpenedImage};
use crate::proc;
use crate::tasks::JobCtx;
use crate::tools::{self, Tool};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ============================ Збірка ISO ============================

/// Режим завантажувальних записів для `-boot_image any …`.
pub fn boot_mode(keep: bool, has_indev: bool, xorriso_version: Option<(u32, u32, u32)>) -> Option<&'static str> {
    if !has_indev {
        return None;
    }
    if !keep {
        return Some("discard");
    }
    // "replay" (з 1.5.4) відтворює і El Torito, і MBR/GPT гібридних образів.
    match xorriso_version {
        Some(v) if v >= (1, 5, 4) => Some("replay"),
        _ => Some("keep"),
    }
}

pub fn parse_xorriso_version(text: &str) -> Option<(u32, u32, u32)> {
    let line = text.lines().find(|l| l.trim_start().starts_with("xorriso "))?;
    let ver = line.split_whitespace().nth(1)?;
    let mut it = ver.split('.').map(|x| x.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

/// Формує аргументи xorriso (нативний режим команд, без shell).
/// `utf16_joliet` (xorriso ≥ 1.5): Joliet у UTF-16, тобто й символи поза BMP (емодзі тощо).
pub fn xorriso_args(
    indev: Option<&Path>,
    prefill: Option<&Path>,
    out: &Path,
    opts: &BuildOptions,
    boot: Option<&str>,
    ops: &[XOp],
    utf16_joliet: bool,
) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |s: &str| a.push(s.into());
    push("-report_about");
    push("UPDATE");
    push("-abort_on");
    push("FAILURE");
    push("-return_with");
    push("FAILURE");
    push("32");
    // Імена у UTF-8 незалежно від локалі; Rock Ridge зберігає їх як є, Joliet — у UTF-16.
    push("-local_charset");
    push("UTF-8");
    // Імена файлів не є шаблонами (файли з * ? [ у назві).
    push("-iso_rr_pattern");
    push("off");
    push("-disk_pattern");
    push("off");
    if let Some(i) = indev {
        a.push("-indev".into());
        a.push(format!("stdio:{}", i.display()).into());
    }
    a.push("-outdev".into());
    a.push(format!("stdio:{}", out.display()).into());
    // omit_version + no_force_dots: імена ISO 9660 без «;1» і без кінцевої крапки («BOOTMGR», а не «BOOTMGR.;1») —
    // завантажувачі Microsoft (CDBOOT/etfsboot) шукають BOOTMGR саме так.
    let rules = if utf16_joliet {
        "iso_9660_level=3:joliet_long_names:joliet_utf16:omit_version:no_force_dots"
    } else {
        "iso_9660_level=3:joliet_long_names:omit_version:no_force_dots"
    };
    for s in ["-compliance", rules, "-joliet", "on", "-rockridge", "on"] {
        a.push(s.into());
    }
    if !opts.volume_id.trim().is_empty() {
        a.push("-volid".into());
        a.push(opts.volume_id.trim().into());
    }
    if let Some(b) = boot {
        a.push("-boot_image".into());
        a.push("any".into());
        a.push(b.into());
    }
    if let Some(p) = prefill {
        a.push("-map".into());
        a.push(p.into());
        a.push("/".into());
    }
    for op in ops {
        a.extend(op.args());
    }
    // Без цього xorriso не пише образ, якщо змін немає (напр. перезбирання «як є» або лише UDF → ISO).
    a.push("-changes_pending".into());
    a.push("yes".into());
    a.push("-commit".into());
    a
}

/// Утиліта для збірки UDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UdfTool {
    /// cdrkit genisoimage (Debian/Ubuntu/Fedora; `mkisofs` у них — символьне посилання на нього).
    Genisoimage,
    /// cdrtools mkisofs (Schily): інший синтаксис UEFI-запису.
    SchilyMkisofs,
    /// oscdimg з Windows ADK.
    Oscdimg,
}

impl UdfTool {
    pub fn name(self) -> &'static str {
        match self {
            UdfTool::Genisoimage => "genisoimage",
            UdfTool::SchilyMkisofs => "mkisofs",
            UdfTool::Oscdimg => "oscdimg",
        }
    }
}

pub fn detect_udf_tool() -> AppResult<(UdfTool, PathBuf)> {
    if cfg!(windows) {
        if let Some(p) = tools::find(Tool::Oscdimg) {
            return Ok((UdfTool::Oscdimg, p));
        }
    }
    let exe = tools::find(Tool::Genisoimage).ok_or_else(|| {
        let hint = if cfg!(windows) { tools::install_hint(Tool::Oscdimg) } else { tools::install_hint(Tool::Genisoimage) };
        AppError::with_hint("Не знайдено genisoimage / mkisofs — потрібен для збірки ISO з UDF", hint)
    })?;
    let ver = proc::run_capture(proc::command(&exe).arg("-version")).map(|o| format!("{}{}", o.stdout, o.stderr)).unwrap_or_default();
    let tool = if ver.contains("genisoimage") || !ver.contains("Schilling") { UdfTool::Genisoimage } else { UdfTool::SchilyMkisofs };
    Ok((tool, exe))
}

/// Екранування pathspec для `-graft-points`: `\` і `=` мають спеціальне значення.
pub fn graft_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('=', "\\=")
}

/// Аргументи genisoimage / mkisofs: ISO 9660 level 3 + Joliet (103 символи) + Rock Ridge + UDF,
/// імена з UTF-8; El Torito BIOS + UEFI. Вміст береться з `-path-list` (корінь + graft-точки).
pub fn mkisofs_args(tool: UdfTool, path_list: &Path, out: &Path, volume_id: &str, boot: Option<&BootSpec>) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |s: &str| a.push(s.into());
    // -N -d: імена ISO 9660 без «;1» і кінцевої крапки (CDBOOT/etfsboot шукає саме «BOOTMGR»).
    for s in ["-iso-level", "3", "-N", "-d", "-udf"] {
        push(s);
    }
    if tool == UdfTool::Genisoimage {
        // Файли > 4 ГБ: у UDF — повний розмір, у ISO 9660 — обмежений (як у робочій команді для Windows).
        push("-allow-limited-size");
    }
    for s in ["-J", "-joliet-long", "-r", "-input-charset", "utf-8"] {
        push(s);
    }
    let vid = volume_id.trim();
    if !vid.is_empty() {
        push("-V");
        push(vid);
    }
    push("-o");
    a.push(out.into());
    let mut push = |s: &str| a.push(s.into());
    if let Some(b) = boot {
        let catalog = b.bios.as_ref().map(|x| (x.catalog.clone(), x.hide_catalog)).unwrap_or(("boot.catalog".into(), true));
        if let Some(bios) = &b.bios {
            push("-b");
            push(&bios.image);
            match bios.media {
                0 => {
                    push("-no-emul-boot");
                    push("-boot-load-size");
                    push(&bios.load_size.to_string());
                }
                4 => push("-hard-disk-boot"),
                _ => {} // емуляція дискети — типовий режим mkisofs
            }
            if bios.info_table {
                push("-boot-info-table");
            }
        }
        for h in &b.hidden {
            for flag in ["-hide", "-hide-joliet"] {
                push(flag);
                push(&h.path);
            }
        }
        push("-c");
        push(&catalog.0);
        if catalog.1 {
            push("-hide");
            push(&catalog.0);
            push("-hide-joliet");
            push(&catalog.0);
        }
        if let Some(efi) = &b.efi {
            if b.bios.is_some() {
                push("-eltorito-alt-boot");
            }
            match tool {
                UdfTool::SchilyMkisofs => {
                    push("-eltorito-platform");
                    push("efi");
                    push("-b");
                    push(efi);
                }
                _ => {
                    push("-e");
                    push(efi);
                }
            }
            push("-no-emul-boot");
        }
    }
    push("-graft-points");
    push("-path-list");
    a.push(path_list.into());
    a
}

/// Аргументи oscdimg (як у документації Microsoft для інсталяційних образів).
pub fn oscdimg_args(tree: &Path, out: &Path, volume_id: &str, boot: Option<&BootSpec>) -> Vec<OsString> {
    let host = |rel: &str| tree.join(rel.replace('/', "\\")).display().to_string();
    let mut a: Vec<OsString> = vec!["-m".into(), "-o".into(), "-u2".into(), "-udfver102".into(), "-h".into()];
    let vid = volume_id.trim();
    if !vid.is_empty() {
        a.push(format!("-l{vid}").into());
    }
    if let Some(b) = boot {
        let mut entries = Vec::new();
        if let Some(bios) = &b.bios {
            entries.push(format!("p0,e,b{}", host(&bios.image)));
        }
        if let Some(efi) = &b.efi {
            entries.push(format!("pEF,e,b{}", host(efi)));
        }
        if !entries.is_empty() {
            a.push(format!("-bootdata:{}#{}", entries.len(), entries.join("#")).into());
        }
    }
    a.push(tree.into());
    a.push(out.into());
    a
}

/// Явні записи El Torito для xorriso (коли `replay` неможливий — напр. приховані образи у вихідному ISO).
/// Шляхи — в образі; `load_size` у xorriso задається в байтах.
pub fn xorriso_boot_args(boot: &BootSpec) -> Vec<OsString> {
    let mut v: Vec<String> = Vec::new();
    let catalog = boot.bios.as_ref().map(|x| (x.catalog.clone(), x.hide_catalog)).unwrap_or(("boot.catalog".into(), true));
    let mut bi = |s: String| {
        v.push("-boot_image".into());
        v.push("any".into());
        v.push(s);
    };
    bi(format!("cat_path=/{}", catalog.0));
    if catalog.1 {
        bi("cat_hidden=on".into());
    }
    if let Some(b) = &boot.bios {
        bi(format!("bin_path=/{}", b.image));
        bi("platform_id=0x00".into());
        match b.media {
            0 => {
                bi("emul_type=no_emulation".into());
                bi(format!("load_size={}", b.load_size.max(1) * 512));
            }
            4 => bi("emul_type=hard_disk".into()),
            _ => bi("emul_type=diskette".into()),
        }
        bi(format!("boot_info_table={}", if b.info_table { "on" } else { "off" }));
    }
    if let Some(e) = &boot.efi {
        if boot.bios.is_some() {
            bi("next".into());
        }
        bi(format!("efi_path=/{e}"));
    }
    v.into_iter().map(OsString::from).collect()
}

/// Витягує приховані завантажувальні образи з вихідного образу: `dest(шлях в образі)` → файл на диску.
fn extract_hidden_boot(base: &OpenedImage, boot: &BootSpec, dest: impl Fn(&str) -> PathBuf) -> AppResult<Vec<(String, PathBuf)>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut out = Vec::new();
    for h in &boot.hidden {
        let target = dest(&h.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut src = File::open(&base.path)?;
        src.seek(SeekFrom::Start(h.pos))?;
        let mut dst = File::create(&target)?;
        let n = std::io::copy(&mut src.by_ref().take(h.len), &mut dst)?;
        if n != h.len {
            return Err(AppError::new(format!("Прихований образ завантаження обрізаний: {} з {} байтів", n, h.len)));
        }
        out.push((h.path.clone(), target));
    }
    Ok(out)
}

/// Застосовує операції сесії до розпакованого дерева. Додані з диска файли/каталоги не копіюються,
/// а повертаються як graft-точки (шлях в образі → шлях на диску).
pub fn apply_ops_to_tree(tree: &Path, ops: &[XOp]) -> AppResult<Vec<(String, PathBuf)>> {
    let host = |p: &str| -> PathBuf {
        let mut h = tree.to_path_buf();
        for c in p.split('/').filter(|c| !c.is_empty()) {
            h.push(c);
        }
        h
    };
    let mut grafts = Vec::new();
    for op in ops {
        match op {
            XOp::Rm(p) => {
                let t = host(p);
                let r = if t.is_dir() { std::fs::remove_dir_all(&t) } else { std::fs::remove_file(&t) };
                if let Err(e) = r {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(AppError::new(format!("Не вдалося видалити {p} з тимчасового дерева: {e}")));
                    }
                }
            }
            XOp::Mv(a, b) => std::fs::rename(host(a), host(b)).map_err(|e| AppError::new(format!("Не вдалося перейменувати {a} → {b}: {e}")))?,
            XOp::Mkdir(p) => std::fs::create_dir_all(host(p))?,
            XOp::Map(h, p) => {
                if p.contains('\n') {
                    return Err(AppError::new(format!("Ім'я з переведенням рядка не підтримується: {p:?}")));
                }
                let t = host(p);
                if t.is_dir() {
                    std::fs::remove_dir_all(&t)?;
                } else if t.exists() {
                    std::fs::remove_file(&t)?;
                }
                grafts.push((p.trim_start_matches('/').to_string(), h.clone()));
            }
        }
    }
    Ok(grafts)
}

/// genisoimage / mkisofs пишуть імена Joliet і UDF у UCS-2: символи поза BMP (емодзі тощо) обрізають ім'я.
/// Замінюємо їх на «_», щоб ім'я збереглося повністю (Rock Ridge і xorriso таких обмежень не мають).
pub fn bmp_safe(name: &str) -> String {
    name.chars().map(|c| if (c as u32) > 0xFFFF { '_' } else { c }).collect()
}

pub fn has_non_bmp(name: &str) -> bool {
    name.chars().any(|c| (c as u32) > 0xFFFF)
}

/// Перейменовує в дереві все, що містить символи поза BMP; повертає кількість перейменувань.
fn bmp_sanitize_tree(dir: &Path) -> AppResult<usize> {
    let mut n = 0;
    for ent in std::fs::read_dir(dir)? {
        let ent = ent?;
        let mut path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        if has_non_bmp(&name) {
            let target = unique_dest(dir, &bmp_safe(&name));
            std::fs::rename(&path, &target)?;
            path = target;
            n += 1;
        }
        if std::fs::symlink_metadata(&path)?.is_dir() {
            n += bmp_sanitize_tree(&path)?;
        }
    }
    Ok(n)
}

pub struct BuildJob {
    pub opts: BuildOptions,
    pub base: Option<Arc<OpenedImage>>,
    pub ops: Vec<XOp>,
    pub estimated: u64,
    /// Остаточний формат (після автовибору).
    pub format: IsoFormat,
    /// Завантажувальні файли для UDF-збірки.
    pub boot: BootSpec,
}

struct RemoveOnDrop(PathBuf, bool);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if self.0.as_os_str().is_empty() {
            return;
        }
        if self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Контекст з перерахунком прогресу у піддіапазон [from, from + span].
pub struct Scaled<'a> {
    pub inner: &'a dyn JobCtx,
    pub from: f64,
    pub span: f64,
}

impl JobCtx for Scaled<'_> {
    fn id(&self) -> u64 {
        self.inner.id()
    }
    fn cancel_flag(&self) -> &std::sync::atomic::AtomicBool {
        self.inner.cancel_flag()
    }
    fn progress(&self, fraction: Option<f64>, message: String) {
        self.inner.progress(fraction.map(|f| self.from + self.span * f.clamp(0.0, 1.0)), message)
    }
    fn log(&self, level: &str, message: String) {
        self.inner.log(level, message)
    }
}

/// Частка прогресу, відведена на запис образу (решта — SHA-256 результату).
const BUILD_SHARE: f64 = 0.9;

pub fn run_build(ctx: &dyn JobCtx, job: BuildJob) -> AppResult<Value> {
    let out = PathBuf::from(&job.opts.output);
    let out_dir = out.parent().ok_or("некоректний шлях збереження")?.to_path_buf();
    let partial = PathBuf::from(format!("{}.megaiso-partial", out.display()));
    let _ = std::fs::remove_file(&partial);
    let mut partial_guard = RemoveOnDrop(partial.clone(), false);

    let phase = Scaled { inner: ctx, from: 0.0, span: BUILD_SHARE };
    let tool = match job.format {
        IsoFormat::Udf => build_udf(&phase, &job, &partial, &out_dir)?,
        _ => build_xorriso(&phase, &job, &partial, &out_dir)?,
    };

    let meta = std::fs::metadata(&partial).map_err(|_| AppError::new(format!("{tool} не створив вихідний файл")))?;
    if meta.len() == 0 {
        return Err(AppError::new(format!("{tool} створив порожній файл")));
    }
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    std::fs::rename(&partial, &out)?;
    partial_guard.0 = PathBuf::new();
    ctx.log(
        "success",
        format!("Образ збережено: {} ({}, оцінка була {})", out.display(), human(meta.len()), human(job.estimated)),
    );

    // SHA-256 зібраного образу.
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let hash_ctx = Scaled { inner: ctx, from: BUILD_SHARE, span: 1.0 - BUILD_SHARE };
    let sha256 = sha256_file(&hash_ctx, &out, &name)?;
    ctx.log("success", format!("SHA-256 {name}: {sha256}"));
    let mut sidecar = None;
    if job.opts.write_sidecar {
        let p = PathBuf::from(format!("{}.sha256", out.display()));
        match std::fs::write(&p, format!("{sha256}  {name}\n")) {
            Ok(()) => sidecar = Some(p.display().to_string()),
            Err(e) => ctx.log("warn", format!("Не вдалося записати {}: {e}", p.display())),
        }
    }
    Ok(json!({
        "path": out.display().to_string(),
        "size": meta.len(),
        "sha256": sha256,
        "sidecar": sidecar,
        "format": job.format.id(),
        "tool": tool,
    }))
}

pub fn sha256_file(ctx: &dyn JobCtx, path: &Path, label: &str) -> AppResult<String> {
    let total = std::fs::metadata(path)?.len().max(1);
    let mut done = 0u64;
    let f = File::open(path)?;
    let d = hashing::hash_reader(BufReader::with_capacity(1 << 20, f), Algos { sha256: true, md5: false }, |n| {
        done += n;
        ctx.progress(Some(done as f64 / total as f64), format!("SHA-256: {label}"));
        !ctx.cancelled()
    })
    .map_err(|e| if e.kind() == std::io::ErrorKind::Interrupted { AppError::cancelled() } else { e.into() })?;
    d.sha256.ok_or_else(|| AppError::new("SHA-256 не обчислено"))
}

/// Розпаковує весь вихідний образ у `dest` (прогрес 0..1 у межах `ctx`).
fn unpack_base(ctx: &dyn JobCtx, base: &OpenedImage, dest: &Path) -> AppResult<()> {
    let what = match &base.kind {
        ImageKind::Iso9660 => "ISO 9660".to_string(),
        ImageKind::Udf(r) => format!("UDF {r}"),
        ImageKind::SevenZip(f) => format!("{f}, через 7-Zip"),
    };
    ctx.log("info", format!("Розпакування вихідного образу ({what}) у тимчасовий каталог"));
    let total = base.content_size().max(1);
    let mut done = 0u64;
    image::extract(base, "/", dest, false, ctx.cancel_flag(), &mut |n, f| {
        done += n;
        ctx.progress(Some(done as f64 / total as f64), format!("Розпакування: {f}"));
        !ctx.cancelled()
    })
}

fn build_xorriso(ctx: &dyn JobCtx, job: &BuildJob, partial: &Path, out_dir: &Path) -> AppResult<&'static str> {
    let xorriso = tools::require(Tool::Xorriso)?;
    let version = proc::run_capture(proc::command(&xorriso).arg("-version"))
        .ok()
        .and_then(|o| parse_xorriso_version(&format!("{}\n{}", o.stdout, o.stderr)));
    ctx.log("info", format!("xorriso: {}", xorriso.display()));

    let mut indev: Option<PathBuf> = None;
    let mut prefill: Option<PathBuf> = None;
    let mut _stage_guard: Option<RemoveOnDrop> = None;
    let mut phase_start = 0.0;
    if let Some(base) = &job.base {
        if base.xorriso_indev_ok() {
            indev = Some(base.path.clone());
        } else {
            // Не-ISO 9660 джерело (UDF, архів): розпаковуємо цілком, потім той самий набір операцій поверх.
            let stage = out_dir.join(format!(".megaiso-repack-{}", ctx.id()));
            let _ = std::fs::remove_dir_all(&stage);
            _stage_guard = Some(RemoveOnDrop(stage.clone(), true));
            unpack_base(&Scaled { inner: ctx, from: 0.0, span: 0.4 }, base, &stage)?;
            prefill = Some(stage);
            phase_start = 0.4;
        }
    }
    ctx.check_cancel()?;

    let boot = boot_mode(job.opts.keep_boot, indev.is_some(), version);
    let utf16 = version.is_some_and(|v| v >= (1, 5, 0));
    let can_explicit = job.opts.keep_boot && job.boot.is_bootable() && job.base.is_some();
    let boot_dir = out_dir.join(format!(".megaiso-boot-{}", ctx.id()));
    let _boot_guard = RemoveOnDrop(boot_dir.clone(), true);
    // Записи El Torito явно (з каталогу вихідного образу; приховані образи витягуються у файли).
    let explicit_args = |indev: Option<&Path>| -> AppResult<Vec<OsString>> {
        let mut args =
            xorriso_args(indev, prefill.as_deref(), partial, &job.opts, indev.map(|_| "discard"), &job.ops, utf16);
        let commit = args.pop();
        let _ = std::fs::remove_dir_all(&boot_dir);
        if let Some(base) = &job.base {
            for (iso, host) in extract_hidden_boot(base, &job.boot, |p| boot_dir.join(p.replace('/', "_")))? {
                args.extend(["-map".into(), host.into_os_string(), format!("/{iso}").into()]);
                args.extend(["-hide".into(), "on".into(), format!("/{iso}").into(), "--".into()]);
            }
        }
        args.extend(xorriso_boot_args(&job.boot));
        args.extend(commit);
        ctx.log("info", format!("Завантаження El Torito (явно): {}", job.boot.describe()));
        Ok(args)
    };
    // Розпаковане дерево (не ISO 9660) — записів для replay немає, одразу явно.
    let mut args = if indev.is_none() && can_explicit {
        explicit_args(None)?
    } else {
        xorriso_args(indev.as_deref(), prefill.as_deref(), partial, &job.opts, boot, &job.ops, utf16)
    };
    ctx.log("info", format!("Запуск xorriso ({} операцій редагування, boot: {})", job.ops.len(), boot.unwrap_or("—")));
    let span = 1.0 - phase_start;
    let run = |args: &[OsString]| -> AppResult<(proc::ProcOutput, Vec<String>)> {
        let _ = std::fs::remove_file(partial);
        let mut cmd = proc::command(&xorriso);
        cmd.args(args);
        let mut problems: Vec<String> = Vec::new();
        let res = proc::run_streaming(cmd, ctx.cancel_flag(), |_, line| {
            if let Some(f) = proc::parse_percent(line) {
                ctx.progress(Some(phase_start + span * f), format!("Запис образу: {:.1}%", f * 100.0));
            } else if line.contains("FAILURE") || line.contains("SORRY") || line.contains("FATAL") {
                problems.push(line.to_string());
                ctx.log("error", line.to_string());
            } else if line.contains("WARNING") {
                ctx.log("warn", line.to_string());
            } else if line.contains("UPDATE") && line.contains("Writing") {
                ctx.progress(None, line.trim().to_string());
            }
        })?;
        Ok((res, problems))
    };
    let replaying = indev.is_some() && matches!(boot, Some("replay") | Some("keep"));
    let (mut res, mut problems) = run(&args)?;
    if !res.ok() && replaying && problems.iter().any(|p| p.contains("GPT") || p.contains("APM") || p.contains("overlap")) {
        // Гібриди MBR + GPT + APM/HFS+ (напр. Proxmox): libisofs не може відтворити розділ HFS+ разом з GPT.
        // Повторюємо без HFS+ — лишаються El Torito, MBR, GPT і EFI-розділ; втрачається лише завантаження на Mac.
        ctx.log("warn", "replay не зміг відтворити розмітку з розділом Apple HFS+ — повтор без HFS+/APM (BIOS, UEFI і USB-гібрид зберігаються)".into());
        let commit = args.pop();
        args.extend(["-hfsplus".into(), "off".into()]);
        args.extend(commit);
        (res, problems) = run(&args)?;
    }
    if !res.ok() && replaying && can_explicit && problems.iter().any(|p| p.to_lowercase().contains("el torito boot image")) {
        // Приховані образи завантаження (не файли ISO 9660, напр. WinPE з Grub4Dos) replay не відтворює.
        ctx.log("warn", "replay не зміг відтворити приховані образи завантаження — записи El Torito створюються явно".into());
        (res, problems) = run(&explicit_args(indev.as_deref())?)?;
    }
    if !res.ok() {
        let detail = if problems.is_empty() { res.error_tail() } else { problems.join("\n") };
        return Err(AppError::with_hint(
            format!("xorriso завершився з кодом {}: {detail}", res.code),
            "Перевірте лог задачі. Якщо видалено файли завантажувача — вимкніть «Зберегти завантажувальні записи»",
        ));
    }
    Ok("xorriso")
}

fn build_udf(ctx: &dyn JobCtx, job: &BuildJob, partial: &Path, out_dir: &Path) -> AppResult<&'static str> {
    let (tool, exe) = detect_udf_tool()?;
    ctx.log("info", format!("{}: {}", tool.name(), exe.display()));
    let work = out_dir.join(format!(".megaiso-udf-{}", ctx.id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let _work_guard = RemoveOnDrop(work.clone(), true);
    let tree = work.join("tree");
    std::fs::create_dir_all(&tree)?;

    let mut phase_start = 0.0;
    if let Some(base) = &job.base {
        unpack_base(&Scaled { inner: ctx, from: 0.0, span: 0.45 }, base, &tree)?;
        phase_start = 0.45;
    }
    ctx.check_cancel()?;
    let mut grafts = apply_ops_to_tree(&tree, &job.ops)?;
    if tool == UdfTool::Oscdimg && !grafts.is_empty() {
        // oscdimg не вміє graft-точок — копіюємо додані файли в дерево.
        let total: u64 = grafts.iter().map(|(_, h)| dir_size(h)).sum::<u64>().max(1);
        let mut done = 0u64;
        let copy_ctx = Scaled { inner: ctx, from: phase_start, span: 0.1 };
        for (iso, host) in grafts.drain(..) {
            copy_host(host.as_path(), &tree.join(iso.replace('/', std::path::MAIN_SEPARATOR_STR)), &copy_ctx, &mut done, total)?;
        }
        phase_start += 0.1;
    }
    if tool != UdfTool::Oscdimg {
        let renamed = bmp_sanitize_tree(&tree)?;
        let mut graft_renamed = 0;
        for (iso, _) in grafts.iter_mut() {
            if has_non_bmp(iso) {
                *iso = iso.split('/').map(bmp_safe).collect::<Vec<_>>().join("/");
                graft_renamed += 1;
            }
        }
        if renamed + graft_renamed > 0 {
            ctx.log(
                "warn",
                format!("Імен із символами поза BMP (емодзі тощо): {} — у Joliet/UDF ці символи замінено на «_»", renamed + graft_renamed),
            );
        }
    }
    let boot = (job.opts.keep_boot && job.boot.is_bootable()).then_some(&job.boot);
    if let Some(b) = boot {
        ctx.log("info", format!("Завантаження El Torito: {}", b.describe()));
        if let (Some(base), false) = (&job.base, b.hidden.is_empty()) {
            let got = extract_hidden_boot(base, b, |p| tree.join(p.replace('/', std::path::MAIN_SEPARATOR_STR)))?;
            ctx.log("info", format!("Витягнуто прихованих образів завантаження: {}", got.len()));
        }
    }
    let args = match tool {
        UdfTool::Oscdimg => oscdimg_args(&tree, partial, &job.opts.volume_id, boot),
        _ => {
            let list = work.join("paths.lst");
            let mut text = graft_escape(&tree.display().to_string());
            text.push('\n');
            for (iso, host) in &grafts {
                text.push_str(&format!("{}={}\n", graft_escape(iso), graft_escape(&host.display().to_string())));
            }
            std::fs::write(&list, text)?;
            mkisofs_args(tool, &list, partial, &job.opts.volume_id, boot)
        }
    };
    ctx.log("info", format!("Запуск {} (UDF, {} доданих елементів)", tool.name(), grafts.len()));
    let mut cmd = proc::command(&exe);
    cmd.args(&args);
    let span = 1.0 - phase_start;
    let mut problems: Vec<String> = Vec::new();
    let res = proc::run_streaming(cmd, ctx.cancel_flag(), |_, line| {
        let l = line.trim();
        if let Some(f) = proc::parse_percent(l) {
            ctx.progress(Some(phase_start + span * f), format!("Запис образу: {:.1}%", f * 100.0));
        } else if l.contains("rror") || l.starts_with("genisoimage:") || l.starts_with("mkisofs:") {
            problems.push(l.to_string());
            ctx.log("warn", l.to_string());
        }
    })?;
    if !res.ok() {
        let detail = if problems.is_empty() { res.error_tail() } else { problems.join("\n") };
        return Err(AppError::with_hint(
            format!("{} завершився з кодом {}: {detail}", tool.name(), res.code),
            "Перевірте лог задачі: найчастіше причина — відсутній файл завантажувача або нестача місця",
        ));
    }
    Ok(tool.name())
}

fn dir_size(p: &Path) -> u64 {
    match std::fs::metadata(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| dir_size(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

// ============================ Розпакування ============================

pub struct ExtractItem {
    pub name: String,
    pub source: ExtractSource,
    pub size: u64,
}

fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..10_000 {
        let p = dir.join(format!("{stem} ({n}){ext}"));
        if !p.exists() {
            return p;
        }
    }
    first
}

pub fn copy_host(src: &Path, dst: &Path, ctx: &dyn JobCtx, done: &mut u64, total: u64) -> AppResult<()> {
    ctx.check_cancel()?;
    let meta = std::fs::metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_host(&e.path(), &dst.join(e.file_name()), ctx, done, total)?;
        }
    } else {
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(src, dst)?;
        *done += meta.len();
        ctx.progress(Some(*done as f64 / total.max(1) as f64), format!("Копіювання: {}", src.display()));
    }
    Ok(())
}

pub fn run_extract(ctx: &dyn JobCtx, base: Option<Arc<OpenedImage>>, items: Vec<ExtractItem>, dest_dir: PathBuf) -> AppResult<Value> {
    std::fs::create_dir_all(&dest_dir)?;
    let total: u64 = items.iter().map(|i| i.size).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut written = Vec::new();
    let need_base = || base.as_deref().ok_or_else(|| AppError::new("Немає вихідного образу"));
    for item in items {
        let dst = unique_dest(&dest_dir, &item.name);
        match item.source {
            ExtractSource::Image(path) => {
                image::extract(need_base()?, &path, &dst, cfg!(windows), ctx.cancel_flag(), &mut |n, f| {
                    done += n;
                    ctx.progress(Some(done as f64 / total as f64), format!("Розпакування: {f}"));
                    !ctx.cancelled()
                })?;
            }
            ExtractSource::Host(p) => copy_host(&p, &dst, ctx, &mut done, total)?,
            ExtractSource::Mixed(list) => {
                for (rel, src) in list {
                    let target = if rel.is_empty() { dst.clone() } else { dst.join(&rel) };
                    match src {
                        None => std::fs::create_dir_all(&target)?,
                        Some(ExtractSource::Image(p)) => {
                            image::extract(need_base()?, &p, &target, cfg!(windows), ctx.cancel_flag(), &mut |n, f| {
                                done += n;
                                ctx.progress(Some(done as f64 / total as f64), format!("Розпакування: {f}"));
                                !ctx.cancelled()
                            })?;
                        }
                        Some(ExtractSource::Host(p)) => copy_host(&p, &target, ctx, &mut done, total)?,
                        Some(ExtractSource::Mixed(_)) => {}
                    }
                }
            }
        }
        ctx.log("info", format!("Витягнуто: {}", dst.display()));
        written.push(dst.display().to_string());
    }
    Ok(json!({ "dest": dest_dir.display().to_string(), "items": written }))
}

// ============================ Хеші ============================

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HashOutcome {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub md5: Option<String>,
    pub expected: Option<String>,
    pub expected_algo: Option<hashing::Algo>,
    pub expected_source: Option<String>,
    pub matches: Option<bool>,
}

pub fn run_hash(ctx: &dyn JobCtx, paths: Vec<PathBuf>, mut algos: Algos, expected: Option<String>) -> AppResult<Value> {
    let user_expected = expected.as_deref().filter(|s| !s.trim().is_empty()).map(|s| {
        hashing::parse_expected(s).ok_or_else(|| AppError::new("Очікуваний хеш має бути 64 (SHA-256) або 32 (MD5) шістнадцяткових символи"))
    });
    let user_expected = match user_expected {
        Some(r) => Some(r?),
        None => None,
    };
    if let Some((a, _)) = &user_expected {
        match a {
            hashing::Algo::Sha256 => algos.sha256 = true,
            hashing::Algo::Md5 => algos.md5 = true,
        }
    }
    let files: Vec<(PathBuf, u64)> = paths
        .into_iter()
        .filter_map(|p| std::fs::metadata(&p).ok().filter(|m| m.is_file()).map(|m| (p, m.len())))
        .collect();
    if files.is_empty() {
        return Err(AppError::new("Не вибрано жодного файлу (каталоги не хешуються)"));
    }
    let total: u64 = files.iter().map(|f| f.1).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut out = Vec::new();
    for (path, size) in files {
        let sidecar = hashing::find_sidecar(&path);
        let (exp_algo, exp, exp_src) = match (&user_expected, &sidecar) {
            (Some((a, h)), _) => (Some(*a), Some(h.clone()), Some("введено вручну".to_string())),
            (None, Some((a, h, src))) => (Some(*a), Some(h.clone()), Some(src.clone())),
            _ => (None, None, None),
        };
        let mut use_algos = algos;
        match exp_algo {
            Some(hashing::Algo::Sha256) => use_algos.sha256 = true,
            Some(hashing::Algo::Md5) => use_algos.md5 = true,
            None => {}
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let f = File::open(&path)?;
        let digests = hashing::hash_reader(BufReader::with_capacity(1 << 20, f), use_algos, |n| {
            done += n;
            ctx.progress(Some(done as f64 / total as f64), format!("Хешування: {name}"));
            !ctx.cancelled()
        })
        .map_err(|e| if e.kind() == std::io::ErrorKind::Interrupted { AppError::cancelled() } else { e.into() })?;
        let matches = match (exp_algo, &exp) {
            (Some(hashing::Algo::Sha256), Some(h)) => digests.sha256.as_ref().map(|d| d == h),
            (Some(hashing::Algo::Md5), Some(h)) => digests.md5.as_ref().map(|d| d == h),
            _ => None,
        };
        match matches {
            Some(true) => ctx.log("success", format!("{name}: хеш збігається ({})", exp_src.clone().unwrap_or_default())),
            Some(false) => ctx.log("error", format!("{name}: хеш НЕ збігається з {}", exp_src.clone().unwrap_or_default())),
            None => ctx.log("info", format!("{name}: SHA-256 {}", digests.sha256.clone().unwrap_or_else(|| "—".into()))),
        }
        out.push(HashOutcome {
            path: path.display().to_string(),
            size,
            sha256: digests.sha256,
            md5: digests.md5,
            expected: exp,
            expected_algo: exp_algo,
            expected_source: exp_src,
            matches,
        });
    }
    Ok(serde_json::to_value(out).unwrap_or(Value::Null))
}

// ============================ Порівняння ============================

pub fn run_compare(ctx: &dyn JobCtx, a: PathBuf, b: PathBuf, deep: bool) -> AppResult<Value> {
    ctx.progress(None, "Читання першого образу".into());
    let ia = image::open_image(&a)?;
    ctx.check_cancel()?;
    ctx.progress(None, "Читання другого образу".into());
    let ib = image::open_image(&b)?;
    let to_map = |img: &OpenedImage| -> BTreeMap<String, FileSig> {
        img.entries.iter().map(|e| (e.path.clone(), FileSig { is_dir: e.is_dir, size: e.size, hash: None })).collect()
    };
    let mut ma = to_map(&ia);
    let mut mb = to_map(&ib);
    let mut deep_note = None;
    if deep {
        if ia.kind.is_native() && ib.kind.is_native() {
            // Хешуємо лише файли, присутні в обох образах з однаковим розміром.
            let candidates: Vec<String> = ma
                .iter()
                .filter(|(p, s)| !s.is_dir && mb.get(*p).is_some_and(|t| !t.is_dir && t.size == s.size))
                .map(|(p, _)| p.clone())
                .collect();
            let total: u64 = candidates.iter().filter_map(|p| ma.get(p)).map(|s| s.size * 2).sum::<u64>().max(1);
            let mut done = 0u64;
            let mut ra = BufReader::new(File::open(&ia.path)?);
            let mut rb = BufReader::new(File::open(&ib.path)?);
            for p in candidates {
                for (img, reader, map) in [(&ia, &mut ra, &mut ma), (&ib, &mut rb, &mut mb)] {
                    let e = img.find(&p).ok_or_else(|| AppError::new(format!("{p} зник")))?;
                    let mut sink = hashing_sink();
                    iso9660::copy_extents(reader, &e.extents, &mut sink, |n| {
                        done += n;
                        ctx.progress(Some(done as f64 / total as f64), format!("Порівняння вмісту: {p}"));
                        !ctx.cancelled()
                    })
                    .map_err(|e| if e.kind() == std::io::ErrorKind::Interrupted { AppError::cancelled() } else { e.into() })?;
                    if let Some(s) = map.get_mut(&p) {
                        s.hash = Some(sink.finish());
                    }
                }
            }
        } else {
            deep_note = Some("Порівняння вмісту доступне лише для образів ISO 9660 / UDF — порівняно за розміром");
        }
    }
    let d = compare::diff(&ma, &mb);
    ctx.log(
        "info",
        format!("Порівняння: +{} −{} ~{} (без змін {})", d.added, d.removed, d.changed, d.unchanged),
    );
    Ok(json!({
        "a": { "path": a.display().to_string(), "label": ia.label() },
        "b": { "path": b.display().to_string(), "label": ib.label() },
        "deep": deep && deep_note.is_none(),
        "note": deep_note,
        "diff": d,
    }))
}

struct HashSink(sha2::Sha256);
fn hashing_sink() -> HashSink {
    use sha2::Digest;
    HashSink(sha2::Sha256::new())
}
impl HashSink {
    fn finish(self) -> String {
        use sha2::Digest;
        hex::encode(self.0.finalize())
    }
}
impl std::io::Write for HashSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_boot_mode() {
        assert_eq!(parse_xorriso_version("xorriso 1.5.6 : RockRidge filesystem manipulator"), Some((1, 5, 6)));
        assert_eq!(parse_xorriso_version("garbage"), None);
        assert_eq!(boot_mode(true, true, Some((1, 5, 6))), Some("replay"));
        assert_eq!(boot_mode(true, true, Some((1, 4, 8))), Some("keep"));
        assert_eq!(boot_mode(false, true, None), Some("discard"));
        assert_eq!(boot_mode(true, false, None), None);
    }

    #[test]
    fn args_order_is_correct() {
        let opts = BuildOptions::new("/o.iso", "MY VOL");
        let ops = vec![XOp::Rm("/a".into()), XOp::Map("/h/b".into(), "/b".into())];
        let a: Vec<String> = xorriso_args(Some(Path::new("/in.iso")), None, Path::new("/o.iso.part"), &opts, Some("replay"), &ops, true)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let pos = |s: &str| a.iter().position(|x| x == s).unwrap_or_else(|| panic!("{s} відсутній у {a:?}"));
        assert!(pos("stdio:/in.iso") < pos("stdio:/o.iso.part"));
        assert!(pos("-iso_rr_pattern") < pos("-rm_r"));
        assert!(pos("replay") < pos("-rm_r"));
        assert!(pos("-rm_r") < pos("-map"));
        assert_eq!(a.last().unwrap(), "-commit");
        assert_eq!(a[pos("-volid") + 1], "MY VOL");
        assert_eq!(a[pos("-local_charset") + 1], "UTF-8");
        assert!(pos("-local_charset") < pos("-indev"));
        assert!(a[pos("-compliance") + 1].contains("joliet_utf16"));
    }

    fn strs(v: Vec<OsString>) -> Vec<String> {
        v.into_iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn hidden_boot_images_explicit() {
        use crate::domain::bootspec::{from_catalog, CatalogFile};
        let files = [
            CatalogFile { platform: 0, media: 0, sectors: 4, path: "/megaiso-boot/1-bios.img".into(), info_table: false, hidden: Some((209 * 2048, 2048)) },
            CatalogFile { platform: 0xEF, media: 0, sectors: 5760, path: "/megaiso-boot/2-uefi.img".into(), info_table: false, hidden: Some((210 * 2048, 2_949_120)) },
        ];
        let b = from_catalog(&files, None, &[]);
        assert_eq!(b.hidden.len(), 2);
        assert!(b.describe().contains("прихований"));
        let a: Vec<String> = xorriso_boot_args(&b).iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let j = a.join(" ");
        assert!(j.contains("cat_path=/boot.catalog"), "{j}");
        assert!(j.contains("cat_hidden=on"));
        assert!(j.contains("bin_path=/megaiso-boot/1-bios.img"));
        assert!(j.contains("load_size=2048"));
        assert!(j.find("next").unwrap() < j.find("efi_path=/megaiso-boot/2-uefi.img").unwrap());
        let m: Vec<String> = mkisofs_args(UdfTool::Genisoimage, Path::new("/p"), Path::new("/o"), "V", Some(&b))
            .iter()
            .map(|x| x.to_string_lossy().into_owned())
            .collect();
        let m = m.join(" ");
        assert!(m.contains("-hide megaiso-boot/1-bios.img -hide-joliet megaiso-boot/1-bios.img"), "{m}");
        assert!(m.contains("-e megaiso-boot/2-uefi.img"));
    }

    #[test]
    fn mkisofs_args_match_windows_recipe() {
        use crate::domain::bootspec;
        let boot = bootspec::detect(&["/boot/etfsboot.com".into(), "/efi/microsoft/boot/efisys.bin".into()], false);
        let a = strs(mkisofs_args(UdfTool::Genisoimage, Path::new("/w/paths.lst"), Path::new("/o.iso"), "WIN_ESD", Some(&boot)));
        let s = a.join(" ");
        // Те саме, що й перевірена вручну команда genisoimage для образів Windows.
        assert!(s.starts_with("-iso-level 3 -N -d -udf -allow-limited-size -J -joliet-long"), "{s}");
        assert!(s.contains("-V WIN_ESD -o /o.iso"));
        assert!(s.contains("-b boot/etfsboot.com -no-emul-boot -boot-load-size 8 -c boot.catalog -hide boot.catalog"));
        assert!(s.contains("-eltorito-alt-boot -e efi/microsoft/boot/efisys.bin -no-emul-boot"));
        assert!(s.ends_with("-graft-points -path-list /w/paths.lst"));
        assert!(!s.contains("-boot-info-table"));
        // Schily mkisofs: UEFI через -eltorito-platform.
        let b = strs(mkisofs_args(UdfTool::SchilyMkisofs, Path::new("/l"), Path::new("/o"), "V", Some(&boot))).join(" ");
        assert!(b.contains("-eltorito-alt-boot -eltorito-platform efi -b efi/microsoft/boot/efisys.bin -no-emul-boot"));
        assert!(!b.contains("-allow-limited-size"));
        // ISOLINUX: boot-info-table і власний каталог.
        let iso = bootspec::detect(&["/isolinux/isolinux.bin".into()], false);
        let c = strs(mkisofs_args(UdfTool::Genisoimage, Path::new("/l"), Path::new("/o"), "V", Some(&iso))).join(" ");
        assert!(c.contains("-boot-load-size 4 -boot-info-table -c isolinux/boot.cat"));
        assert!(!c.contains("-hide"));
        // Без завантаження — без El Torito.
        let d = strs(mkisofs_args(UdfTool::Genisoimage, Path::new("/l"), Path::new("/o"), "V", None)).join(" ");
        assert!(!d.contains("-b ") && !d.contains("-c "));
    }

    #[test]
    fn oscdimg_bootdata() {
        use crate::domain::bootspec;
        let boot = bootspec::detect(&["/boot/etfsboot.com".into(), "/efi/microsoft/boot/efisys.bin".into()], false);
        let a = strs(oscdimg_args(Path::new("T"), Path::new("o.iso"), "WIN", Some(&boot)));
        let sep = std::path::MAIN_SEPARATOR;
        assert!(a.contains(&"-lWIN".to_string()));
        let bd = a.iter().find(|x| x.starts_with("-bootdata:2#p0,e,b")).expect("bootdata");
        assert!(bd.contains("#pEF,e,b"), "{bd}");
        assert!(bd.contains(&format!("T{sep}")), "{bd}");
        assert_eq!(&a[a.len() - 2..], &["T".to_string(), "o.iso".to_string()]);
    }

    #[test]
    fn bmp_sanitizing() {
        assert_eq!(bmp_safe("emoji 😀 файл.txt"), "emoji _ файл.txt");
        assert_eq!(bmp_safe("日本語"), "日本語");
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("🎉 тека")).unwrap();
        std::fs::write(d.path().join("🎉 тека/a😀.txt"), b"1").unwrap();
        std::fs::write(d.path().join("_ тека"), b"collision").unwrap();
        assert_eq!(bmp_sanitize_tree(d.path()).unwrap(), 2);
        assert!(d.path().join("_ тека (2)/a_.txt").is_file());
        assert_eq!(std::fs::read(d.path().join("_ тека")).unwrap(), b"collision");
    }

    #[test]
    fn graft_escaping_and_tree_ops() {
        assert_eq!(graft_escape(r"a=b\c"), r"a\=b\\c");
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("tree");
        std::fs::create_dir_all(t.join("sources")).unwrap();
        std::fs::write(t.join("sources/install.wim"), b"w").unwrap();
        std::fs::write(t.join("old.txt"), b"o").unwrap();
        std::fs::write(t.join("Привіт.txt"), b"p").unwrap();
        let ops = vec![
            XOp::Rm("/old.txt".into()),
            XOp::Mv("/Привіт.txt".into(), "/Hello world.txt".into()),
            XOp::Mkdir("/Нова тека".into()),
            XOp::Map("/h/install.esd".into(), "/sources/install.esd".into()),
            XOp::Map("/h/repl.wim".into(), "/sources/install.wim".into()),
        ];
        let g = apply_ops_to_tree(&t, &ops).unwrap();
        assert!(!t.join("old.txt").exists());
        assert!(t.join("Hello world.txt").exists());
        assert!(t.join("Нова тека").is_dir());
        assert!(!t.join("sources/install.wim").exists(), "замінений файл прибрано з дерева — його дасть graft");
        assert_eq!(g, vec![("sources/install.esd".to_string(), PathBuf::from("/h/install.esd")), ("sources/install.wim".to_string(), PathBuf::from("/h/repl.wim"))]);
    }

    #[test]
    fn unique_names() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), b"").unwrap();
        assert_eq!(unique_dest(d.path(), "a.txt"), d.path().join("a (2).txt"));
        assert_eq!(unique_dest(d.path(), "b"), d.path().join("b"));
    }
}
