//! Реалізація фонових задач: збірка ISO (xorriso), розпакування, хеші, порівняння образів.

use crate::domain::compare::{self, FileSig};
use crate::domain::hashing::{self, Algos};
use crate::domain::iso9660;
use crate::domain::plan::{human, BuildOptions};
use crate::domain::session::{ExtractSource, XOp};
use crate::error::{AppError, AppResult};
use crate::image::{self, ImageKind, OpenedImage};
use crate::proc;
use crate::tasks::TaskCtx;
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
pub fn xorriso_args(
    indev: Option<&Path>,
    prefill: Option<&Path>,
    out: &Path,
    opts: &BuildOptions,
    boot: Option<&str>,
    ops: &[XOp],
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
    for s in ["-compliance", "iso_9660_level=3", "-joliet", "on", "-rockridge", "on"] {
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
    a.push("-commit".into());
    a
}

pub struct BuildJob {
    pub opts: BuildOptions,
    pub base: Option<Arc<OpenedImage>>,
    pub ops: Vec<XOp>,
    pub estimated: u64,
}

struct RemoveOnDrop(PathBuf, bool);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if self.1 {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

pub fn run_build(ctx: &TaskCtx, job: BuildJob) -> AppResult<Value> {
    let xorriso = tools::require(Tool::Xorriso)?;
    let out = PathBuf::from(&job.opts.output);
    let out_dir = out.parent().ok_or("некоректний шлях збереження")?.to_path_buf();
    let partial = PathBuf::from(format!("{}.isoforge-partial", out.display()));
    let _ = std::fs::remove_file(&partial);
    let mut partial_guard = RemoveOnDrop(partial.clone(), false);

    let version = proc::run_capture(proc::command(&xorriso).arg("-version"))
        .ok()
        .and_then(|o| parse_xorriso_version(&format!("{}\n{}", o.stdout, o.stderr)));
    ctx.log("info", format!("xorriso: {}", xorriso.display()));

    let mut indev: Option<PathBuf> = None;
    let mut prefill: Option<PathBuf> = None;
    let mut _stage_guard: Option<RemoveOnDrop> = None;
    let mut phase_start = 0.0;
    if let Some(base) = &job.base {
        match base.kind {
            ImageKind::Iso9660 => indev = Some(base.path.clone()),
            ImageKind::SevenZip(ref fmt) => {
                // Не-ISO джерело: розпаковуємо цілком, потім той самий набір операцій поверх.
                let stage = out_dir.join(format!(".isoforge-repack-{}", ctx.id));
                let _ = std::fs::remove_dir_all(&stage);
                _stage_guard = Some(RemoveOnDrop(stage.clone(), true));
                ctx.log("info", format!("Розпаковування вихідного образу ({fmt}) у тимчасовий каталог"));
                let total = base.content_size().max(1);
                let mut done = 0u64;
                image::extract(base, "/", &stage, false, &ctx.cancel, &mut |n, f| {
                    done += n;
                    ctx.progress(Some(0.4 * done as f64 / total as f64), format!("Розпакування: {f}"));
                    !ctx.cancelled()
                })?;
                prefill = Some(stage);
                phase_start = 0.4;
            }
        }
    }
    ctx.check_cancel()?;

    let boot = boot_mode(job.opts.keep_boot, indev.is_some(), version);
    let args = xorriso_args(indev.as_deref(), prefill.as_deref(), &partial, &job.opts, boot, &job.ops);
    ctx.log("info", format!("Запуск xorriso ({} операцій редагування, boot: {})", job.ops.len(), boot.unwrap_or("—")));
    let mut cmd = proc::command(&xorriso);
    cmd.args(&args);
    let span = 1.0 - phase_start;
    let mut problems: Vec<String> = Vec::new();
    let res = proc::run_streaming(cmd, &ctx.cancel, |_, line| {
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
    if !res.ok() {
        let detail = if problems.is_empty() { res.error_tail() } else { problems.join("\n") };
        return Err(AppError::with_hint(
            format!("xorriso завершився з кодом {}: {detail}", res.code),
            "Перевірте лог задачі. Якщо видалено файли завантажувача — вимкніть «Зберегти завантажувальні записи»",
        ));
    }
    let meta = std::fs::metadata(&partial).map_err(|_| AppError::new("xorriso не створив вихідний файл"))?;
    if meta.len() == 0 {
        return Err(AppError::new("xorriso створив порожній файл"));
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
    Ok(json!({ "path": out.display().to_string(), "size": meta.len() }))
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

fn copy_host(src: &Path, dst: &Path, ctx: &TaskCtx, done: &mut u64, total: u64) -> AppResult<()> {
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

pub fn run_extract(ctx: &TaskCtx, base: Option<Arc<OpenedImage>>, items: Vec<ExtractItem>, dest_dir: PathBuf) -> AppResult<Value> {
    std::fs::create_dir_all(&dest_dir)?;
    let total: u64 = items.iter().map(|i| i.size).sum::<u64>().max(1);
    let mut done = 0u64;
    let mut written = Vec::new();
    let need_base = || base.as_deref().ok_or_else(|| AppError::new("Немає вихідного образу"));
    for item in items {
        let dst = unique_dest(&dest_dir, &item.name);
        match item.source {
            ExtractSource::Image(path) => {
                image::extract(need_base()?, &path, &dst, cfg!(windows), &ctx.cancel, &mut |n, f| {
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
                            image::extract(need_base()?, &p, &target, cfg!(windows), &ctx.cancel, &mut |n, f| {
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

pub fn run_hash(ctx: &TaskCtx, paths: Vec<PathBuf>, mut algos: Algos, expected: Option<String>) -> AppResult<Value> {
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

pub fn run_compare(ctx: &TaskCtx, a: PathBuf, b: PathBuf, deep: bool) -> AppResult<Value> {
    ctx.progress(None, "Читання першого образу");
    let ia = image::open_image(&a)?;
    ctx.check_cancel()?;
    ctx.progress(None, "Читання другого образу");
    let ib = image::open_image(&b)?;
    let to_map = |img: &OpenedImage| -> BTreeMap<String, FileSig> {
        img.entries.iter().map(|e| (e.path.clone(), FileSig { is_dir: e.is_dir, size: e.size, hash: None })).collect()
    };
    let mut ma = to_map(&ia);
    let mut mb = to_map(&ib);
    let mut deep_note = None;
    if deep {
        if ia.kind == ImageKind::Iso9660 && ib.kind == ImageKind::Iso9660 {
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
            deep_note = Some("Порівняння вмісту доступне лише для ISO 9660 образів — порівняно за розміром");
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
        let opts = BuildOptions { output: "/o.iso".into(), volume_id: "MY VOL".into(), keep_boot: true };
        let ops = vec![XOp::Rm("/a".into()), XOp::Map("/h/b".into(), "/b".into())];
        let a: Vec<String> = xorriso_args(Some(Path::new("/in.iso")), None, Path::new("/o.iso.part"), &opts, Some("replay"), &ops)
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
    }

    #[test]
    fn unique_names() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), b"").unwrap();
        assert_eq!(unique_dest(d.path(), "a.txt"), d.path().join("a (2).txt"));
        assert_eq!(unique_dest(d.path(), "b"), d.path().join("b"));
    }
}
