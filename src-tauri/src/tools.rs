//! Виявлення зовнішніх утиліт (xorriso, genisoimage, wimlib, 7z, mkfs.*, pkexec…) і підказки щодо встановлення.

use crate::error::{AppError, AppResult};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Xorriso,
    /// genisoimage / mkisofs — збірка гібридних ISO 9660 + UDF (образи Windows).
    Genisoimage,
    /// oscdimg з Windows ADK — UDF-збірка у Windows.
    Oscdimg,
    /// wimlib-imagex — WIM / ESD.
    Wimlib,
    SevenZip,
    MkfsVfat,
    MkfsExfat,
    MkfsNtfs,
    Pkexec,
    Lsblk,
    Blkid,
    PowerShell,
}

impl Tool {
    pub const ALL: [Tool; 12] = [
        Tool::Xorriso,
        Tool::Genisoimage,
        Tool::Oscdimg,
        Tool::Wimlib,
        Tool::SevenZip,
        Tool::MkfsVfat,
        Tool::MkfsExfat,
        Tool::MkfsNtfs,
        Tool::Pkexec,
        Tool::Lsblk,
        Tool::Blkid,
        Tool::PowerShell,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Tool::Xorriso => "xorriso",
            Tool::Genisoimage => "genisoimage",
            Tool::Oscdimg => "oscdimg",
            Tool::Wimlib => "wimlib-imagex",
            Tool::SevenZip => "7z",
            Tool::MkfsVfat => "mkfs.vfat",
            Tool::MkfsExfat => "mkfs.exfat",
            Tool::MkfsNtfs => "mkfs.ntfs",
            Tool::Pkexec => "pkexec",
            Tool::Lsblk => "lsblk",
            Tool::Blkid => "blkid",
            Tool::PowerShell => "powershell",
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            Tool::Xorriso => "Збірка та редагування ISO-образів (ISO 9660 + Joliet + Rock Ridge)",
            Tool::Genisoimage => "Збірка гібридних ISO 9660 + UDF (образи Windows, файли > 4 ГБ)",
            Tool::Oscdimg => "Збірка UDF-образів Windows (Windows ADK)",
            Tool::Wimlib => "WIM ↔ ESD, видалення та об'єднання редакцій Windows",
            Tool::SevenZip => "Перегляд архівів (zip, 7z, img, wim…) та нестандартних образів",
            Tool::MkfsVfat => "Форматування розділу у FAT32",
            Tool::MkfsExfat => "Форматування розділу в exFAT",
            Tool::MkfsNtfs => "Форматування розділу в NTFS",
            Tool::Pkexec => "Підвищення прав для запису на пристрої",
            Tool::Lsblk => "Перелік дисків і розділів",
            Tool::Blkid => "UUID файлової системи для меню GRUB",
            Tool::PowerShell => "Перелік дисків і форматування (Windows)",
        }
    }

    /// Чи потрібна утиліта на поточній платформі.
    pub fn relevant(self) -> bool {
        match self {
            Tool::PowerShell | Tool::Oscdimg => cfg!(windows),
            Tool::MkfsVfat | Tool::MkfsExfat | Tool::MkfsNtfs | Tool::Pkexec | Tool::Lsblk | Tool::Blkid => {
                cfg!(target_os = "linux")
            }
            _ => true,
        }
    }

    fn candidates(self) -> &'static [&'static str] {
        match self {
            Tool::Xorriso => &["xorriso"],
            Tool::Genisoimage => &["genisoimage", "mkisofs"],
            Tool::Oscdimg => &["oscdimg"],
            Tool::Wimlib => &["wimlib-imagex", "wimlib"],
            Tool::SevenZip => &["7z", "7zz"],
            Tool::MkfsVfat => &["mkfs.vfat", "mkfs.fat"],
            Tool::MkfsExfat => &["mkfs.exfat"],
            Tool::MkfsNtfs => &["mkfs.ntfs", "mkntfs"],
            Tool::Pkexec => &["pkexec"],
            Tool::Lsblk => &["lsblk"],
            Tool::Blkid => &["blkid"],
            Tool::PowerShell => &["powershell", "pwsh"],
        }
    }
}

fn extra_locations(tool: Tool) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(windows) {
        if tool == Tool::SevenZip {
            for base in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
                if let Ok(p) = std::env::var(base) {
                    v.push(PathBuf::from(p).join("7-Zip").join("7z.exe"));
                }
            }
        }
        if tool == Tool::Xorriso {
            v.push(PathBuf::from(r"C:\msys64\usr\bin\xorriso.exe"));
            v.push(PathBuf::from(r"C:\cygwin64\bin\xorriso.exe"));
        }
        if tool == Tool::Genisoimage {
            v.push(PathBuf::from(r"C:\msys64\usr\bin\genisoimage.exe"));
            v.push(PathBuf::from(r"C:\cygwin64\bin\genisoimage.exe"));
            v.push(PathBuf::from(r"C:\cygwin64\bin\mkisofs.exe"));
        }
        if tool == Tool::Oscdimg {
            // Windows ADK: каталог залежить від архітектури хоста (amd64 / arm64 / x86).
            let arch = match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86" => "x86",
                _ => "amd64",
            };
            for base in ["ProgramFiles(x86)", "ProgramFiles"] {
                if let Ok(p) = std::env::var(base) {
                    v.push(
                        PathBuf::from(p)
                            .join(r"Windows Kits\10\Assessment and Deployment Kit\Deployment Tools")
                            .join(arch)
                            .join(r"Oscdimg\oscdimg.exe"),
                    );
                }
            }
        }
        if tool == Tool::Wimlib {
            for base in ["ProgramFiles", "LOCALAPPDATA"] {
                if let Ok(p) = std::env::var(base) {
                    v.push(PathBuf::from(p).join("wimlib").join("wimlib-imagex.exe"));
                }
            }
        }
    } else {
        // mkfs.* часто лежать у /sbin, якого може не бути в PATH звичайного користувача.
        for dir in ["/usr/sbin", "/sbin", "/usr/local/sbin", "/usr/local/bin", "/usr/bin"] {
            for c in tool.candidates() {
                v.push(PathBuf::from(dir).join(c));
            }
        }
    }
    v
}

pub fn find(tool: Tool) -> Option<PathBuf> {
    for c in tool.candidates() {
        if let Ok(p) = which::which(c) {
            return Some(p);
        }
    }
    extra_locations(tool).into_iter().find(|p| p.is_file())
}

pub fn require(tool: Tool) -> AppResult<PathBuf> {
    find(tool).ok_or_else(|| {
        AppError::with_hint(
            format!("Не знайдено утиліту «{}» — {}", tool.id(), tool.purpose().to_lowercase()),
            install_hint(tool),
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Distro {
    Debian,
    Fedora,
    Arch,
    Suse,
    Unknown,
}

fn detect_distro() -> Distro {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default().to_lowercase();
    let mut ids = String::new();
    for line in text.lines() {
        if line.starts_with("id=") || line.starts_with("id_like=") {
            ids.push_str(line);
            ids.push(' ');
        }
    }
    if ids.contains("debian") || ids.contains("ubuntu") {
        Distro::Debian
    } else if ids.contains("fedora") || ids.contains("rhel") {
        Distro::Fedora
    } else if ids.contains("arch") {
        Distro::Arch
    } else if ids.contains("suse") {
        Distro::Suse
    } else {
        Distro::Unknown
    }
}

pub fn install_hint(tool: Tool) -> String {
    if cfg!(windows) {
        return match tool {
            Tool::SevenZip => "Встановіть 7-Zip з https://www.7-zip.org (або winget install 7zip.7zip)".into(),
            Tool::Xorriso => "Встановіть xorriso через MSYS2 (pacman -S xorriso) і додайте C:\\msys64\\usr\\bin у PATH".into(),
            Tool::Genisoimage => "Встановіть cdrkit через MSYS2/Cygwin (genisoimage) або Windows ADK (oscdimg)".into(),
            Tool::Oscdimg => "Встановіть Windows ADK → «Deployment Tools» (oscdimg.exe): https://learn.microsoft.com/windows-hardware/get-started/adk-install".into(),
            Tool::Wimlib => "Завантажте wimlib для Windows з https://wimlib.net і додайте каталог з wimlib-imagex.exe у PATH".into(),
            Tool::PowerShell => "PowerShell входить до складу Windows — перевірте PATH".into(),
            _ => "Утиліта не потрібна у Windows".into(),
        };
    }
    if cfg!(target_os = "macos") {
        return format!("brew install {}", match tool {
            Tool::SevenZip => "p7zip",
            Tool::Genisoimage => "cdrtools",
            Tool::Wimlib => "wimlib",
            _ => tool.id(),
        });
    }
    let distro = detect_distro();
    let pkg = |deb: &str, fed: &str, arch: &str, suse: &str| -> String {
        match distro {
            Distro::Debian => format!("sudo apt install {deb}"),
            Distro::Fedora => format!("sudo dnf install {fed}"),
            Distro::Arch => format!("sudo pacman -S {arch}"),
            Distro::Suse => format!("sudo zypper install {suse}"),
            Distro::Unknown => format!("Встановіть пакет {deb} (Debian/Ubuntu) / {fed} (Fedora) / {arch} (Arch)"),
        }
    };
    match tool {
        Tool::Xorriso => pkg("xorriso", "xorriso", "libisoburn", "xorriso"),
        Tool::Genisoimage => pkg("genisoimage", "genisoimage", "cdrtools", "genisoimage"),
        Tool::Wimlib => pkg("wimtools", "wimlib-utils", "wimlib", "wimlib"),
        Tool::Oscdimg => "oscdimg потрібен лише у Windows".into(),
        Tool::SevenZip => pkg("p7zip-full", "p7zip p7zip-plugins", "7zip", "7zip"),
        Tool::MkfsVfat => pkg("dosfstools", "dosfstools", "dosfstools", "dosfstools"),
        Tool::MkfsExfat => pkg("exfatprogs", "exfatprogs", "exfatprogs", "exfatprogs"),
        Tool::MkfsNtfs => pkg("ntfs-3g", "ntfsprogs", "ntfs-3g", "ntfs-3g"),
        Tool::Pkexec => pkg("pkexec", "polkit", "polkit", "polkit"),
        Tool::Lsblk | Tool::Blkid => pkg("util-linux", "util-linux", "util-linux", "util-linux"),
        Tool::PowerShell => "PowerShell потрібен лише у Windows".into(),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub id: String,
    pub purpose: String,
    pub found: bool,
    pub path: Option<String>,
    pub install_hint: String,
}

pub fn status_all() -> Vec<ToolStatus> {
    Tool::ALL
        .iter()
        .filter(|t| t.relevant())
        .map(|&t| {
            let p = find(t);
            ToolStatus {
                id: t.id().into(),
                purpose: t.purpose().into(),
                found: p.is_some(),
                path: p.map(|p| p.display().to_string()),
                install_hint: install_hint(t),
            }
        })
        .collect()
}

/// Чи має поточний процес права root / адміністратора.
pub fn is_privileged() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(windows)]
    {
        unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Чи можна підвищити права для помічника (pkexec у Linux).
pub fn can_elevate() -> bool {
    if is_privileged() {
        return true;
    }
    cfg!(target_os = "linux") && find(Tool::Pkexec).is_some()
}
