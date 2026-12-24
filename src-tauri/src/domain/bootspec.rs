//! Завантажувальні записи El Torito для збірки «з каталогу» (genisoimage / oscdimg):
//! за вмістом майбутнього образу визначаємо BIOS- і UEFI-образи завантаження.
//! (Для редагування ISO через xorriso записи відтворюються з вихідного образу — див. jobs::boot_mode.)

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum BootLayout {
    /// Інсталятор / WinPE: boot/etfsboot.com + efi/microsoft/boot/efisys.bin.
    Windows,
    /// ISOLINUX (більшість Linux live-образів).
    Isolinux,
    /// GRUB2 El Torito (boot/grub/i386-pc/eltorito.img).
    Grub,
    /// Лише UEFI-образ без BIOS-завантажувача.
    EfiOnly,
    /// Взято з каталогу El Torito вихідного образу.
    Catalog,
    #[default]
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosBoot {
    /// Шлях у образі без початкового «/».
    pub image: String,
    pub load_size: u32,
    pub info_table: bool,
    pub catalog: String,
    /// Приховати каталог завантаження з дерева файлів (як у образах Microsoft).
    pub hide_catalog: bool,
    /// Емуляція El Torito: 0 — без емуляції, 1–3 — дискета, 4 — жорсткий диск.
    #[serde(default)]
    pub media: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootSpec {
    pub layout: BootLayout,
    pub bios: Option<BiosBoot>,
    /// UEFI El Torito образ (FAT), шлях без «/».
    pub efi: Option<String>,
    /// Приховані образи вихідного образу, які треба витягти перед збіркою.
    #[serde(skip)]
    pub hidden: Vec<HiddenImage>,
}

/// Завантажувальний образ без файлу у файловій системі вихідного образу: байти `pos..pos+len`
/// копіюються у файл `path` (шлях в образі без «/»), прихований з ISO 9660 / Joliet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenImage {
    pub path: String,
    pub pos: u64,
    pub len: u64,
}

impl BootSpec {
    pub fn is_bootable(&self) -> bool {
        self.bios.is_some() || self.efi.is_some()
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        let mark = |p: &str| if self.hidden.iter().any(|h| h.path == p) { " (прихований, з вихідного образу)" } else { "" };
        if let Some(b) = &self.bios {
            parts.push(format!("BIOS: {}{}", b.image, mark(&b.image)));
        }
        if let Some(e) = &self.efi {
            parts.push(format!("UEFI: {e}{}", mark(e)));
        }
        if parts.is_empty() {
            "не завантажувальний".into()
        } else {
            parts.join(", ")
        }
    }
}

/// Шукає шлях без урахування регістру; повертає справжнє написання без початкового «/».
fn find<'a>(paths: &'a [String], wanted: &str) -> Option<&'a str> {
    let w = wanted.trim_start_matches('/');
    paths.iter().map(|p| p.trim_start_matches('/')).find(|p| p.eq_ignore_ascii_case(w))
}

fn first<'a>(paths: &'a [String], candidates: &[&str]) -> Option<&'a str> {
    candidates.iter().find_map(|c| find(paths, c))
}

const LINUX_EFI_IMAGES: &[&str] = &[
    "boot/grub/efi.img",
    "EFI/BOOT/efiboot.img",
    "EFI/archiso/efiboot.img",
    "images/efiboot.img",
    "boot/efi.img",
    "efi.img",
    "EFI/efiboot.img",
    "boot/grub/efiboot.img",
];

/// Визначає завантажувальні образи за списком шляхів майбутнього ISO (абсолютні, «/dir/file»).
/// `efi_no_prompt` — для Windows брати efisys_noprompt.bin (без «Press any key to boot from CD»).
pub fn detect(paths: &[String], efi_no_prompt: bool) -> BootSpec {
    // Windows / WinPE.
    let etfs = find(paths, "boot/etfsboot.com");
    let efisys = if efi_no_prompt {
        first(paths, &["efi/microsoft/boot/efisys_noprompt.bin", "efi/microsoft/boot/efisys.bin"])
    } else {
        first(paths, &["efi/microsoft/boot/efisys.bin", "efi/microsoft/boot/efisys_noprompt.bin"])
    };
    if etfs.is_some() || efisys.is_some() {
        return BootSpec {
            layout: BootLayout::Windows,
            bios: etfs.map(|p| BiosBoot {
                image: p.to_string(),
                load_size: 8,
                info_table: false,
                catalog: "boot.catalog".into(),
                hide_catalog: true,
                media: 0,
            }),
            efi: efisys.map(str::to_string),
            hidden: Vec::new(),
        };
    }
    let efi = first(paths, LINUX_EFI_IMAGES).map(str::to_string);
    // ISOLINUX.
    for dir in ["isolinux", "boot/isolinux", "syslinux", "boot/syslinux"] {
        if let Some(bin) = find(paths, &format!("{dir}/isolinux.bin")) {
            let real_dir = bin.rsplit_once('/').map(|(d, _)| d).unwrap_or(dir);
            let catalog = find(paths, &format!("{dir}/boot.cat")).map(str::to_string).unwrap_or_else(|| format!("{real_dir}/boot.cat"));
            return BootSpec {
                layout: BootLayout::Isolinux,
                bios: Some(BiosBoot { image: bin.to_string(), load_size: 4, info_table: true, catalog, hide_catalog: false, media: 0 }),
                efi,
                hidden: Vec::new(),
            };
        }
    }
    // GRUB2 El Torito.
    if let Some(img) = find(paths, "boot/grub/i386-pc/eltorito.img") {
        return BootSpec {
            layout: BootLayout::Grub,
            bios: Some(BiosBoot {
                image: img.to_string(),
                load_size: 4,
                info_table: true,
                catalog: "boot.catalog".into(),
                hide_catalog: true,
                media: 0,
            }),
            efi,
            hidden: Vec::new(),
        };
    }
    match efi {
        Some(e) => BootSpec { layout: BootLayout::EfiOnly, bios: None, efi: Some(e), hidden: Vec::new() },
        None => BootSpec::default(),
    }
}

/// Завантажувальний файл з каталогу El Torito вихідного образу.
#[derive(Debug, Clone)]
pub struct CatalogFile {
    /// 0 — BIOS, 0xEF — UEFI.
    pub platform: u8,
    pub media: u8,
    pub sectors: u16,
    pub path: String,
    pub info_table: bool,
    /// Прихований образ: (зсув, довжина) у вихідному образі.
    pub hidden: Option<(u64, u64)>,
}

/// Відтворює завантаження за каталогом El Torito вихідного образу (лише файли, що лишились у сесії).
pub fn from_catalog(files: &[CatalogFile], catalog_path: Option<&str>, live: &[String]) -> BootSpec {
    let alive = |f: &CatalogFile| f.hidden.is_some() || live.contains(&f.path);
    let bios = files.iter().find(|f| f.platform == 0 && alive(f));
    let efi = files.iter().find(|f| f.platform == 0xEF && alive(f));
    let hidden = [bios, efi]
        .into_iter()
        .flatten()
        .filter_map(|f| f.hidden.map(|(pos, len)| HiddenImage { path: f.path.trim_start_matches('/').to_string(), pos, len }))
        .collect();
    let (catalog, hide) = match catalog_path.filter(|c| live.iter().any(|l| l == c)) {
        Some(c) => (c.trim_start_matches('/').to_string(), false),
        None => ("boot.catalog".to_string(), true),
    };
    BootSpec {
        layout: if bios.is_some() || efi.is_some() { BootLayout::Catalog } else { BootLayout::None },
        bios: bios.map(|b| BiosBoot {
            image: b.path.trim_start_matches('/').to_string(),
            load_size: if b.sectors == 0 { 4 } else { b.sectors as u32 },
            info_table: b.info_table,
            catalog,
            hide_catalog: hide,
            media: b.media,
        }),
        efi: efi.map(|e| e.path.trim_start_matches('/').to_string()),
        hidden,
    }
}

/// Остаточний вибір: відома схема Windows (підтримує efisys_noprompt) → каталог вихідного образу →
/// евристика за іменами файлів (ISOLINUX, GRUB, EFI-образ).
pub fn choose(heuristic: BootSpec, catalog: Option<BootSpec>) -> BootSpec {
    if heuristic.layout == BootLayout::Windows {
        return heuristic;
    }
    match catalog {
        Some(c) if c.is_bootable() => {
            let mut c = c;
            if c.efi.is_none() {
                c.efi = heuristic.efi;
            }
            c
        }
        _ => heuristic,
    }
}

/// Чи схоже це на інсталятор / WinPE Windows (тоді за замовчуванням збираємо UDF).
pub fn looks_like_windows(paths: &[String]) -> bool {
    first(
        paths,
        &["sources/install.wim", "sources/install.esd", "sources/install.swm", "sources/boot.wim", "boot/etfsboot.com", "bootmgr"],
    )
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn windows_layout() {
        let paths = p(&["/BOOT/ETFSBOOT.COM", "/efi/microsoft/boot/efisys.bin", "/efi/microsoft/boot/efisys_noprompt.bin", "/sources/install.esd"]);
        let b = detect(&paths, false);
        assert_eq!(b.layout, BootLayout::Windows);
        let bios = b.bios.clone().unwrap();
        assert_eq!((bios.image.as_str(), bios.load_size, bios.info_table), ("BOOT/ETFSBOOT.COM", 8, false));
        assert_eq!(b.efi.as_deref(), Some("efi/microsoft/boot/efisys.bin"));
        assert_eq!(detect(&paths, true).efi.as_deref(), Some("efi/microsoft/boot/efisys_noprompt.bin"));
        assert!(looks_like_windows(&paths));
        assert_eq!(b.describe(), "BIOS: BOOT/ETFSBOOT.COM, UEFI: efi/microsoft/boot/efisys.bin");
    }

    #[test]
    fn linux_layouts() {
        let b = detect(&p(&["/isolinux/isolinux.bin", "/isolinux/boot.cat", "/boot/grub/efi.img", "/casper/vmlinuz"]), false);
        assert_eq!(b.layout, BootLayout::Isolinux);
        let bios = b.bios.unwrap();
        assert_eq!(bios.catalog, "isolinux/boot.cat");
        assert!(bios.info_table);
        assert_eq!(b.efi.as_deref(), Some("boot/grub/efi.img"));

        let g = detect(&p(&["/boot/grub/i386-pc/eltorito.img", "/EFI/BOOT/efiboot.img"]), false);
        assert_eq!(g.layout, BootLayout::Grub);
        assert_eq!(g.efi.as_deref(), Some("EFI/BOOT/efiboot.img"));

        let e = detect(&p(&["/images/efiboot.img"]), false);
        assert_eq!(e.layout, BootLayout::EfiOnly);
        assert!(e.bios.is_none());

        let cat = from_catalog(
            &[
                CatalogFile { platform: 0, media: 0, sectors: 4, path: "/BOOT/LOADER.BIN".into(), info_table: true, hidden: None },
                CatalogFile { platform: 0xEF, media: 0, sectors: 0, path: "/BOOT/EFI.IMG".into(), info_table: false, hidden: None },
            ],
            Some("/BOOT/BOOT.CAT"),
            &p(&["/BOOT/LOADER.BIN", "/BOOT/EFI.IMG", "/BOOT/BOOT.CAT"]),
        );
        assert_eq!(cat.layout, BootLayout::Catalog);
        let b = cat.bios.clone().unwrap();
        assert_eq!((b.image.as_str(), b.load_size, b.info_table, b.catalog.as_str(), b.hide_catalog), ("BOOT/LOADER.BIN", 4, true, "BOOT/BOOT.CAT", false));
        assert_eq!(cat.efi.as_deref(), Some("BOOT/EFI.IMG"));
        // Видалений з сесії завантажувач не використовується.
        let gone = from_catalog(&[CatalogFile { platform: 0, media: 0, sectors: 4, path: "/x.bin".into(), info_table: false, hidden: None }], None, &[]);
        assert!(!gone.is_bootable());
        assert_eq!(choose(detect(&p(&["/readme"]), false), Some(cat.clone())).layout, BootLayout::Catalog);
        let win = detect(&p(&["/boot/etfsboot.com"]), false);
        assert_eq!(choose(win, Some(cat)).layout, BootLayout::Windows);

        let n = detect(&p(&["/readme.txt"]), false);
        assert!(!n.is_bootable());
        assert!(!looks_like_windows(&p(&["/casper/vmlinuz"])));
    }
}
