//! Взаємодія з ОС: перелік дисків, вільне місце, навігація файловою системою.

use crate::domain::devices::{self, BlockDevice};
use crate::error::{AppError, AppResult};
use crate::proc;
use crate::tools::{self, Tool};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Перелік фізичних дисків з розділами.
pub fn list_block_devices() -> AppResult<Vec<BlockDevice>> {
    if cfg!(windows) {
        let ps = tools::require(Tool::PowerShell)?;
        let mut cmd = proc::command(ps);
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", devices::WINDOWS_LIST_SCRIPT]);
        let out = proc::run_capture(&mut cmd)?;
        if !out.ok() {
            return Err(AppError::new(format!("PowerShell: {}", out.error_tail())));
        }
        devices::parse_windows(&out.stdout).map_err(AppError::new)
    } else if cfg!(target_os = "linux") {
        let lsblk = tools::require(Tool::Lsblk)?;
        let base = "NAME,SIZE,TYPE,MODEL,VENDOR,SERIAL,TRAN,RM,HOTPLUG,RO,FSTYPE,LABEL,UUID,PARTTYPE,PARTLABEL";
        // Новий lsblk знає MOUNTPOINTS (кілька точок), старий — лише MOUNTPOINT.
        for cols in [format!("{base},MOUNTPOINTS,MOUNTPOINT"), format!("{base},MOUNTPOINT")] {
            let mut cmd = proc::command(&lsblk);
            cmd.args(["-J", "-b", "-p", "-o", &cols]);
            let out = proc::run_capture(&mut cmd)?;
            if out.ok() {
                return devices::parse_lsblk(&out.stdout).map_err(AppError::new);
            }
        }
        Err(AppError::new("lsblk не зміг отримати перелік пристроїв"))
    } else {
        Err(AppError::new("Запис на пристрої поки підтримується лише в Linux і Windows"))
    }
}

pub fn free_space(dir: &Path) -> Option<u64> {
    fs2::available_space(dir).ok()
}

pub fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".isoforge-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub hidden: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub ext: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirListing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<FsEntry>,
    pub free_space: Option<u64>,
}

pub fn list_dir(path: &str, show_hidden: bool) -> AppResult<DirListing> {
    let p = PathBuf::from(path);
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    let rd = std::fs::read_dir(&p).map_err(|e| AppError::new(format!("Не вдалося відкрити {}: {e}", p.display())))?;
    let mut entries = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let hidden = name.starts_with('.') || is_hidden_windows(&ent);
        if hidden && !show_hidden {
            continue;
        }
        let sym = ent.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        let meta = std::fs::metadata(ent.path()).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let ext = if is_dir { String::new() } else { Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default() };
        entries.push(FsEntry {
            path: ent.path().display().to_string(),
            name,
            is_dir,
            is_symlink: sym,
            hidden,
            size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()).unwrap_or(0),
            mtime: meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            ext,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(DirListing {
        path: display_path(&p),
        parent: p.parent().map(display_path),
        free_space: free_space(&p),
        entries,
    })
}

/// Шлях без префікса `\\?\`, який додає canonicalize у Windows.
fn display_path(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
}

#[cfg(windows)]
fn is_hidden_windows(ent: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    ent.metadata().map(|m| m.file_attributes() & 0x2 != 0).unwrap_or(false)
}

#[cfg(not(windows))]
fn is_hidden_windows(_: &std::fs::DirEntry) -> bool {
    false
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub name: String,
    pub path: String,
    pub kind: String,
}

pub fn places() -> Vec<Place> {
    let mut v = Vec::new();
    let mut add = |name: &str, p: Option<PathBuf>, kind: &str| {
        if let Some(p) = p.filter(|p| p.is_dir()) {
            v.push(Place { name: name.into(), path: p.display().to_string(), kind: kind.into() });
        }
    };
    add("Домівка", dirs::home_dir(), "home");
    add("Робочий стіл", dirs::desktop_dir(), "desktop");
    add("Завантаження", dirs::download_dir(), "download");
    add("Документи", dirs::document_dir(), "documents");
    if cfg!(windows) {
        for l in b'A'..=b'Z' {
            let root = format!("{}:\\", l as char);
            if Path::new(&root).exists() {
                add(&format!("Диск {}:", l as char), Some(PathBuf::from(&root)), "drive");
            }
        }
    } else {
        add("Корінь /", Some(PathBuf::from("/")), "drive");
        for base in ["/media", "/run/media", "/mnt"] {
            if let Ok(rd) = std::fs::read_dir(base) {
                for e in rd.flatten() {
                    let p = e.path();
                    // /media/<user>/<volume> або /mnt/<volume>
                    let inner: Vec<PathBuf> = if base != "/mnt" {
                        std::fs::read_dir(&p).map(|r| r.flatten().map(|x| x.path()).collect()).unwrap_or_default()
                    } else {
                        vec![p]
                    };
                    for q in inner {
                        let n = q.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        add(&n, Some(q), "volume");
                    }
                }
            }
        }
    }
    v
}
