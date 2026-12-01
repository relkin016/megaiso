//! Модель блочних пристроїв і розбір виводу `lsblk -J` (Linux) та PowerShell (Windows).
//! Тут лише чисті функції — запуск утиліт у `crate::devices_sys`.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DevKind {
    #[default]
    Disk,
    Part,
    Other,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BlockDevice {
    pub path: String,
    /// Коротке ім'я, яке користувач має ввести для підтвердження (sda3, nvme0n1p2, disk1p2).
    pub name: String,
    pub kind: DevKind,
    pub raw_type: String,
    pub size: u64,
    pub model: String,
    pub vendor: String,
    pub serial: String,
    pub transport: String,
    pub removable: bool,
    pub read_only: bool,
    pub fstype: String,
    pub label: String,
    pub uuid: String,
    pub part_type: String,
    pub part_label: String,
    pub mountpoints: Vec<String>,
    /// Платформні ознаки: system-drive, boot, system, esp, recovery, msr.
    pub flags: Vec<String>,
    pub drive_letter: Option<String>,
    pub children: Vec<BlockDevice>,
}

impl BlockDevice {
    /// Сам пристрій і всі нащадки (розділи, LUKS, LVM…).
    pub fn walk(&self) -> Vec<&BlockDevice> {
        let mut v = vec![self];
        for c in &self.children {
            v.extend(c.walk());
        }
        v
    }

    pub fn find(&self, path: &str) -> Option<&BlockDevice> {
        self.walk().into_iter().find(|d| d.path == path)
    }

    pub fn display_model(&self) -> String {
        let s = format!("{} {}", self.vendor.trim(), self.model.trim());
        s.trim().to_string()
    }
}

/// Знаходить пристрій за шляхом і його фізичний диск.
pub fn locate<'a>(disks: &'a [BlockDevice], path: &str) -> Option<(&'a BlockDevice, &'a BlockDevice)> {
    disks.iter().find_map(|d| d.find(path).map(|dev| (dev, d)))
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn n(v: &Value, k: &str) -> u64 {
    match v.get(k) {
        Some(Value::Number(x)) => x.as_u64().unwrap_or(0),
        Some(Value::String(x)) => x.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn b(v: &Value, k: &str) -> bool {
    match v.get(k) {
        Some(Value::Bool(x)) => *x,
        Some(Value::Number(x)) => x.as_u64() == Some(1),
        Some(Value::String(x)) => matches!(x.trim(), "1" | "true" | "True"),
        _ => false,
    }
}

fn basename(p: &str) -> String {
    p.rsplit('/').next().unwrap_or(p).to_string()
}

fn parse_lsblk_node(v: &Value) -> BlockDevice {
    let path = {
        let p = s(v, "path");
        if p.is_empty() {
            let name = s(v, "name");
            if name.starts_with('/') {
                name
            } else {
                format!("/dev/{name}")
            }
        } else {
            p
        }
    };
    let mut mountpoints: Vec<String> = match v.get("mountpoints") {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    let single = s(v, "mountpoint");
    if !single.is_empty() && !mountpoints.contains(&single) {
        mountpoints.push(single);
    }
    let raw_type = s(v, "type");
    let kind = match raw_type.as_str() {
        "disk" => DevKind::Disk,
        "part" => DevKind::Part,
        _ => DevKind::Other,
    };
    let children = match v.get("children") {
        Some(Value::Array(a)) => a.iter().map(parse_lsblk_node).collect(),
        _ => Vec::new(),
    };
    BlockDevice {
        name: basename(&path),
        path,
        kind,
        raw_type,
        size: n(v, "size"),
        model: s(v, "model"),
        vendor: s(v, "vendor"),
        serial: s(v, "serial"),
        transport: s(v, "tran"),
        removable: b(v, "rm") || b(v, "hotplug"),
        read_only: b(v, "ro"),
        fstype: s(v, "fstype"),
        label: s(v, "label"),
        uuid: s(v, "uuid"),
        part_type: s(v, "parttype").to_lowercase(),
        part_label: s(v, "partlabel"),
        mountpoints,
        flags: Vec::new(),
        drive_letter: None,
        children,
    }
}

/// Розбирає `lsblk -J -b …`. Повертає лише фізичні диски (type=disk) з ненульовим розміром.
pub fn parse_lsblk(json: &str) -> Result<Vec<BlockDevice>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("некоректний JSON від lsblk: {e}"))?;
    let arr = v.get("blockdevices").and_then(Value::as_array).ok_or("lsblk: немає поля blockdevices")?;
    Ok(arr
        .iter()
        .map(parse_lsblk_node)
        .filter(|d| d.kind == DevKind::Disk && d.size > 0 && !d.name.starts_with("zram"))
        .collect())
}

// ---------------------------- Windows ----------------------------

pub const WINDOWS_LIST_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$disks = @(Get-Disk | Select-Object Number, FriendlyName, SerialNumber, Size, IsBoot, IsSystem, IsReadOnly, IsOffline,
  @{n='BusType';e={"$($_.BusType)"}}, @{n='PartitionStyle';e={"$($_.PartitionStyle)"}})
$parts = @(Get-Partition | Select-Object DiskNumber, PartitionNumber, Size, IsBoot, IsSystem, IsHidden, GptType, MbrType,
  @{n='Type';e={"$($_.Type)"}}, @{n='DriveLetter';e={if ($_.DriveLetter) {"$($_.DriveLetter)"} else {""}}})
$vols = @(Get-Volume | Where-Object { $_.DriveLetter } | Select-Object FileSystemLabel, FileSystem, Size,
  @{n='DriveLetter';e={"$($_.DriveLetter)"}})
ConvertTo-Json -InputObject @{ disks = $disks; partitions = $parts; volumes = $vols; systemDrive = $env:SystemDrive } -Depth 4 -Compress
"#;

pub const GUID_ESP: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
pub const GUID_MS_RECOVERY: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";
pub const GUID_MSR: &str = "e3c9e316-0b5c-4db8-817d-f92df00215ae";
pub const GUID_LINUX_SWAP: &str = "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f";
pub const GUID_BIOS_BOOT: &str = "21686148-6449-6e6f-744e-656564454649";
pub const GUID_XBOOTLDR: &str = "bc13c2ff-59e6-4262-a352-b275fd6f7172";

fn arr<'a>(v: &'a Value, k: &str) -> Vec<&'a Value> {
    match v.get(k) {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(o @ Value::Object(_)) => vec![o],
        _ => Vec::new(),
    }
}

/// Розбирає вивід `WINDOWS_LIST_SCRIPT`.
pub fn parse_windows(json: &str) -> Result<Vec<BlockDevice>, String> {
    let v: Value = serde_json::from_str(json.trim().trim_start_matches('\u{feff}'))
        .map_err(|e| format!("некоректний JSON від PowerShell: {e}"))?;
    let system_drive = s(&v, "systemDrive").trim_end_matches(':').to_uppercase();
    let volumes = arr(&v, "volumes");
    let parts = arr(&v, "partitions");
    let mut disks = Vec::new();
    for d in arr(&v, "disks") {
        let num = n(d, "Number");
        let bus = s(d, "BusType");
        let mut disk = BlockDevice {
            path: format!(r"\\.\PhysicalDrive{num}"),
            name: format!("PhysicalDrive{num}"),
            kind: DevKind::Disk,
            raw_type: "disk".into(),
            size: n(d, "Size"),
            model: s(d, "FriendlyName"),
            serial: s(d, "SerialNumber"),
            transport: bus.clone(),
            removable: matches!(bus.as_str(), "USB" | "SD" | "MMC" | "7" | "12"),
            read_only: b(d, "IsReadOnly"),
            ..Default::default()
        };
        if b(d, "IsBoot") {
            disk.flags.push("boot".into());
        }
        if b(d, "IsSystem") {
            disk.flags.push("system".into());
        }
        let mut children: Vec<BlockDevice> = parts.iter().filter(|p| n(p, "DiskNumber") == num).map(|p| {
            let pn = n(p, "PartitionNumber");
            let letter = s(p, "DriveLetter").chars().next().filter(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase().to_string());
            let vol = letter.as_ref().and_then(|l| volumes.iter().find(|v| s(v, "DriveLetter").eq_ignore_ascii_case(l)));
            let gpt = s(p, "GptType").trim_matches(['{', '}']).to_lowercase();
            let mbr = n(p, "MbrType");
            let ptype = s(p, "Type");
            let mut flags = Vec::new();
            if b(p, "IsBoot") { flags.push("boot".to_string()); }
            if b(p, "IsSystem") || gpt == GUID_ESP || mbr == 0xEF || ptype == "System" { flags.push("esp".to_string()); }
            if gpt == GUID_MS_RECOVERY || mbr == 0x27 || ptype == "Recovery" { flags.push("recovery".to_string()); }
            if gpt == GUID_MSR || ptype == "Reserved" { flags.push("msr".to_string()); }
            if letter.as_deref() == Some(system_drive.as_str()) { flags.push("system-drive".to_string()); }
            BlockDevice {
                path: match &letter {
                    Some(l) => format!(r"\\.\{l}:"),
                    None => format!(r"\\?\GLOBALROOT\Device\Harddisk{num}\Partition{pn}"),
                },
                name: format!("disk{num}p{pn}"),
                kind: DevKind::Part,
                raw_type: "part".into(),
                size: n(p, "Size"),
                fstype: vol.map(|v| s(v, "FileSystem")).unwrap_or_default(),
                label: vol.map(|v| s(v, "FileSystemLabel")).unwrap_or_default(),
                part_type: if gpt.is_empty() { if mbr > 0 { format!("0x{mbr:x}") } else { String::new() } } else { gpt },
                mountpoints: letter.iter().map(|l| format!("{l}:\\")).collect(),
                drive_letter: letter,
                removable: disk.removable,
                read_only: disk.read_only,
                flags,
                ..Default::default()
            }
        }).collect();
        children.sort_by_key(|c| c.name.clone());
        disk.children = children;
        if disk.size > 0 {
            disks.push(disk);
        }
    }
    disks.sort_by_key(|d| d.name.clone());
    Ok(disks)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const LSBLK: &str = r#"{"blockdevices":[
      {"name":"/dev/sda","size":512110190592,"type":"disk","model":"Samsung SSD 860","vendor":"ATA     ","serial":"S3Z","tran":"sata","rm":false,"hotplug":false,"ro":false,"fstype":null,"label":null,"uuid":null,"parttype":null,"partlabel":null,"mountpoints":[null],
       "children":[
         {"name":"/dev/sda1","size":536870912,"type":"part","rm":false,"hotplug":false,"ro":false,"fstype":"vfat","label":null,"uuid":"AB12-CD34","parttype":"C12A7328-F81F-11D2-BA4B-00A0C93EC93B","partlabel":"EFI","mountpoints":["/boot/efi"]},
         {"name":"/dev/sda2","size":400000000000,"type":"part","rm":false,"hotplug":false,"ro":false,"fstype":"crypto_LUKS","label":null,"uuid":"u2","parttype":"0fc63daf-8483-4772-8e79-3d69d8477de4","partlabel":null,"mountpoints":[null],
          "children":[{"name":"/dev/mapper/root","size":399000000000,"type":"crypt","fstype":"ext4","mountpoints":["/"]}]},
         {"name":"/dev/sda3","size":50000000000,"type":"part","rm":false,"hotplug":false,"ro":false,"fstype":"ext4","label":"spare","uuid":"u3","parttype":"0fc63daf-8483-4772-8e79-3d69d8477de4","partlabel":null,"mountpoints":[null]},
         {"name":"/dev/sda4","size":8000000000,"type":"part","fstype":"swap","mountpoints":["[SWAP]"]}
       ]},
      {"name":"/dev/sdb","size":"32010928128","type":"disk","model":"Flash Drive","vendor":"SanDisk","tran":"usb","rm":"1","hotplug":"1","ro":"0","mountpoint":null,
       "children":[{"name":"/dev/sdb1","size":"32009879552","type":"part","fstype":"exfat","label":"USB","mountpoint":"/media/user/USB"}]},
      {"name":"/dev/loop0","size":1000,"type":"loop"},
      {"name":"/dev/sdc","size":0,"type":"disk","rm":true}
    ]}"#;

    #[test]
    fn parses_lsblk_new_and_old_formats() {
        let d = parse_lsblk(LSBLK).unwrap();
        assert_eq!(d.len(), 2, "loop і порожній кардрідер відфільтровано");
        let sda = &d[0];
        assert_eq!(sda.name, "sda");
        assert_eq!(sda.vendor, "ATA");
        assert!(!sda.removable);
        assert_eq!(sda.children.len(), 4);
        assert_eq!(sda.children[0].part_type, GUID_ESP);
        assert_eq!(sda.children[1].children[0].mountpoints, vec!["/"]);
        let sdb = &d[1];
        assert!(sdb.removable);
        assert_eq!(sdb.size, 32010928128);
        assert_eq!(sdb.children[0].mountpoints, vec!["/media/user/USB"]);
        assert_eq!(locate(&d, "/dev/mapper/root").unwrap().1.name, "sda");
    }

    pub const WIN: &str = r#"{"systemDrive":"C:","disks":[
        {"Number":0,"FriendlyName":"NVMe SSD","SerialNumber":"X","Size":512000000000,"IsBoot":true,"IsSystem":true,"IsReadOnly":false,"BusType":"NVMe"},
        {"Number":1,"FriendlyName":"USB Stick","Size":16000000000,"IsBoot":false,"IsSystem":false,"IsReadOnly":false,"BusType":"USB"}],
      "partitions":[
        {"DiskNumber":0,"PartitionNumber":1,"Size":100000000,"IsBoot":false,"IsSystem":true,"GptType":"{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}","Type":"System","DriveLetter":""},
        {"DiskNumber":0,"PartitionNumber":2,"Size":16000000,"GptType":"{e3c9e316-0b5c-4db8-817d-f92df00215ae}","Type":"Reserved","DriveLetter":""},
        {"DiskNumber":0,"PartitionNumber":3,"Size":400000000000,"IsBoot":true,"GptType":"{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}","Type":"Basic","DriveLetter":"C"},
        {"DiskNumber":0,"PartitionNumber":4,"Size":600000000,"GptType":"{de94bba4-06d1-4d40-a16a-bfd50179d6ac}","Type":"Recovery","DriveLetter":""},
        {"DiskNumber":0,"PartitionNumber":5,"Size":90000000000,"GptType":"{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}","Type":"Basic","DriveLetter":"D"},
        {"DiskNumber":1,"PartitionNumber":1,"Size":16000000000,"MbrType":12,"Type":"FAT32 XINT13","DriveLetter":"E"}],
      "volumes":[{"DriveLetter":"C","FileSystem":"NTFS","FileSystemLabel":"Windows","Size":1},{"DriveLetter":"E","FileSystem":"FAT32","FileSystemLabel":"STICK","Size":1}]}"#;

    #[test]
    fn parses_windows_json() {
        let d = parse_windows(WIN).unwrap();
        assert_eq!(d.len(), 2);
        let sys = &d[0];
        assert_eq!(sys.path, r"\\.\PhysicalDrive0");
        assert!(sys.flags.contains(&"system".to_string()));
        let c = sys.children.iter().find(|p| p.drive_letter.as_deref() == Some("C")).unwrap();
        assert!(c.flags.contains(&"system-drive".to_string()));
        assert_eq!(c.path, r"\\.\C:");
        assert_eq!(c.fstype, "NTFS");
        assert!(sys.children.iter().find(|p| p.name == "disk0p1").unwrap().flags.contains(&"esp".to_string()));
        assert!(sys.children.iter().find(|p| p.name == "disk0p4").unwrap().flags.contains(&"recovery".to_string()));
        assert!(sys.children.iter().find(|p| p.name == "disk0p2").unwrap().flags.contains(&"msr".to_string()));
        assert!(sys.children.iter().find(|p| p.name == "disk0p4").unwrap().path.contains("GLOBALROOT"));
        let usb = &d[1];
        assert!(usb.removable);
        assert_eq!(usb.children[0].label, "STICK");
        assert_eq!(usb.children[0].part_type, "0xc");
    }
}

#[cfg(test)]
pub use tests::{LSBLK as TEST_LSBLK, WIN as TEST_WIN};
