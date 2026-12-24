//! WIM / ESD: перегляд редакцій, конвертація WIM ↔ ESD, видалення та об'єднання редакцій
//! (наприклад, x86 + x64 в один install.esd) через wimlib-imagex.
//!
//! Усі три дії зводяться до одного «компонувальника»: новий файл збирається послідовними
//! `wimlib-imagex export` вибраних образів з одного або кількох джерел. Так результат завжди
//! компактний (на відміну від `delete` на місці) і не чіпає вихідні файли.

use crate::error::{AppError, AppResult};
use crate::proc;
use crate::tasks::JobCtx;
use crate::tools::{self, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WimImage {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub display_name: String,
    pub edition_id: String,
    pub architecture: String,
    pub languages: String,
    pub version: String,
    pub total_bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WimInfo {
    pub path: String,
    pub size: u64,
    pub compression: String,
    /// ESD = solid-стиснення LZMS.
    pub solid: bool,
    pub boot_index: u32,
    pub part: String,
    pub images: Vec<WimImage>,
}

fn kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once(':')?;
    let k = k.trim();
    if k.is_empty() || k.contains("  ") {
        return None;
    }
    Some((k, v.trim()))
}

fn num(v: &str) -> u64 {
    v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0)
}

/// Коротка назва архітектури для імен редакцій.
pub fn arch_short(arch: &str) -> &'static str {
    match arch.to_ascii_lowercase().as_str() {
        "x86" | "i386" | "i686" => "x86",
        "x86_64" | "amd64" | "x64" => "x64",
        "arm64" | "aarch64" => "ARM64",
        "arm" => "ARM",
        "ia64" => "IA64",
        _ => "",
    }
}

/// Розбирає вивід `wimlib-imagex info <файл>`.
pub fn parse_info(text: &str) -> WimInfo {
    let mut info = WimInfo::default();
    let mut in_images = false;
    let mut cur: Option<WimImage> = None;
    let mut major = String::new();
    let mut minor = String::new();
    let mut build = String::new();
    let finish = |cur: &mut Option<WimImage>, images: &mut Vec<WimImage>, major: &mut String, minor: &mut String, build: &mut String| {
        if let Some(mut im) = cur.take() {
            if !major.is_empty() {
                im.version = [major.as_str(), minor.as_str(), build.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(".");
            }
            images.push(im);
        }
        major.clear();
        minor.clear();
        build.clear();
    };
    for line in text.lines() {
        if line.trim_start().starts_with("Available Images") {
            in_images = true;
            continue;
        }
        let Some((k, v)) = kv(line) else { continue };
        if !in_images {
            match k {
                "Path" => info.path = v.to_string(),
                "Compression" => info.compression = v.to_string(),
                "Boot Index" => info.boot_index = num(v) as u32,
                "Part Number" => info.part = v.to_string(),
                "Size" => info.size = num(v),
                "Attributes" => info.solid |= v.to_ascii_lowercase().contains("solid"),
                // Версія заголовка 0xE00 (3584) — формат із solid-ресурсами (ESD); звичайний WIM — 0x10D00.
                "Version" => info.solid |= num(v) == 3584,
                _ => {}
            }
            continue;
        }
        if k == "Index" {
            finish(&mut cur, &mut info.images, &mut major, &mut minor, &mut build);
            cur = Some(WimImage { index: num(v) as u32, ..Default::default() });
            continue;
        }
        let Some(im) = cur.as_mut() else { continue };
        match k {
            "Name" => im.name = v.to_string(),
            "Description" => im.description = v.to_string(),
            "Display Name" => im.display_name = v.to_string(),
            "Edition ID" => im.edition_id = v.to_string(),
            "Architecture" => im.architecture = v.to_string(),
            "Languages" => im.languages = v.to_string(),
            "Total Bytes" => im.total_bytes = num(v),
            "File Count" => im.file_count = num(v),
            "Major Version" => major = v.to_string(),
            "Minor Version" => minor = v.to_string(),
            "Build" => build = v.to_string(),
            _ => {}
        }
    }
    finish(&mut cur, &mut info.images, &mut major, &mut minor, &mut build);
    info
}

pub fn info(path: &Path) -> AppResult<WimInfo> {
    let exe = tools::require(Tool::Wimlib)?;
    let out = proc::run_capture(proc::command(exe).arg("info").arg(path))?;
    if !out.ok() {
        return Err(AppError::new(format!("wimlib-imagex не зміг прочитати {}: {}", path.display(), out.error_tail())));
    }
    let mut i = parse_info(&out.stdout);
    i.path = path.display().to_string();
    if i.size == 0 {
        i.size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    if i.images.is_empty() {
        return Err(AppError::new("У файлі немає образів Windows"));
    }
    Ok(i)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WimFormat {
    /// install.esd: LZMS solid — найменший розмір, лише для встановлення.
    Esd,
    /// install.wim, LZX — сумісний з DISM /Mount-Image.
    WimMax,
    /// install.wim, XPRESS — швидко.
    WimFast,
    /// Без стиснення.
    WimNone,
}

impl WimFormat {
    pub fn args(self) -> &'static [&'static str] {
        match self {
            WimFormat::Esd => &["--solid", "--compress=LZMS"],
            WimFormat::WimMax => &["--compress=LZX"],
            WimFormat::WimFast => &["--compress=XPRESS"],
            WimFormat::WimNone => &["--compress=none"],
        }
    }
    pub fn ext(self) -> &'static str {
        if self == WimFormat::Esd {
            "esd"
        } else {
            "wim"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComposeItem {
    pub source: String,
    pub index: u32,
    /// Нове ім'я образу (порожнє — як у джерелі).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Для оцінки прогресу.
    #[serde(default)]
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComposeRequest {
    pub items: Vec<ComposeItem>,
    pub output: String,
    pub format: WimFormat,
    #[serde(default)]
    pub check: bool,
}

/// Перевіряє запит до запуску: дублікати імен (wimlib їх забороняє), перезапис джерела тощо.
pub fn validate(req: &ComposeRequest) -> Result<(), String> {
    if req.items.is_empty() {
        return Err("Не вибрано жодної редакції".into());
    }
    if req.output.trim().is_empty() {
        return Err("Не вказано файл результату".into());
    }
    let out = Path::new(&req.output);
    let mut names = HashSet::new();
    for it in &req.items {
        if same_file(Path::new(&it.source), out) {
            return Err("Файл результату збігається з джерелом — оберіть інше ім'я".into());
        }
        if !it.name.is_empty() && !names.insert(it.name.to_lowercase()) {
            return Err(format!("Ім'я «{}» використано двічі — імена редакцій мають бути унікальними", it.name));
        }
    }
    let mut pairs = HashSet::new();
    for it in &req.items {
        if !pairs.insert((it.source.clone(), it.index)) {
            return Err(format!("Редакцію #{} з {} вибрано двічі", it.index, it.source));
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

pub fn compose_args(item: &ComposeItem, dest: &Path, format: WimFormat, check: bool) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = vec!["export".into(), item.source.clone().into(), item.index.to_string().into(), dest.into()];
    if !item.name.is_empty() {
        a.push(item.name.clone().into());
        if !item.description.is_empty() {
            a.push(item.description.clone().into());
        }
    }
    a.extend(format.args().iter().map(|s| (*s).into()));
    if check {
        a.push("--check".into());
    }
    a
}

pub fn run_compose(ctx: &dyn JobCtx, req: ComposeRequest) -> AppResult<Value> {
    validate(&req).map_err(AppError::new)?;
    let exe = tools::require(Tool::Wimlib)?;
    let out = PathBuf::from(&req.output);
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| AppError::new(format!("Не вдалося створити каталог {}: {e}", dir.display())))?;
        }
    }
    let partial = PathBuf::from(format!("{}.megaiso-partial", out.display()));
    let _ = std::fs::remove_file(&partial);
    struct Rm(PathBuf);
    impl Drop for Rm {
        fn drop(&mut self) {
            if !self.0.as_os_str().is_empty() {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }
    let mut guard = Rm(partial.clone());
    let total: u64 = req.items.iter().map(|i| i.total_bytes.max(1)).sum::<u64>().max(1);
    let mut done = 0u64;
    let n = req.items.len();
    for (k, item) in req.items.iter().enumerate() {
        ctx.check_cancel()?;
        let w = item.total_bytes.max(1);
        let label = if item.name.is_empty() { format!("#{}", item.index) } else { item.name.clone() };
        ctx.log("info", format!("[{}/{n}] Експорт «{label}» з {}", k + 1, item.source));
        let mut cmd = proc::command(&exe);
        cmd.args(compose_args(item, &partial, req.format, req.check));
        let base = done;
        let res = proc::run_streaming(cmd, ctx.cancel_flag(), |_, line| {
            if let Some(f) = proc::parse_percent(line) {
                let frac = (base as f64 + f * w as f64) / total as f64;
                ctx.progress(Some(frac.min(1.0)), format!("[{}/{n}] {label}: {:.0}%", k + 1, f * 100.0));
            }
        })?;
        if !res.ok() {
            return Err(AppError::with_hint(
                format!("wimlib-imagex export завершився з кодом {}: {}", res.code, res.error_tail()),
                "Перевірте, що джерело не пошкоджене і на диску достатньо місця",
            ));
        }
        done += w;
    }
    ctx.progress(Some(1.0), "Перевірка результату".into());
    let result = info(&partial)?;
    if result.images.len() != n {
        return Err(AppError::new(format!("Очікувалось {n} редакцій, у результаті {}", result.images.len())));
    }
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    std::fs::rename(&partial, &out)?;
    guard.0 = PathBuf::new();
    let size = std::fs::metadata(&out)?.len();
    ctx.log("success", format!("Збережено {} ({} редакцій, {})", out.display(), n, crate::domain::plan::human(size)));
    Ok(json!({ "path": out.display().to_string(), "size": size, "images": result.images }))
}

/// Імена за замовчуванням для об'єднання: якщо ім'я повторюється — додаємо архітектуру.
pub fn default_names(items: &[(String, String)]) -> Vec<String> {
    let mut count = std::collections::HashMap::new();
    for (n, _) in items {
        *count.entry(n.to_lowercase()).or_insert(0) += 1;
    }
    let mut used = HashSet::new();
    items
        .iter()
        .map(|(n, arch)| {
            let mut name = n.clone();
            if count[&n.to_lowercase()] > 1 && !arch_short(arch).is_empty() {
                name = format!("{n} {}", arch_short(arch));
            }
            let base = name.clone();
            let mut k = 2;
            while !used.insert(name.to_lowercase()) {
                name = format!("{base} ({k})");
                k += 1;
            }
            name
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "WIM Information:\n----------------\nPath:           install.esd\nGUID:           0x1234\nVersion:        3584\nImage Count:    2\nCompression:    LZMS\nChunk Size:     131072 bytes\nPart Number:    1/1\nBoot Index:     0\nSize:           3934535680 bytes\nAttributes:     Relative path junction\n\nAvailable Images:\n-----------------\nIndex:                  1\nName:                   Windows 10 Pro\nDescription:            Windows 10 Pro\nDisplay Name:           Windows 10 Pro\nDirectory Count:        19000\nFile Count:             90000\nTotal Bytes:            15000000000\nHard Link Bytes:        5000\nCreation Time:          Fri Mar 01 10:00:00 2024 UTC\nArchitecture:           x86_64\nEdition ID:             Professional\nLanguages:              ru-RU\nMajor Version:          10\nMinor Version:          0\nBuild:                  19045\n\nIndex:                  2\nName:                   Windows 10 Home\nDescription:            Windows 10 Home\nTotal Bytes:            14000000000\nArchitecture:           x86\nEdition ID:             Core\n\n";

    #[test]
    fn parses_wimlib_info() {
        let i = parse_info(SAMPLE);
        assert_eq!(i.compression, "LZMS");
        assert!(i.solid, "версія 3584 = ESD");
        assert!(!parse_info("Version:        68864\nCompression:    LZX\n").solid);
        assert_eq!(i.size, 3934535680);
        assert_eq!(i.images.len(), 2);
        let a = &i.images[0];
        assert_eq!((a.index, a.name.as_str(), a.architecture.as_str()), (1, "Windows 10 Pro", "x86_64"));
        assert_eq!(a.total_bytes, 15000000000);
        assert_eq!(a.version, "10.0.19045");
        assert_eq!(a.edition_id, "Professional");
        assert_eq!(i.images[1].edition_id, "Core");
        assert_eq!(i.images[1].version, "");
    }

    #[test]
    fn names_and_validation() {
        let names = default_names(&[
            ("Windows 10 Pro".into(), "x86".into()),
            ("Windows 10 Pro".into(), "x86_64".into()),
            ("Windows 10 Home".into(), "x86_64".into()),
        ]);
        assert_eq!(names, vec!["Windows 10 Pro x86", "Windows 10 Pro x64", "Windows 10 Home"]);
        let item = |s: &str, i: u32, n: &str| ComposeItem { source: s.into(), index: i, name: n.into(), description: String::new(), total_bytes: 1 };
        let mut req = ComposeRequest { items: vec![item("/a.wim", 1, "A"), item("/b.wim", 1, "a")], output: "/out.esd".into(), format: WimFormat::Esd, check: false };
        assert!(validate(&req).is_err(), "дублікат імені без урахування регістру");
        req.items[1].name = "B".into();
        assert!(validate(&req).is_ok());
        req.output = "/a.wim".into();
        assert!(validate(&req).is_err(), "перезапис джерела");
        let args = compose_args(&req.items[0], Path::new("/o.esd"), WimFormat::Esd, true);
        let s: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(s, vec!["export", "/a.wim", "1", "/o.esd", "A", "--solid", "--compress=LZMS", "--check"]);
    }
}
