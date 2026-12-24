//! Відкриття образів: ISO 9660 (Joliet, Rock Ridge) та UDF (образи Windows, DVD) читаємо нативно,
//! інші формати (zip, 7z, img, wim…) — через 7-Zip, якщо він встановлений.

use crate::domain::iso9660::{self, Extent, IsoInfo};
use crate::domain::udf;
use crate::error::{AppError, AppResult};
use crate::proc;
use crate::tools::{self, Tool};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "type", content = "format")]
pub enum ImageKind {
    /// Нативно прочитаний ISO 9660.
    Iso9660,
    /// Нативно прочитаний UDF (у т.ч. гібрид ISO 9660 + UDF). Рядок — ревізія, напр. "1.02".
    Udf(String),
    /// Прочитано через 7-Zip (формат за його класифікацією: Udf, Zip, 7z…).
    SevenZip(String),
}

impl ImageKind {
    /// Вміст читається напряму з файлу образу (без 7-Zip).
    pub fn is_native(&self) -> bool {
        matches!(self, ImageKind::Iso9660 | ImageKind::Udf(_))
    }
}

#[derive(Debug, Clone)]
pub struct ImageEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub extents: Vec<Extent>,
}

/// Каталог, куди при перезбиранні кладуться приховані образи El Torito (у ISO 9660 / Joliet — прихований).
pub const HIDDEN_BOOT_DIR: &str = "megaiso-boot";

#[derive(Debug, Clone)]
pub struct BootFile {
    pub entry: iso9660::BootEntry,
    pub path: String,
    pub info_table: bool,
    /// Образ не є файлом файлової системи («прихований», напр. Grub4Dos у WinPE-збірках):
    /// ділянка вихідного образу, яку треба витягти в окремий файл для перезбирання.
    pub hidden: Option<Extent>,
}

#[derive(Debug, Clone)]
pub struct OpenedImage {
    pub path: PathBuf,
    pub file_size: u64,
    pub kind: ImageKind,
    pub iso: Option<IsoInfo>,
    pub entries: Vec<ImageEntry>,
    pub warnings: Vec<String>,
}

impl OpenedImage {
    pub fn label(&self) -> String {
        self.iso
            .as_ref()
            .map(|i| i.volume_id.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            })
    }

    pub fn find(&self, path: &str) -> Option<&ImageEntry> {
        self.entries
            .binary_search_by(|e| e.path.as_str().cmp(path))
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Чи може xorriso взяти цей образ як `-indev`: дерево сесії збудовано з ISO 9660,
    /// тож операції редагування відповідають саме тим шляхам, які бачить xorriso.
    pub fn xorriso_indev_ok(&self) -> bool {
        self.kind == ImageKind::Iso9660 && self.iso.is_some()
    }

    pub fn is_udf(&self) -> bool {
        matches!(self.kind, ImageKind::Udf(_)) || self.iso.as_ref().is_some_and(|i| i.has_udf)
    }

    pub fn content_size(&self) -> u64 {
        self.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum()
    }

    pub fn largest_file(&self) -> u64 {
        self.entries.iter().filter(|e| !e.is_dir).map(|e| e.size).max().unwrap_or(0)
    }

    pub fn file_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.is_dir).count()
    }

    /// Файли образу, на які посилається каталог El Torito: (запис, шлях, чи є boot-info-table).
    /// Записи без файлу у файловій системі повертаються як приховані (`hidden`) з оціненим розміром.
    pub fn boot_files(&self) -> Vec<BootFile> {
        let Some(info) = &self.iso else { return Vec::new() };
        if !self.kind.is_native() {
            return Vec::new();
        }
        let by_pos = |lba: u32| {
            let pos = lba as u64 * iso9660::SECTOR;
            self.entries.iter().find(|e| !e.is_dir && e.extents.first().is_some_and(|x| x.pos == pos))
        };
        // Початки всіх зайнятих ділянок — щоб оцінити розмір прихованого образу (до наступної ділянки).
        let mut starts: Vec<u64> = self
            .entries
            .iter()
            .flat_map(|e| e.extents.iter().map(|x| x.pos))
            .filter(|&p| p != Extent::SPARSE)
            .chain(info.boot_entries.iter().map(|b| b.lba as u64 * iso9660::SECTOR))
            .chain(info.boot_catalog_lba.map(|l| l as u64 * iso9660::SECTOR))
            .collect();
        starts.sort_unstable();
        let file_size = self.file_size;
        let mut f = File::open(&self.path).ok();
        info.boot_entries
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let pos = b.lba as u64 * iso9660::SECTOR;
                let (path, hidden) = match by_pos(b.lba) {
                    Some(e) => (e.path.clone(), None),
                    None => {
                        if b.lba < 17 || pos >= file_size {
                            return None;
                        }
                        let next = starts.iter().copied().find(|&p| p > pos).unwrap_or(file_size).min(file_size);
                        let gap = next - pos;
                        let len = match b.media {
                            1 => 1_228_800,
                            2 => 1_474_560,
                            3 => 2_949_120,
                            // Без емуляції: якщо вказано повний розмір (EFI-образи) — він; інакше до наступної ділянки.
                            0 if b.sectors > 4 => b.sectors as u64 * 512,
                            _ => gap.min(64 << 20),
                        };
                        let len = len.min(file_size - pos);
                        let plat = if b.platform == 0xEF { "uefi" } else { "bios" };
                        (format!("/{HIDDEN_BOOT_DIR}/{}-{plat}.img", i + 1), Some(Extent { pos, len }))
                    }
                };
                // Boot-info-table (mkisofs -boot-info-table): у байтах 8..16 — LBA PVD (16) і самого файлу.
                let mut head = [0u8; 16];
                let info_table = f.as_mut().is_some_and(|f| {
                    use std::io::{Read, Seek, SeekFrom};
                    f.seek(SeekFrom::Start(pos)).is_ok()
                        && f.read_exact(&mut head).is_ok()
                        && u32::from_le_bytes([head[8], head[9], head[10], head[11]]) == 16
                        && u32::from_le_bytes([head[12], head[13], head[14], head[15]]) == b.lba
                });
                Some(BootFile { entry: *b, path, info_table, hidden })
            })
            .collect()
    }

    /// Шлях файлу каталогу El Torito, якщо він видимий у дереві (напр. isolinux/boot.cat).
    pub fn boot_catalog_path(&self) -> Option<String> {
        let lba = self.iso.as_ref()?.boot_catalog_lba?;
        let pos = lba as u64 * iso9660::SECTOR;
        self.entries.iter().find(|e| !e.is_dir && e.extents.first().is_some_and(|x| x.pos == pos)).map(|e| e.path.clone())
    }

    pub fn paths(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.path.clone()).collect()
    }
}

fn from_iso(entries: Vec<iso9660::IsoEntry>) -> Vec<ImageEntry> {
    entries
        .into_iter()
        .map(|e| ImageEntry { path: e.path, name: e.name, is_dir: e.is_dir, size: e.size, mtime: e.mtime, extents: e.extents })
        .collect()
}

pub fn open_image(path: &Path) -> AppResult<OpenedImage> {
    let meta = std::fs::metadata(path).map_err(|e| AppError::new(format!("Не вдалося відкрити {}: {e}", path.display())))?;
    if meta.is_dir() {
        return Err(AppError::new("Це каталог, а не файл образу"));
    }
    let file_size = meta.len();
    let mut warnings = Vec::new();

    let native = {
        let mut r = BufReader::new(File::open(path)?);
        iso9660::read_iso(&mut r)
    };
    // UDF читаємо, якщо його оголошено у Volume Recognition Sequence або якщо ISO 9660 немає взагалі.
    let want_udf = native.as_ref().map(|i| i.info.has_udf).unwrap_or(true);
    let udf_img = if want_udf {
        let mut r = BufReader::new(File::open(path)?);
        Some(udf::read_udf(&mut r))
    } else {
        None
    };

    match (native, udf_img) {
        (Ok(img), Some(Ok(u))) => {
            // Гібрид ISO 9660 + UDF. Для образів Windows ISO 9660 часто містить лише README
            // (або обрізані розміри файлів > 4 ГБ через -allow-limited-size) — повний вміст і
            // Unicode-імена має саме UDF, тож показуємо його, якщо він не біднішій за ISO 9660.
            let iso_files = img.entries.iter().filter(|e| !e.is_dir).count();
            let udf_files = u.entries.iter().filter(|e| !e.is_dir).count();
            if udf_files >= iso_files && udf_files > 0 {
                for s in u.skipped.iter().take(5) {
                    warnings.push(format!("UDF: пропущено запис {s}"));
                }
                let mut info = img.info;
                info.names_from = format!("UDF {}", u.revision_text());
                if info.volume_id.is_empty() {
                    info.volume_id = u.volume_id.clone();
                }
                return Ok(OpenedImage {
                    path: path.to_path_buf(),
                    file_size,
                    kind: ImageKind::Udf(u.revision_text()),
                    iso: Some(info),
                    entries: from_iso(u.entries),
                    warnings,
                });
            }
            warnings.push("Образ містить також UDF; показано дерево ISO 9660/Joliet (воно повніше).".into());
            Ok(iso_opened(path, file_size, img, warnings))
        }
        (Ok(img), udf_res) => {
            if let Some(Err(e)) = udf_res {
                if img.entries.iter().filter(|e| !e.is_dir).count() <= 3 {
                    warnings.push(format!("UDF-частину не вдалося прочитати ({e}); показано ISO 9660"));
                }
            }
            Ok(iso_opened(path, file_size, img, warnings))
        }
        (Err(_), Some(Ok(u))) => {
            // Чистий UDF без ISO 9660 (mkudffs, деякі DVD/BD).
            let info = IsoInfo {
                volume_id: u.volume_id.clone(),
                has_udf: true,
                volume_bytes: file_size,
                names_from: format!("UDF {}", u.revision_text()),
                ..Default::default()
            };
            Ok(OpenedImage {
                path: path.to_path_buf(),
                file_size,
                kind: ImageKind::Udf(u.revision_text()),
                iso: Some(info),
                entries: from_iso(u.entries),
                warnings: u.skipped.iter().take(5).map(|s| format!("UDF: пропущено запис {s}")).collect(),
            })
        }
        (Err(native_err), _) => match tools::find(Tool::SevenZip) {
            Some(_) => list_7z(path).map_err(|e| {
                AppError::with_hint(
                    format!("Не вдалося відкрити образ: ISO 9660/UDF — {native_err}; 7-Zip — {}", e.message),
                    "Перевірте, що файл не пошкоджений і є образом диска або архівом",
                )
            }),
            None => Err(AppError::with_hint(
                format!("Файл не розпізнано як ISO 9660 або UDF ({native_err})"),
                format!("Для інших форматів (IMG, ZIP, 7z, WIM…) встановіть 7-Zip: {}", tools::install_hint(Tool::SevenZip)),
            )),
        },
    }
}

fn iso_opened(path: &Path, file_size: u64, img: iso9660::IsoImage, mut warnings: Vec<String>) -> OpenedImage {
    for s in img.skipped.iter().take(5) {
        warnings.insert(0, format!("Пропущено небезпечний або зациклений запис: {s}"));
    }
    OpenedImage {
        path: path.to_path_buf(),
        file_size,
        kind: ImageKind::Iso9660,
        iso: Some(img.info),
        entries: from_iso(img.entries),
        warnings,
    }
}

fn list_7z(path: &Path) -> AppResult<OpenedImage> {
    let exe = tools::require(Tool::SevenZip)?;
    let mut cmd = proc::command(exe);
    cmd.arg("l").arg("-slt");
    if cfg!(windows) {
        cmd.arg("-sccUTF-8");
    }
    cmd.arg("--").arg(path);
    let out = proc::run_capture(&mut cmd)?;
    if !out.ok() {
        return Err(AppError::new(format!("7-Zip не зміг прочитати файл: {}", out.error_tail())));
    }
    let (format, entries) = parse_7z_slt(&out.stdout);
    if entries.is_empty() && format.is_empty() {
        return Err(AppError::new("7-Zip не розпізнав формат файлу"));
    }
    Ok(OpenedImage {
        path: path.to_path_buf(),
        file_size: std::fs::metadata(path)?.len(),
        kind: ImageKind::SevenZip(if format.is_empty() { "?".into() } else { format }),
        iso: None,
        entries,
        warnings: Vec::new(),
    })
}

fn parse_7z_time(s: &str) -> Option<i64> {
    // "2024-04-23 11:29:00" (можливо з дробовою частиною)
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    Some(iso9660::days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se)
}

/// Розбирає вивід `7z l -slt`: повертає (тип архіву, записи з абсолютними шляхами).
pub fn parse_7z_slt(text: &str) -> (String, Vec<ImageEntry>) {
    let mut format = String::new();
    let mut entries: Vec<ImageEntry> = Vec::new();
    let mut in_list = false;
    let mut cur: Vec<(String, String)> = Vec::new();
    let flush = |cur: &mut Vec<(String, String)>, entries: &mut Vec<ImageEntry>| {
        if cur.is_empty() {
            return;
        }
        let get = |k: &str| cur.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        if let Some(p) = get("Path") {
            let norm = p.replace('\\', "/");
            let norm = norm.trim_matches('/');
            let safe = !norm.is_empty() && norm.split('/').all(|c| !c.is_empty() && c != "." && c != "..");
            if safe {
                let is_dir = get("Folder").is_some_and(|v| v == "+")
                    || get("Attributes").is_some_and(|a| a.starts_with('D'));
                let size = get("Size").and_then(|s| s.parse().ok()).unwrap_or(0);
                entries.push(ImageEntry {
                    path: format!("/{norm}"),
                    name: norm.rsplit('/').next().unwrap_or(norm).to_string(),
                    is_dir,
                    size: if is_dir { 0 } else { size },
                    mtime: get("Modified").and_then(|m| parse_7z_time(&m)),
                    extents: Vec::new(),
                });
            }
        }
        cur.clear();
    };
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with("----------") {
            in_list = true;
            cur.clear();
            continue;
        }
        if !in_list {
            if let Some(t) = line.strip_prefix("Type = ") {
                format = t.trim().to_string();
            }
            continue;
        }
        if line.is_empty() {
            flush(&mut cur, &mut entries);
            continue;
        }
        if let Some((k, v)) = line.split_once(" = ") {
            cur.push((k.trim().to_string(), v.to_string()));
        } else if let Some(k) = line.strip_suffix(" =") {
            cur.push((k.trim().to_string(), String::new()));
        }
    }
    flush(&mut cur, &mut entries);

    // Додаємо неявні батьківські каталоги.
    let have: BTreeSet<String> = entries.iter().map(|e| e.path.clone()).collect();
    let mut extra: BTreeSet<String> = BTreeSet::new();
    for e in &entries {
        let mut p = e.path.as_str();
        while let Some(i) = p.rfind('/') {
            p = &p[..i];
            if p.is_empty() {
                break;
            }
            if !have.contains(p) {
                extra.insert(p.to_string());
            }
        }
    }
    for p in extra {
        entries.push(ImageEntry {
            name: p.rsplit('/').next().unwrap_or("").to_string(),
            path: p,
            is_dir: true,
            size: 0,
            mtime: None,
            extents: Vec::new(),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.dedup_by(|a, b| a.path == b.path);
    (format, entries)
}

/// Замінює символи, недопустимі у файлових системах FAT/NTFS/Windows.
pub fn sanitize_component(name: &str, strict: bool) -> String {
    if !strict {
        return name.to_string();
    }
    let mut s: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') || (c as u32) < 32 { '_' } else { c })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() {
        s.push('_');
    }
    s
}

fn host_path(dest_root: &Path, rel: &str, strict: bool) -> PathBuf {
    let mut p = dest_root.to_path_buf();
    for comp in rel.split('/').filter(|c| !c.is_empty()) {
        p.push(sanitize_component(comp, strict));
    }
    p
}

/// Прогрес розпакування: (скопійовано байт, поточний файл). Повертає false для скасування.
pub type ExtractProgress<'a> = dyn FnMut(u64, &str) -> bool + 'a;

/// Розпаковує запис `src` (файл або каталог з усім вмістом) у `dest` (кінцевий шлях).
/// `strict_names` — підмінювати символи, недопустимі для FAT/NTFS.
pub fn extract(
    img: &OpenedImage,
    src: &str,
    dest: &Path,
    strict_names: bool,
    cancel: &AtomicBool,
    progress: &mut ExtractProgress<'_>,
) -> AppResult<()> {
    match img.kind {
        ImageKind::Iso9660 | ImageKind::Udf(_) => extract_native(img, src, dest, strict_names, progress),
        ImageKind::SevenZip(_) => extract_7z(img, src, dest, strict_names, cancel, progress),
    }
}

fn extract_native(
    img: &OpenedImage,
    src: &str,
    dest: &Path,
    strict: bool,
    progress: &mut ExtractProgress<'_>,
) -> AppResult<()> {
    let mut reader = BufReader::new(File::open(&img.path)?);
    let prefix = if src == "/" { "/".to_string() } else { format!("{src}/") };
    let root = if src == "/" { None } else { Some(img.find(src).ok_or_else(|| AppError::new(format!("У образі немає {src}")))?) };
    let items: Vec<&ImageEntry> = match root {
        Some(e) if !e.is_dir => vec![e],
        _ => img.entries.iter().filter(|e| e.path.starts_with(&prefix)).collect(),
    };
    if root.is_none_or(|e| e.is_dir) {
        std::fs::create_dir_all(dest)?;
    }
    for e in items {
        let target = if root.is_some_and(|r| !r.is_dir) {
            dest.to_path_buf()
        } else {
            host_path(dest, &e.path[prefix.len()..], strict)
        };
        if e.is_dir {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&target)?);
        let name = e.path.clone();
        let res = iso9660::copy_extents(&mut reader, &e.extents, &mut w, |n| progress(n, &name));
        match res {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                drop(w);
                let _ = std::fs::remove_file(&target);
                return Err(AppError::cancelled());
            }
            Err(err) => return Err(AppError::new(format!("Помилка під час розпакування {}: {err}", e.path))),
        }
        use std::io::Write;
        w.flush()?;
    }
    Ok(())
}

fn extract_7z(
    img: &OpenedImage,
    src: &str,
    dest: &Path,
    strict: bool,
    cancel: &AtomicBool,
    progress: &mut ExtractProgress<'_>,
) -> AppResult<()> {
    let exe = tools::require(Tool::SevenZip)?;
    let parent = dest.parent().ok_or("некоректний шлях призначення")?;
    std::fs::create_dir_all(parent)?;
    let stage = parent.join(format!(".megaiso-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _guard = Cleanup(stage.clone());

    let total = if src == "/" {
        img.content_size()
    } else {
        let prefix = format!("{src}/");
        img.entries.iter().filter(|e| e.path == src || e.path.starts_with(&prefix)).map(|e| e.size).sum()
    };
    let mut cmd = proc::command(exe);
    cmd.arg("x").arg("-y").arg("-bsp1").arg("-bb0").arg(format!("-o{}", stage.display()));
    cmd.arg("--").arg(&img.path);
    if src != "/" {
        let rel = src.trim_start_matches('/');
        let rel = if cfg!(windows) { rel.replace('/', "\\") } else { rel.to_string() };
        cmd.arg(rel);
    }
    let mut last = 0u64;
    let mut stopped = false;
    let out = proc::run_streaming(cmd, cancel, |_, line| {
        if let Some(f) = proc::parse_percent(line) {
            let done = (f * total as f64) as u64;
            if done > last {
                if !progress(done - last, src) {
                    stopped = true;
                }
                last = done;
            }
        }
    })?;
    if stopped {
        return Err(AppError::cancelled());
    }
    if !out.ok() {
        return Err(AppError::new(format!("7-Zip завершився з помилкою: {}", out.error_tail())));
    }
    let produced = if src == "/" { stage.clone() } else { stage.join(src.trim_start_matches('/')) };
    if !produced.exists() {
        return Err(AppError::new(format!("7-Zip не створив {src}")));
    }
    move_tree(&produced, dest, strict)?;
    Ok(())
}

/// Переносить дерево (rename, а якщо призначення вже існує — злиттям), з опційною санітизацією імен.
fn move_tree(from: &Path, to: &Path, strict: bool) -> AppResult<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for ent in std::fs::read_dir(from)? {
            let ent = ent?;
            let name = sanitize_component(&ent.file_name().to_string_lossy(), strict);
            move_tree(&ent.path(), &to.join(name), strict)?;
        }
        Ok(())
    } else {
        if std::fs::rename(from, to).is_err() {
            std::fs::copy(from, to)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\n7-Zip [64] 16.02\nScanning the drive for archives:\n1 file, 5 bytes\n\nListing archive: win.iso\n\n--\nPath = win.iso\nType = Udf\nPhysical Size = 1\n\n----------\nPath = sources\\install.wim\nFolder = -\nSize = 5000000000\nModified = 2024-04-23 11:29:00.0000000\n\nPath = setup.exe\nFolder = -\nSize = 100\nModified = 2024-04-23 11:29:00\n\nPath = boot\nFolder = +\nSize = 0\n\nPath = ../evil\nFolder = -\nSize = 1\n";

    #[test]
    fn parses_7z_listing() {
        let (fmt, e) = parse_7z_slt(SAMPLE);
        assert_eq!(fmt, "Udf");
        let paths: Vec<_> = e.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, vec!["/boot", "/setup.exe", "/sources", "/sources/install.wim"]);
        let wim = e.iter().find(|x| x.name == "install.wim").unwrap();
        assert_eq!(wim.size, 5_000_000_000);
        assert!(e.iter().find(|x| x.path == "/sources").unwrap().is_dir);
        assert!(wim.mtime.is_some());
    }

    #[test]
    fn sanitizes_for_fat() {
        assert_eq!(sanitize_component("a:b?c.", true), "a_b_c");
        assert_eq!(sanitize_component("a:b", false), "a:b");
        assert_eq!(sanitize_component("...", true), "_");
    }

    #[test]
    fn extracts_native_tree() {
        use crate::domain::iso9660::testimg::{build, TFile};
        let dir = tempfile::tempdir().unwrap();
        let iso_path = dir.path().join("t.iso");
        std::fs::write(
            &iso_path,
            build(&[TFile { path: "/a.txt", data: b"AAA".to_vec() }, TFile { path: "/sub/b.bin", data: vec![1; 3000] }], true, false),
        )
        .unwrap();
        let img = open_image(&iso_path).unwrap();
        assert_eq!(img.kind, ImageKind::Iso9660);
        let out = dir.path().join("out");
        let cancel = AtomicBool::new(false);
        let mut total = 0;
        extract(&img, "/", &out, false, &cancel, &mut |n, _| {
            total += n;
            true
        })
        .unwrap();
        assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"AAA");
        assert_eq!(std::fs::read(out.join("sub/b.bin")).unwrap().len(), 3000);
        assert_eq!(total, 3003);
        // Окремий файл у задане ім'я.
        let single = dir.path().join("single.bin");
        extract(&img, "/sub/b.bin", &single, false, &cancel, &mut |_, _| true).unwrap();
        assert_eq!(std::fs::metadata(&single).unwrap().len(), 3000);
    }
}
