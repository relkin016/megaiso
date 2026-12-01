//! Захисні правила (Safety Guardrails): які диски й розділи можна обирати як ціль запису.
//! Чисті функції — легко покрити тестами й повторно виконати у привілейованому помічнику.

use super::devices::*;
use serde::Serialize;

/// Точки монтування, розділи з якими заборонено перезаписувати.
pub const PROTECTED_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/efi", "/home", "/usr", "/var", "[SWAP]"];

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    /// Чи є пристрій системним (його/нащадків змонтовано як /, /boot, swap, C:\ …).
    pub system: bool,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

impl Assessment {
    pub fn allowed(&self) -> bool {
        self.blockers.is_empty()
    }
}

/// Причини, з яких пристрій (або його нащадки) є системним.
pub fn protected_usage(dev: &BlockDevice) -> Vec<String> {
    let mut reasons = Vec::new();
    for d in dev.walk() {
        for m in &d.mountpoints {
            if PROTECTED_MOUNTS.contains(&m.as_str()) {
                let what = if m == "[SWAP]" { "swap".to_string() } else { format!("змонтовано як {m}") };
                reasons.push(format!("{} — {what}", d.name));
            }
        }
        if d.fstype == "swap" && !d.mountpoints.iter().any(|m| m == "[SWAP]") {
            reasons.push(format!("{} — розділ підкачки (swap)", d.name));
        }
        let pt = d.part_type.as_str();
        if d.kind == DevKind::Part {
            if pt == GUID_ESP || pt == "0xef" || d.flags.iter().any(|f| f == "esp") {
                reasons.push(format!("{} — системний розділ EFI (ESP)", d.name));
            }
            if pt == GUID_MS_RECOVERY || pt == "0x27" || d.flags.iter().any(|f| f == "recovery") {
                reasons.push(format!("{} — розділ відновлення Windows (Recovery)", d.name));
            }
            if pt == GUID_MSR || d.flags.iter().any(|f| f == "msr") {
                reasons.push(format!("{} — службовий розділ Microsoft (MSR)", d.name));
            }
            if pt == GUID_BIOS_BOOT {
                reasons.push(format!("{} — BIOS boot partition (GRUB)", d.name));
            }
            if pt == GUID_XBOOTLDR {
                reasons.push(format!("{} — розділ завантажувача (XBOOTLDR)", d.name));
            }
            if pt == GUID_LINUX_SWAP || pt == "0x82" {
                reasons.push(format!("{} — розділ підкачки (swap)", d.name));
            }
        }
        if d.flags.iter().any(|f| f == "system-drive") {
            reasons.push(format!("{} — системний диск Windows ({}:\\)", d.name, d.drive_letter.clone().unwrap_or_default()));
        }
        if d.kind == DevKind::Part && d.flags.iter().any(|f| f == "boot") {
            reasons.push(format!("{} — завантажувальний том Windows", d.name));
        }
        if d.kind == DevKind::Disk && d.flags.iter().any(|f| f == "boot" || f == "system") {
            reasons.push(format!("{} — диск, з якого завантажена Windows", d.name));
        }
    }
    reasons.dedup();
    reasons
}

/// Оцінка придатності `dev` як цілі запису. `disk` — фізичний диск, якому він належить (або він сам).
pub fn assess(dev: &BlockDevice, disk: &BlockDevice) -> Assessment {
    let mut a = Assessment::default();
    if dev.kind == DevKind::Other {
        a.blockers.push(format!("Тип пристрою «{}» не підтримується як ціль запису", dev.raw_type));
        return a;
    }
    let reasons = protected_usage(dev);
    if !reasons.is_empty() {
        a.system = true;
        let what = if dev.kind == DevKind::Disk { "Системний диск" } else { "Системний розділ" };
        a.blockers.push(format!("{what}: {}", reasons.join("; ")));
    }
    if dev.read_only {
        a.blockers.push("Пристрій доступний лише для читання".into());
    }
    if dev.size == 0 {
        a.blockers.push("Нульовий розмір (немає носія?)".into());
    }
    if dev.kind == DevKind::Part && dev.path != disk.path {
        let disk_reasons = protected_usage(disk);
        if !disk_reasons.is_empty() && reasons.is_empty() {
            a.warnings.push(format!(
                "Розділ розташований на системному диску {} — перевірте, що обрано саме потрібний розділ",
                disk.name
            ));
        }
    }
    let other_mounts: Vec<String> = dev
        .walk()
        .iter()
        .flat_map(|d| d.mountpoints.iter())
        .filter(|m| !PROTECTED_MOUNTS.contains(&m.as_str()))
        .cloned()
        .collect();
    if !other_mounts.is_empty() && a.blockers.is_empty() {
        a.warnings.push(format!("Змонтовано: {} — буде відмонтовано перед записом", other_mounts.join(", ")));
    }
    if !disk.removable {
        a.warnings.push("Внутрішній (незнімний) накопичувач".into());
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disks() -> Vec<BlockDevice> {
        parse_lsblk(TEST_LSBLK).unwrap()
    }

    fn check(path: &str) -> Assessment {
        let d = disks();
        let (dev, disk) = locate(&d, path).unwrap();
        assess(dev, disk)
    }

    #[test]
    fn blocks_linux_system_disk_and_partitions() {
        let a = check("/dev/sda");
        assert!(a.system && !a.allowed());
        assert!(a.blockers[0].contains("змонтовано як /"), "{:?}", a.blockers);
        assert!(a.blockers[0].contains("swap"));
        assert!(!check("/dev/sda1").allowed(), "ESP / /boot/efi");
        assert!(!check("/dev/sda2").allowed(), "LUKS з коренем усередині");
        assert!(!check("/dev/sda4").allowed(), "swap");
    }

    #[test]
    fn allows_spare_partition_on_system_disk_with_warning() {
        let a = check("/dev/sda3");
        assert!(a.allowed(), "{:?}", a.blockers);
        assert!(a.warnings.iter().any(|w| w.contains("системному диску")));
        assert!(a.warnings.iter().any(|w| w.contains("незнімний")));
    }

    #[test]
    fn usb_is_allowed_with_unmount_warning() {
        let a = check("/dev/sdb");
        assert!(a.allowed());
        assert!(!a.system);
        assert!(a.warnings.iter().any(|w| w.contains("/media/user/USB")));
        assert!(check("/dev/sdb1").allowed());
    }

    #[test]
    fn blocks_other_types_and_read_only() {
        let d = disks();
        let crypt = d[0].find("/dev/mapper/root").unwrap();
        assert!(!assess(crypt, &d[0]).allowed());
        let mut ro = d[1].clone();
        ro.read_only = true;
        assert!(!assess(&ro, &ro).allowed());
    }

    #[test]
    fn windows_guardrails() {
        let d = parse_windows(TEST_WIN).unwrap();
        let sys = &d[0];
        assert!(!assess(sys, sys).allowed());
        for p in ["disk0p1", "disk0p2", "disk0p3", "disk0p4"] {
            let part = sys.children.iter().find(|c| c.name == p).unwrap();
            assert!(!assess(part, sys).allowed(), "{p} має бути заблокований");
        }
        let data = sys.children.iter().find(|c| c.name == "disk0p5").unwrap();
        let a = assess(data, sys);
        assert!(a.allowed(), "{:?}", a.blockers);
        assert!(a.warnings.iter().any(|w| w.contains("D:\\")));
        let usb = &d[1];
        assert!(assess(usb, usb).allowed());
    }
}
