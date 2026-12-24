//! Визначення типу завантажувального образу та генерація меню GRUB2
//! (прямий виклик linux/initrd з розпакованого вмісту або loopback з ISO-файлу).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Family {
    /// Ubuntu, Mint, elementary, Pop!_OS… (casper)
    Casper,
    /// Debian Live, Kali… (live-boot)
    DebianLive,
    /// Arch Linux, Manjaro та похідні archiso
    Archiso,
    /// Fedora / RHEL live (dracut dmsquash-live)
    FedoraLive,
    /// Інсталятор Windows (лише UEFI chainload)
    Windows,
    /// Невідомий дистрибутив з EFI-завантажувачем
    GenericEfi,
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BootDetect {
    pub family: Family,
    pub title: String,
    pub kernel: Option<String>,
    pub initrds: Vec<String>,
    pub efi_loader: Option<String>,
    /// Усі EFI-завантажувачі за архітектурою GRUB (`$grub_cpu`): x86_64, i386, arm64, riscv64…
    pub efi_loaders: Vec<(String, String)>,
    /// Базовий каталог archiso (зазвичай "arch").
    pub arch_base: Option<String>,
}

/// Стандартні імена EFI-завантажувачів знімних носіїв (UEFI spec 3.5.1.1) → значення `$grub_cpu`.
const EFI_LOADERS: &[(&str, &str)] = &[
    ("x86_64", "/EFI/BOOT/BOOTX64.EFI"),
    ("arm64", "/EFI/BOOT/BOOTAA64.EFI"),
    ("i386", "/EFI/BOOT/BOOTIA32.EFI"),
    ("riscv64", "/EFI/BOOT/BOOTRISCV64.EFI"),
    ("arm", "/EFI/BOOT/BOOTARM.EFI"),
    ("loongarch64", "/EFI/BOOT/BOOTLOONGARCH64.EFI"),
];

/// Людська назва архітектури для `$grub_cpu`.
pub fn arch_title(cpu: &str) -> &'static str {
    match cpu {
        "x86_64" => "x64",
        "arm64" => "ARM64",
        "i386" => "x86 (32-біт)",
        "riscv64" => "RISC-V 64",
        "arm" => "ARM (32-біт)",
        "loongarch64" => "LoongArch64",
        _ => "?",
    }
}

/// Архітектури, для яких образ має EFI-завантажувач або інсталятор Windows.
pub fn arches(paths: &[String]) -> Vec<String> {
    let mut v: Vec<String> = EFI_LOADERS
        .iter()
        .filter(|(_, p)| find_ci(paths, p).is_some())
        .map(|(cpu, _)| arch_title(cpu).to_string())
        .collect();
    // Інсталятор Windows x86 (32-біт) не має BOOTIA32.EFI, але має BIOS-завантажувач і sources/.
    if v.is_empty() && find_ci(paths, "/bootmgr").is_some() && find_ci(paths, "/sources/boot.wim").is_some() {
        v.push("x86 / BIOS".into());
    }
    v
}

fn find_ci<'a>(paths: &'a [String], wanted: &str) -> Option<&'a String> {
    paths.iter().find(|p| p.eq_ignore_ascii_case(wanted))
}

fn first_with_prefix<'a>(paths: &'a [String], dir: &str, prefixes: &[&str]) -> Option<&'a String> {
    let dir_l = dir.to_lowercase();
    let mut c: Vec<&String> = paths
        .iter()
        .filter(|p| {
            let l = p.to_lowercase();
            l.rsplit_once('/').is_some_and(|(d, f)| d == dir_l && prefixes.iter().any(|pre| f.starts_with(pre)))
        })
        .collect();
    c.sort_by_key(|p| p.len());
    c.into_iter().next()
}

/// Аналізує список шляхів образу (абсолютні, як у сесії) та мітку тому.
pub fn detect(paths: &[String], volume_id: &str) -> BootDetect {
    let efi_loaders: Vec<(String, String)> =
        EFI_LOADERS.iter().filter_map(|(cpu, w)| find_ci(paths, w).map(|p| (cpu.to_string(), p.clone()))).collect();
    // Для сумісності: «основний» завантажувач — під архітектуру цього комп'ютера, інакше перший знайдений.
    let host_cpu = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86" => "i386",
        a => a,
    };
    let efi = efi_loaders.iter().find(|(c, _)| c == host_cpu).or(efi_loaders.first()).map(|(_, p)| p.clone());
    let title_base = if volume_id.trim().is_empty() { "ISO".to_string() } else { volume_id.trim().to_string() };
    let mk = |family, kernel: Option<&String>, initrds: Vec<&String>, arch_base: Option<String>| BootDetect {
        family,
        title: title_base.clone(),
        kernel: kernel.cloned(),
        initrds: initrds.into_iter().cloned().collect(),
        efi_loader: efi.clone(),
        efi_loaders: efi_loaders.clone(),
        arch_base,
    };

    // Ubuntu/casper
    if let Some(k) = first_with_prefix(paths, "/casper", &["vmlinuz"]) {
        if let Some(i) = first_with_prefix(paths, "/casper", &["initrd"]) {
            return mk(Family::Casper, Some(k), vec![i], None);
        }
    }
    // Debian live
    if let Some(k) = first_with_prefix(paths, "/live", &["vmlinuz"]) {
        if let Some(i) = first_with_prefix(paths, "/live", &["initrd"]) {
            return mk(Family::DebianLive, Some(k), vec![i], None);
        }
    }
    // archiso: /<base>/boot/{x86_64,aarch64}/vmlinuz-*
    for p in paths {
        let l = p.to_lowercase();
        let parts: Vec<&str> = l.trim_start_matches('/').split('/').collect();
        if parts.len() == 4 && parts[1] == "boot" && matches!(parts[2], "x86_64" | "aarch64") && parts[3].starts_with("vmlinuz") {
            let base_orig = p.trim_start_matches('/').split('/').next().unwrap_or("arch").to_string();
            let arch_dir = p.trim_start_matches('/').split('/').nth(2).unwrap_or("x86_64").to_string();
            let dir = format!("/{base_orig}/boot/{arch_dir}");
            let suffix = parts[3].trim_start_matches("vmlinuz");
            let wanted = format!("initramfs{suffix}.img");
            let init = paths.iter().find(|q| q.to_lowercase() == format!("{}/{wanted}", dir.to_lowercase()));
            if let Some(init) = init {
                let mut initrds: Vec<&String> = Vec::new();
                for uc in ["intel-ucode.img", "amd-ucode.img"] {
                    if let Some(u) = paths.iter().find(|q| q.to_lowercase() == format!("/{}/boot/{uc}", base_orig.to_lowercase())) {
                        initrds.push(u);
                    }
                }
                initrds.push(init);
                return mk(Family::Archiso, Some(p), initrds, Some(base_orig));
            }
        }
    }
    // Fedora live
    if let (Some(k), Some(i)) = (find_ci(paths, "/images/pxeboot/vmlinuz"), find_ci(paths, "/images/pxeboot/initrd.img")) {
        return mk(Family::FedoraLive, Some(k), vec![i], None);
    }
    if find_ci(paths, "/bootmgr").is_some() && find_ci(paths, "/sources/boot.wim").is_some() {
        return mk(Family::Windows, None, vec![], None);
    }
    if efi.is_some() {
        return mk(Family::GenericEfi, None, vec![], None);
    }
    mk(Family::Unknown, None, vec![], None)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GrubTarget {
    /// UUID файлової системи розділу (як показує blkid), якщо відомий.
    pub fs_uuid: Option<String>,
    pub fs_label: String,
    /// Файлова система: fat32 / exfat / ntfs / iso9660 — для insmod.
    pub fs: String,
    /// Опис розділу для заголовка меню, наприклад «sda3».
    pub part_name: String,
    /// Шлях до ISO-файлу на розділі для loopback (наприклад «/isos/ubuntu.iso»).
    pub loopback_iso: Option<String>,
    /// Мітка тому всередині ISO (для Fedora loopback).
    pub iso_volume_id: String,
}

fn insmod_for(fs: &str) -> &'static str {
    match fs {
        "fat32" | "vfat" | "fat" => "fat",
        "exfat" => "exfat",
        "ntfs" => "ntfs",
        _ => "iso9660",
    }
}

fn search_line(t: &GrubTarget) -> String {
    match &t.fs_uuid {
        Some(u) if !u.is_empty() => format!("    search --no-floppy --fs-uuid --set=root {u}"),
        _ => format!("    search --no-floppy --label --set=root \"{}\"", t.fs_label.replace('"', "")),
    }
}

fn uuid_or_label_dev(t: &GrubTarget) -> String {
    match &t.fs_uuid {
        Some(u) if !u.is_empty() => format!("/dev/disk/by-uuid/{u}"),
        _ => format!("/dev/disk/by-label/{}", t.fs_label.replace(' ', "\\x20")),
    }
}

fn esc_title(s: &str) -> String {
    s.replace('"', "'")
}

/// Генерує фрагмент для /etc/grub.d/40_custom.
pub fn generate(d: &BootDetect, t: &GrubTarget, app_version: &str) -> String {
    let mut o = String::new();
    o.push_str(&format!("# Згенеровано MegaISO {app_version} для «{}» на розділі {}\n", d.title, t.part_name));
    o.push_str("# Додайте цей фрагмент у /etc/grub.d/40_custom і виконайте:\n");
    o.push_str("#   sudo update-grub   (Debian/Ubuntu)  або  sudo grub-mkconfig -o /boot/grub/grub.cfg\n");
    o.push_str("# Для Fedora: sudo grub2-mkconfig -o /boot/grub2/grub.cfg\n\n");

    let header = |o: &mut String, title: &str| {
        o.push_str(&format!("menuentry \"{}\" {{\n", esc_title(title)));
        o.push_str("    insmod part_gpt\n    insmod part_msdos\n");
        o.push_str(&format!("    insmod {}\n", insmod_for(&t.fs)));
        o.push_str(&search_line(t));
        o.push('\n');
    };
    let dev = uuid_or_label_dev(t);

    // 1. Прямий запуск ядра з розпакованого вмісту.
    if let Some(k) = &d.kernel {
        let params = match d.family {
            Family::Casper => "boot=casper quiet splash ---".to_string(),
            Family::DebianLive => "boot=live components quiet splash".to_string(),
            Family::Archiso => format!("archisobasedir={} archisodevice={dev}", d.arch_base.as_deref().unwrap_or("arch")),
            Family::FedoraLive => match &t.fs_uuid {
                Some(u) if !u.is_empty() => format!("root=live:UUID={u} rd.live.image quiet"),
                _ => format!("root=live:LABEL={} rd.live.image quiet", t.fs_label),
            },
            _ => String::new(),
        };
        header(&mut o, &format!("{} (MegaISO, {})", d.title, t.part_name));
        o.push_str(&format!("    linux {k} {params}\n"));
        o.push_str(&format!("    initrd {}\n", d.initrds.join(" ")));
        o.push_str("}\n\n");
    }

    // 2. Loopback з ISO-файлу на розділі.
    if let (Some(iso), Some(k)) = (&t.loopback_iso, &d.kernel) {
        let params = match d.family {
            Family::Casper => "boot=casper iso-scan/filename=${isofile} quiet splash ---".to_string(),
            Family::DebianLive => "boot=live components findiso=${isofile} quiet splash".to_string(),
            Family::Archiso => format!(
                "archisobasedir={} img_dev={dev} img_loop=${{isofile}} earlymodules=loop",
                d.arch_base.as_deref().unwrap_or("arch")
            ),
            Family::FedoraLive => format!("iso-scan/filename=${{isofile}} root=live:CDLABEL={} rd.live.image quiet", t.iso_volume_id),
            _ => String::new(),
        };
        o.push_str(&format!("menuentry \"{} (MegaISO, ISO loopback)\" {{\n", esc_title(&d.title)));
        o.push_str("    insmod part_gpt\n    insmod part_msdos\n");
        o.push_str(&format!("    insmod {}\n    insmod loopback\n    insmod iso9660\n", insmod_for(&t.fs)));
        o.push_str(&search_line(t));
        o.push('\n');
        o.push_str(&format!("    set isofile=\"{iso}\"\n"));
        o.push_str("    loopback loop ${isofile}\n");
        o.push_str(&format!("    linux (loop){k} {params}\n"));
        let initrds: Vec<String> = d.initrds.iter().map(|i| format!("(loop){i}")).collect();
        o.push_str(&format!("    initrd {}\n", initrds.join(" ")));
        o.push_str("}\n\n");
    }

    // 3. UEFI chainload (Windows, невідомі дистрибутиви, запасний варіант).
    if let Some(efi) = &d.efi_loader {
        header(&mut o, &format!("{} (MegaISO, UEFI chainload, {})", d.title, t.part_name));
        if d.efi_loaders.len() > 1 {
            // Мультиархітектурний носій: завантажувач обирається під процесор, на якому працює GRUB.
            for (i, (cpu, path)) in d.efi_loaders.iter().enumerate() {
                let kw = if i == 0 { "if" } else { "elif" };
                o.push_str(&format!("    {kw} [ \"${{grub_cpu}}\" = \"{cpu}\" ]; then\n        chainloader {path}\n"));
            }
            o.push_str(&format!("    else\n        chainloader {efi}\n    fi\n"));
        } else {
            o.push_str(&format!("    chainloader {efi}\n"));
        }
        o.push_str("}\n\n");
    }

    if d.kernel.is_none() && d.efi_loader.is_none() {
        o.push_str("# Не вдалося визначити ядро або EFI-завантажувач у цьому образі.\n");
        o.push_str("# Шаблон для ручного заповнення:\n");
        header(&mut o, &format!("{} (MegaISO, вручну)", d.title));
        o.push_str("    # linux /шлях/до/vmlinuz параметри\n    # initrd /шлях/до/initrd\n}\n");
    } else if d.family == Family::Windows {
        o.push_str("# Інсталятор Windows завантажується лише в режимі UEFI через chainloader.\n");
    }
    o
}

/// Мітка файлової системи з урахуванням обмежень FS (FAT: 11 символів ASCII верхнього регістру).
pub fn fs_label(volume_id: &str, fs: &str) -> String {
    let (max, upper) = match fs {
        "fat32" => (11, true),
        "exfat" => (15, false),
        _ => (32, false),
    };
    let mut s: String = volume_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .map(|c| if upper { c.to_ascii_uppercase() } else { c })
        .collect();
    s = s.trim().to_string();
    if s.is_empty() {
        s = "MEGAISO".into();
    }
    s.chars().take(max).collect::<String>().trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn target(loop_iso: Option<&str>) -> GrubTarget {
        GrubTarget {
            fs_uuid: Some("ABCD-1234".into()),
            fs_label: "UBUNTU".into(),
            fs: "fat32".into(),
            part_name: "sda3".into(),
            loopback_iso: loop_iso.map(str::to_string),
            iso_volume_id: "Ubuntu 24.04".into(),
        }
    }

    #[test]
    fn detects_ubuntu_and_generates_both_entries() {
        let paths = p(&["/casper", "/casper/vmlinuz", "/casper/initrd", "/EFI/BOOT/BOOTX64.EFI", "/boot/grub/grub.cfg"]);
        let d = detect(&paths, "Ubuntu 24.04 LTS amd64");
        assert_eq!(d.family, Family::Casper);
        assert_eq!(d.kernel.as_deref(), Some("/casper/vmlinuz"));
        let cfg = generate(&d, &target(Some("/isos/ubuntu.iso")), "0.1.0");
        assert!(cfg.contains("search --no-floppy --fs-uuid --set=root ABCD-1234"));
        assert!(cfg.contains("linux /casper/vmlinuz boot=casper quiet splash ---"));
        assert!(cfg.contains("initrd /casper/initrd\n"));
        assert!(cfg.contains("loopback loop ${isofile}"));
        assert!(cfg.contains("linux (loop)/casper/vmlinuz boot=casper iso-scan/filename=${isofile}"));
        assert!(cfg.contains("chainloader /EFI/BOOT/BOOTX64.EFI"));
        assert!(cfg.contains("insmod fat"));
        // Фігурні дужки збалансовані.
        assert_eq!(cfg.matches('{').count() - cfg.matches("${").count(), cfg.matches('}').count() - cfg.matches("${").count());
    }

    #[test]
    fn detects_arch_with_microcode() {
        let paths = p(&[
            "/arch/boot/x86_64/vmlinuz-linux",
            "/arch/boot/x86_64/initramfs-linux.img",
            "/arch/boot/intel-ucode.img",
            "/arch/boot/amd-ucode.img",
        ]);
        let d = detect(&paths, "ARCH_202412");
        assert_eq!(d.family, Family::Archiso);
        assert_eq!(d.initrds.len(), 3);
        assert_eq!(d.initrds.last().unwrap(), "/arch/boot/x86_64/initramfs-linux.img");
        let cfg = generate(&d, &target(None), "0.1.0");
        assert!(cfg.contains("archisobasedir=arch archisodevice=/dev/disk/by-uuid/ABCD-1234"));
        assert!(cfg.contains("initrd /arch/boot/intel-ucode.img /arch/boot/amd-ucode.img /arch/boot/x86_64/initramfs-linux.img"));
        assert!(!cfg.contains("loopback"));
    }

    #[test]
    fn detects_debian_fedora_windows() {
        let deb = detect(&p(&["/live/vmlinuz-6.1.0-18-amd64", "/live/initrd.img-6.1.0-18-amd64", "/live/vmlinuz"]), "d-live");
        assert_eq!(deb.family, Family::DebianLive);
        assert_eq!(deb.kernel.as_deref(), Some("/live/vmlinuz"));
        let fed = detect(&p(&["/images/pxeboot/vmlinuz", "/images/pxeboot/initrd.img"]), "Fedora-WS-Live-41");
        assert_eq!(fed.family, Family::FedoraLive);
        let mut t = target(None);
        t.fs_uuid = None;
        let cfg = generate(&fed, &t, "0.1.0");
        assert!(cfg.contains("root=live:LABEL=UBUNTU"));
        assert!(cfg.contains("search --no-floppy --label --set=root \"UBUNTU\""));
        let win = detect(&p(&["/bootmgr", "/sources/boot.wim", "/efi/boot/bootx64.efi"]), "CCCOMA");
        assert_eq!(win.family, Family::Windows);
        let cfg = generate(&win, &target(None), "0.1.0");
        assert!(cfg.contains("chainloader /efi/boot/bootx64.efi"));
        assert!(!cfg.contains("linux "));
    }

    #[test]
    fn multi_arch_efi_and_arm_archiso() {
        let paths = p(&["/EFI/BOOT/BOOTX64.EFI", "/EFI/BOOT/BOOTAA64.EFI", "/readme"]);
        let d = detect(&paths, "MULTI");
        assert_eq!(d.family, Family::GenericEfi);
        assert_eq!(d.efi_loaders.len(), 2);
        assert_eq!(arches(&paths), vec!["x64", "ARM64"]);
        let cfg = generate(&d, &target(None), "0.2.0");
        assert!(cfg.contains("if [ \"${grub_cpu}\" = \"x86_64\" ]; then\n        chainloader /EFI/BOOT/BOOTX64.EFI"));
        assert!(cfg.contains("elif [ \"${grub_cpu}\" = \"arm64\" ]; then\n        chainloader /EFI/BOOT/BOOTAA64.EFI"));
        assert!(cfg.contains("    fi\n}"));

        let arm = detect(&p(&["/arch/boot/aarch64/Image", "/arch/boot/aarch64/vmlinuz-linux", "/arch/boot/aarch64/initramfs-linux.img"]), "ALARM");
        assert_eq!(arm.family, Family::Archiso);
        assert_eq!(arm.initrds, vec!["/arch/boot/aarch64/initramfs-linux.img"]);
        let win32 = p(&["/bootmgr", "/sources/boot.wim"]);
        assert_eq!(arches(&win32), vec!["x86 / BIOS"]);
    }

    #[test]
    fn unknown_gives_template() {
        let d = detect(&p(&["/readme.txt"]), "");
        assert_eq!(d.family, Family::Unknown);
        assert!(generate(&d, &target(None), "0.1.0").contains("вручну"));
    }

    #[test]
    fn labels_respect_fs_limits() {
        assert_eq!(fs_label("Ubuntu 24.04 LTS amd64", "fat32"), "UBUNTU 2404");
        assert_eq!(fs_label("Ubuntu 24.04 LTS amd64", "exfat"), "Ubuntu 2404 LTS");
        assert_eq!(fs_label("!!!", "ntfs"), "MEGAISO");
    }
}
