//! Dry-run: перевірки та покроковий план перед збіркою ISO або записом на пристрій.
//! Усі функції чисті — факти про систему передаються як аргументи.

use super::bootspec::BootSpec;
use super::devices::{BlockDevice, DevKind};
use super::grub::{self, BootDetect, Family, GrubTarget};
use super::guard;
use super::session::ChangeSummary;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Info,
    Warn,
    Block,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub level: Level,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

fn chk(level: Level, message: impl Into<String>) -> Check {
    Check { level, message: message.into(), hint: None }
}
fn chk_h(level: Level, message: impl Into<String>, hint: impl Into<String>) -> Check {
    Check { level, message: message.into(), hint: Some(hint.into()) }
}

pub fn can_proceed(checks: &[Check]) -> bool {
    !checks.iter().any(|c| c.level == Level::Block)
}

pub fn human(bytes: u64) -> String {
    const U: [&str; 6] = ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} Б")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub const FAT32_MAX_FILE: u64 = 4 * 1024 * 1024 * 1024 - 1;

// ============================ Збірка ISO ============================

/// Файлова система нового образу.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum IsoFormat {
    /// UDF для образів Windows (або якщо вихідний образ має UDF), інакше ISO 9660.
    #[default]
    Auto,
    /// ISO 9660 + Joliet + Rock Ridge через xorriso (Linux live-образи, гібридний MBR/GPT).
    Iso,
    /// ISO 9660 + Joliet + UDF через genisoimage / oscdimg (інсталятори Windows, файли > 4 ГБ).
    Udf,
}

impl IsoFormat {
    pub fn id(self) -> &'static str {
        match self {
            IsoFormat::Auto => "auto",
            IsoFormat::Iso => "iso",
            IsoFormat::Udf => "udf",
        }
    }
}

/// Автовибір формату:
/// * вихідний образ має UDF → UDF (інакше втратимо Unicode-імена й файли > 4 ГБ у Windows);
/// * чистий ISO 9660 → xorriso: він побайтно відтворює завантаження (El Torito, MBR/GPT, EFI-розділи),
///   крім випадку інсталятора Windows з файлом > 4 ГБ;
/// * новий образ із вмістом Windows → UDF.
pub fn resolve_format(requested: IsoFormat, base_has_udf: bool, has_base: bool, windows_like: bool, largest_file: u64) -> IsoFormat {
    let udf = base_has_udf || (windows_like && (!has_base || largest_file > FAT32_MAX_FILE));
    match requested {
        IsoFormat::Auto if udf => IsoFormat::Udf,
        IsoFormat::Auto => IsoFormat::Iso,
        f => f,
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BuildOptions {
    pub output: String,
    pub volume_id: String,
    pub keep_boot: bool,
    #[serde(default)]
    pub format: IsoFormat,
    /// Записати поруч «<образ>.sha256» з хешем зібраного файлу.
    #[serde(default = "yes")]
    pub write_sidecar: bool,
    /// Windows: efisys_noprompt.bin (UEFI без «Press any key to boot from CD»).
    #[serde(default)]
    pub efi_no_prompt: bool,
}

impl BuildOptions {
    pub fn new(output: impl Into<String>, volume_id: impl Into<String>) -> Self {
        BuildOptions { output: output.into(), volume_id: volume_id.into(), keep_boot: true, format: IsoFormat::Auto, write_sidecar: true, efi_no_prompt: false }
    }
}

#[derive(Debug, Clone)]
pub struct BuildFacts {
    pub has_base: bool,
    pub base_path: Option<String>,
    /// Вихідний образ — справжній ISO 9660 (можна дати xorriso як -indev).
    pub base_is_iso: bool,
    pub base_has_boot: bool,
    pub base_has_udf: bool,
    pub base_content_size: u64,
    pub summary: ChangeSummary,
    pub largest_file: u64,
    pub missing_sources: Vec<String>,
    /// Остаточний формат (після автовибору).
    pub format: IsoFormat,
    /// Утиліта збірки: Ok(назва) або (помилка, підказка встановлення).
    pub tool: Result<String, (String, String)>,
    /// Завантажувальні файли для збірки з каталогу (UDF).
    pub boot: BootSpec,
    /// Кількість імен із символами поза BMP (емодзі) — genisoimage не може записати їх у Joliet/UDF.
    pub non_bmp_names: usize,
    pub output_exists: bool,
    pub output_dir_exists: bool,
    pub output_dir_writable: bool,
    pub free_space: Option<u64>,
    pub op_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildPlan {
    pub output: String,
    pub volume_id: String,
    pub mode: String,
    /// "iso" або "udf".
    pub format: String,
    pub tool: String,
    pub boot: BootSpec,
    pub summary: ChangeSummary,
    pub estimated_size: u64,
    pub free_space: Option<u64>,
    pub checks: Vec<Check>,
    pub ops_preview: Vec<String>,
    pub can_proceed: bool,
}

pub fn estimate_iso_size(live_bytes: u64, live_files: usize) -> u64 {
    // Вирівнювання файлів по 2 КБ + записи каталогів + системна область/дескриптори.
    live_bytes + live_files as u64 * 2048 + 2 * 1024 * 1024
}

pub fn plan_build(opts: &BuildOptions, f: &BuildFacts, ops_preview: Vec<String>) -> BuildPlan {
    let mut c = Vec::new();
    let mode = if !f.has_base {
        "new"
    } else if f.base_is_iso {
        "edit"
    } else {
        "repack"
    };

    let udf = f.format == IsoFormat::Udf;
    match &f.tool {
        Ok(name) => c.push(chk(Level::Ok, format!("{name} знайдено ({})", if udf { "ISO 9660 + Joliet + UDF" } else { "ISO 9660 + Joliet + Rock Ridge" }))),
        Err((m, h)) => c.push(chk_h(Level::Block, m.clone(), h.clone())),
    }
    if opts.output.trim().is_empty() {
        c.push(chk(Level::Block, "Не вказано файл для збереження"));
    } else if !opts.output.to_lowercase().ends_with(".iso") {
        c.push(chk(Level::Warn, "Ім'я файлу не закінчується на .iso"));
    }
    if f.base_path.as_deref() == Some(opts.output.as_str()) {
        c.push(chk_h(Level::Block, "Не можна перезаписати вихідний образ, з якого читаються дані", "Оберіть інше ім'я файлу"));
    }
    if !f.output_dir_exists {
        c.push(chk(Level::Block, "Каталог призначення не існує"));
    } else if !f.output_dir_writable {
        c.push(chk_h(Level::Block, "Немає прав на запис у каталог призначення", "Оберіть інший каталог"));
    } else {
        c.push(chk(Level::Ok, "Є права на запис у каталог призначення"));
    }
    if f.output_exists {
        c.push(chk(Level::Warn, "Файл уже існує і буде перезаписаний"));
    }
    let vid = opts.volume_id.trim();
    if vid.is_empty() {
        c.push(chk(Level::Warn, "Порожня мітка тому"));
    } else if vid.chars().count() > 32 {
        c.push(chk(Level::Block, "Мітка тому довша за 32 символи"));
    } else if udf && !vid.is_ascii() {
        c.push(chk(Level::Info, "Мітка з не-ASCII символами: у ISO 9660 її буде транслітеровано, у Joliet/UDF збережено"));
    }
    if f.summary.live_files == 0 && f.summary.added_dirs == 0 && !f.has_base {
        c.push(chk_h(Level::Block, "Образ порожній", "Додайте файли перетягуванням з лівої панелі"));
    }
    if f.has_base && f.summary.is_empty() {
        c.push(chk(Level::Info, "Змін немає — буде створено перебудовану копію образу"));
    }
    if !f.missing_sources.is_empty() {
        let list: Vec<&str> = f.missing_sources.iter().take(5).map(String::as_str).collect();
        c.push(chk_h(
            Level::Block,
            format!("Відсутні локальні файли ({}): {}", f.missing_sources.len(), list.join(", ")),
            "Видаліть ці елементи з образу або поверніть файли",
        ));
    }
    if f.largest_file > FAT32_MAX_FILE {
        c.push(chk(
            Level::Info,
            if udf {
                format!("Є файл більший за 4 ГБ ({}) — повний розмір буде в UDF", human(f.largest_file))
            } else {
                format!("Є файл більший за 4 ГБ ({}) — буде використано ISO 9660 level 3", human(f.largest_file))
            },
        ));
    }
    if udf {
        if !opts.keep_boot {
            if f.boot.is_bootable() {
                c.push(chk(Level::Warn, "Завантажувальні записи вимкнено — новий образ не завантажуватиметься"));
            }
        } else if f.boot.is_bootable() {
            c.push(chk(Level::Ok, format!("Завантаження El Torito — {}", f.boot.describe())));
            if f.boot.bios.is_none() {
                c.push(chk(Level::Info, "BIOS-завантажувача не знайдено — образ завантажуватиметься лише в UEFI"));
            } else if f.boot.efi.is_none() {
                c.push(chk(Level::Info, "UEFI-образу не знайдено — образ завантажуватиметься лише в BIOS"));
            }
        } else if f.base_has_boot {
            c.push(chk_h(
                Level::Warn,
                "Не знайдено файлів завантажувача (etfsboot.com / efisys.bin / isolinux.bin) — образ не буде завантажувальним",
                "Для Linux-образів оберіть формат ISO 9660 (xorriso відтворить записи вихідного образу)",
            ));
        }
        if f.has_base {
            c.push(chk(Level::Info, "Вміст вихідного образу буде тимчасово розпаковано поруч з файлом результату"));
        }
        if f.non_bmp_names > 0 && f.tool.as_deref().is_ok_and(|t| t != "oscdimg") {
            c.push(chk_h(
                Level::Warn,
                format!("Імен із символами поза BMP (емодзі тощо): {} — у Joliet/UDF ці символи буде замінено на «_»", f.non_bmp_names),
                "Кирилиця, CJK та інші символи BMP зберігаються повністю. Для імен з емодзі оберіть формат ISO 9660 (xorriso, Joliet UTF-16)",
            ));
        }
    } else {
        if f.has_base && f.base_has_boot {
            if mode == "edit" && opts.keep_boot {
                c.push(chk(Level::Ok, "Завантажувальні записи (El Torito, MBR/GPT) буде відтворено з вихідного образу"));
            } else if mode == "edit" {
                c.push(chk(Level::Warn, "Завантажувальні записи буде відкинуто — новий образ не завантажуватиметься"));
            } else {
                c.push(chk_h(
                    Level::Warn,
                    "Вихідний образ не є ISO 9660 — завантажувальні записи не буде перенесено",
                    "Оберіть формат UDF: завантажувач буде знайдено за вмістом образу",
                ));
            }
        }
        if f.base_has_udf {
            c.push(chk_h(
                Level::Warn,
                "UDF-частина вихідного образу не зберігається (буде ISO 9660 + Rock Ridge + Joliet)",
                "Для інсталяторів Windows оберіть формат UDF",
            ));
        }
    }

    let estimated = estimate_iso_size(f.summary.live_bytes, f.summary.live_files);
    // Для перепакування потрібне ще тимчасове розпакування.
    let need = if mode == "repack" || (udf && f.has_base) { estimated + f.base_content_size } else { estimated };
    match f.free_space {
        Some(free) if free < need => c.push(chk_h(
            Level::Block,
            format!("Недостатньо місця: потрібно ≈{}, вільно {}", human(need), human(free)),
            "Звільніть місце або оберіть інший диск",
        )),
        Some(free) => c.push(chk(Level::Ok, format!("Вільного місця достатньо: {} (потрібно ≈{})", human(free), human(need)))),
        None => c.push(chk(Level::Warn, "Не вдалося визначити вільне місце")),
    }
    c.push(chk(Level::Info, format!("Операцій редагування: {}", f.op_count)));
    c.push(chk(Level::Info, "Після збірки буде пораховано SHA-256 образу"));

    BuildPlan {
        output: opts.output.clone(),
        volume_id: vid.to_string(),
        mode: mode.into(),
        format: f.format.id().into(),
        tool: f.tool.clone().unwrap_or_default(),
        boot: f.boot.clone(),
        summary: f.summary.clone(),
        estimated_size: estimated,
        free_space: f.free_space,
        can_proceed: can_proceed(&c),
        checks: c,
        ops_preview,
    }
}

// ============================ Запис на пристрій ============================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteMode {
    /// Побайтовий запис образу на весь диск.
    RawDisk,
    /// Побайтовий запис образу в розділ.
    RawPartition,
    /// Форматування розділу, розпакування ISO і генерація меню GRUB2.
    ExtractBoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsKind {
    Fat32,
    Exfat,
    Ntfs,
}

impl FsKind {
    pub fn id(self) -> &'static str {
        match self {
            FsKind::Fat32 => "fat32",
            FsKind::Exfat => "exfat",
            FsKind::Ntfs => "ntfs",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            FsKind::Fat32 => "FAT32",
            FsKind::Exfat => "exFAT",
            FsKind::Ntfs => "NTFS",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WriteRequest {
    pub image_path: String,
    pub target_path: String,
    pub mode: WriteMode,
    #[serde(default)]
    pub filesystem: Option<FsKind>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub copy_iso_for_loopback: bool,
    #[serde(default = "yes")]
    pub verify: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default)]
pub struct ImageFacts {
    pub file_name: String,
    pub size: u64,
    pub is_iso: bool,
    pub readable_content: bool,
    pub content_size: u64,
    pub largest_file: u64,
    pub file_count: usize,
    pub volume_id: String,
    pub iso_uuid: Option<String>,
    pub boot: Option<BootDetect>,
}

#[derive(Debug, Clone)]
pub struct EnvFacts {
    pub windows: bool,
    pub privileged: bool,
    pub can_elevate: bool,
    /// Відсутні утиліти, потрібні для обраного режиму: (повідомлення, підказка).
    pub missing_tools: Vec<(String, String)>,
    pub app_version: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TargetSummary {
    pub path: String,
    pub confirm_name: String,
    pub kind: DevKind,
    pub label: String,
    pub fstype: String,
    pub size: u64,
    pub model: String,
    pub mountpoints: Vec<String>,
    pub disk_name: String,
    pub disk_model: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WritePlan {
    pub mode: WriteMode,
    pub target: TargetSummary,
    pub image_size: u64,
    pub new_label: Option<String>,
    pub checks: Vec<Check>,
    pub steps: Vec<String>,
    pub grub_preview: Option<String>,
    pub can_proceed: bool,
}

pub fn plan_write(req: &WriteRequest, dev: &BlockDevice, disk: &BlockDevice, img: &ImageFacts, env: &EnvFacts) -> WritePlan {
    let mut c = Vec::new();
    let mut steps = Vec::new();
    let a = guard::assess(dev, disk);
    for b in &a.blockers {
        c.push(chk(Level::Block, b.clone()));
    }
    for w in &a.warnings {
        c.push(chk(Level::Warn, w.clone()));
    }
    if a.blockers.is_empty() {
        c.push(chk(Level::Ok, "Ціль не є системним диском/розділом"));
    }

    match (req.mode, dev.kind) {
        (WriteMode::RawDisk, DevKind::Disk) => {}
        (WriteMode::RawDisk, _) => c.push(chk(Level::Block, "Режим «весь диск» потребує вибору фізичного диска, а не розділу")),
        (_, DevKind::Part) => {}
        (_, _) => c.push(chk(Level::Block, "Цей режим потребує вибору розділу, а не всього диска")),
    }

    if img.size == 0 {
        c.push(chk(Level::Block, "Файл образу порожній або недоступний"));
    }

    let unmount: Vec<String> = dev.walk().iter().flat_map(|d| d.mountpoints.iter().cloned()).collect();
    let mut new_label = None;
    let mut grub_preview = None;

    match req.mode {
        WriteMode::RawDisk | WriteMode::RawPartition => {
            if img.size > dev.size {
                c.push(chk(
                    Level::Block,
                    format!("Образ ({}) більший за ціль ({})", human(img.size), human(dev.size)),
                ));
            } else if img.size > 0 {
                c.push(chk(Level::Ok, format!("Образ ({}) вміщується у {}", human(img.size), human(dev.size))));
            }
            if req.mode == WriteMode::RawPartition {
                c.push(chk(
                    Level::Warn,
                    format!(
                        "Файлову систему розділу {} буде перезаписано образом; невикористаний об'єм ({}) стане недоступним до переформатування",
                        dev.name,
                        human(dev.size.saturating_sub(img.size))
                    ),
                ));
                if img.is_iso {
                    if let Some(b) = &img.boot {
                        let t = GrubTarget {
                            fs_uuid: img.iso_uuid.clone(),
                            fs_label: img.volume_id.clone(),
                            fs: "iso9660".into(),
                            part_name: dev.name.clone(),
                            loopback_iso: None,
                            iso_volume_id: img.volume_id.clone(),
                        };
                        grub_preview = Some(grub::generate(b, &t, &env.app_version));
                    }
                }
            } else {
                c.push(chk(Level::Warn, format!("Усі дані та таблицю розділів на {} буде знищено", dev.name)));
            }
            if !unmount.is_empty() {
                steps.push(format!("Відмонтувати: {}", unmount.join(", ")));
            }
            steps.push(format!("Записати {} ({}) на {} побайтово", img.file_name, human(img.size), dev.path));
            steps.push("Скинути кеші на пристрій (fsync)".into());
            if req.verify {
                steps.push("Перевірити записане: порівняти дані на пристрої з образом".into());
            }
            if req.mode == WriteMode::RawDisk && !env.windows {
                steps.push("Перечитати таблицю розділів".into());
            }
        }
        WriteMode::ExtractBoot => {
            let fs = req.filesystem.unwrap_or(FsKind::Fat32);
            if !img.readable_content {
                c.push(chk_h(
                    Level::Block,
                    "Вміст образу неможливо прочитати для розпакування",
                    "Для не-ISO образів встановіть 7-Zip",
                ));
            }
            if fs == FsKind::Fat32 && img.largest_file > FAT32_MAX_FILE {
                c.push(chk_h(
                    Level::Block,
                    format!("FAT32 не підтримує файли > 4 ГБ, а в образі є файл {}", human(img.largest_file)),
                    "Оберіть exFAT або NTFS (GRUB вміє читати обидві)",
                ));
            }
            if fs == FsKind::Fat32 && req.copy_iso_for_loopback && img.size > FAT32_MAX_FILE {
                c.push(chk_h(Level::Block, "ISO-файл для loopback більший за 4 ГБ і не поміститься на FAT32", "Оберіть exFAT або NTFS"));
            }
            if env.windows && fs == FsKind::Fat32 && dev.size > 32 * 1024 * 1024 * 1024 {
                c.push(chk_h(
                    Level::Block,
                    "Windows не форматує у FAT32 томи понад 32 ГБ",
                    "Оберіть exFAT або NTFS",
                ));
            }
            if env.windows && dev.drive_letter.is_none() {
                c.push(chk_h(Level::Block, "Розділ не має літери диска", "Призначте літеру в «Керуванні дисками»"));
            }
            let need = img.content_size
                + img.file_count as u64 * 4096
                + if req.copy_iso_for_loopback { img.size } else { 0 }
                + 16 * 1024 * 1024;
            if need > dev.size {
                c.push(chk(Level::Block, format!("Недостатньо місця на розділі: потрібно ≈{}, розмір {}", human(need), human(dev.size))));
            } else {
                c.push(chk(Level::Ok, format!("Місця достатньо: потрібно ≈{} з {}", human(need), human(dev.size))));
            }
            let label = grub::fs_label(req.label.as_deref().filter(|l| !l.trim().is_empty()).unwrap_or(&img.volume_id), fs.id());
            c.push(chk(
                Level::Warn,
                format!(
                    "Розділ {} буде відформатовано у {} — поточні дані{} буде знищено",
                    dev.name,
                    fs.title(),
                    if dev.label.is_empty() { String::new() } else { format!(" (мітка «{}»)", dev.label) }
                ),
            ));
            c.push(chk(Level::Info, "Таблиця розділів і тип розділу не змінюються"));
            match &img.boot {
                Some(b) if b.family == Family::Unknown => c.push(chk(
                    Level::Warn,
                    "Не вдалося визначити ядро/завантажувач — буде згенеровано шаблон меню для ручного заповнення",
                )),
                Some(b) if b.family == Family::Windows => c.push(chk(Level::Info, "Інсталятор Windows: меню GRUB лише для UEFI (chainloader)")),
                Some(b) if b.family == Family::GenericEfi => c.push(chk(Level::Info, "Дистрибутив не розпізнано — меню GRUB через UEFI chainloader")),
                Some(_) => c.push(chk(Level::Ok, "Завантажувач розпізнано — меню GRUB буде згенеровано")),
                None => {}
            }
            if req.copy_iso_for_loopback {
                if let Some(b) = &img.boot {
                    if b.kernel.is_none() {
                        c.push(chk(Level::Warn, "Loopback-запис неможливий для цього образу (немає ядра Linux)"));
                    }
                }
            }
            if let Some(b) = &img.boot {
                let t = GrubTarget {
                    fs_uuid: Some("<UUID після форматування>".into()),
                    fs_label: label.clone(),
                    fs: fs.id().into(),
                    part_name: dev.name.clone(),
                    loopback_iso: req.copy_iso_for_loopback.then(|| format!("/isos/{}", img.file_name)),
                    iso_volume_id: img.volume_id.clone(),
                };
                grub_preview = Some(grub::generate(b, &t, &env.app_version));
            }
            if !unmount.is_empty() {
                steps.push(format!("Відмонтувати: {}", unmount.join(", ")));
            }
            steps.push(format!("Відформатувати {} у {} з міткою «{label}»", dev.path, fs.title()));
            steps.push("Тимчасово змонтувати розділ".into());
            steps.push(format!("Розпакувати {} файлів ({})", img.file_count, human(img.content_size)));
            if req.copy_iso_for_loopback {
                steps.push(format!("Скопіювати ISO у /isos/{} для loopback", img.file_name));
            }
            steps.push("Визначити UUID файлової системи та записати megaiso/grub.cfg на розділ".into());
            steps.push("Відмонтувати розділ".into());
            new_label = Some(label);
        }
    }

    for (m, h) in &env.missing_tools {
        c.push(chk_h(Level::Block, m.clone(), h.clone()));
    }
    if !env.privileged {
        if env.can_elevate {
            c.push(chk(Level::Info, "Потрібні права адміністратора — система запитає пароль (pkexec)"));
        } else if env.windows {
            c.push(chk_h(Level::Block, "Потрібні права адміністратора", "Перезапустіть MegaISO через «Запуск від імені адміністратора»"));
        } else {
            c.push(chk_h(
                Level::Block,
                "Потрібні права root, а pkexec не знайдено",
                "Встановіть polkit (pkexec) або запустіть MegaISO через sudo",
            ));
        }
    }

    let target = TargetSummary {
        path: dev.path.clone(),
        confirm_name: dev.name.clone(),
        kind: dev.kind,
        label: dev.label.clone(),
        fstype: dev.fstype.clone(),
        size: dev.size,
        model: dev.display_model(),
        mountpoints: unmount,
        disk_name: disk.name.clone(),
        disk_model: disk.display_model(),
    };
    WritePlan {
        mode: req.mode,
        target,
        image_size: img.size,
        new_label,
        can_proceed: can_proceed(&c),
        checks: c,
        steps,
        grub_preview,
    }
}

#[cfg(test)]
mod tests {
    use super::super::devices::*;
    use super::*;

    fn env() -> EnvFacts {
        EnvFacts { windows: false, privileged: false, can_elevate: true, missing_tools: vec![], app_version: "0.1.0".into() }
    }

    fn img(size: u64, largest: u64) -> ImageFacts {
        ImageFacts {
            file_name: "ubuntu.iso".into(),
            size,
            is_iso: true,
            readable_content: true,
            content_size: size - 1024,
            largest_file: largest,
            file_count: 10,
            volume_id: "Ubuntu 24.04".into(),
            iso_uuid: Some("2024-04-23-11-29-00-00".into()),
            boot: Some(grub::detect(
                &["/casper/vmlinuz".to_string(), "/casper/initrd".to_string()],
                "Ubuntu 24.04",
            )),
        }
    }

    fn req(mode: WriteMode, target: &str) -> WriteRequest {
        WriteRequest {
            image_path: "/tmp/ubuntu.iso".into(),
            target_path: target.into(),
            mode,
            filesystem: Some(FsKind::Fat32),
            label: None,
            copy_iso_for_loopback: false,
            verify: true,
        }
    }

    fn plan(mode: WriteMode, target: &str, im: ImageFacts) -> WritePlan {
        let disks = parse_lsblk(TEST_LSBLK).unwrap();
        let (dev, disk) = locate(&disks, target).unwrap();
        plan_write(&req(mode, target), dev, disk, &im, &env())
    }

    #[test]
    fn raw_disk_to_usb_ok() {
        let p = plan(WriteMode::RawDisk, "/dev/sdb", img(6_000_000_000, 3_000_000_000));
        assert!(p.can_proceed, "{:?}", p.checks);
        assert_eq!(p.target.confirm_name, "sdb");
        assert!(p.steps[0].contains("/media/user/USB"));
        assert!(p.steps.iter().any(|s| s.contains("Перевірити")));
    }

    #[test]
    fn raw_disk_blocks_system_and_too_small() {
        assert!(!plan(WriteMode::RawDisk, "/dev/sda", img(1_000_000, 10)).can_proceed);
        let p = plan(WriteMode::RawDisk, "/dev/sdb", img(64_000_000_000, 10));
        assert!(!p.can_proceed);
        assert!(p.checks.iter().any(|c| c.level == Level::Block && c.message.contains("більший")));
    }

    #[test]
    fn mode_and_kind_must_match() {
        assert!(!plan(WriteMode::RawDisk, "/dev/sdb1", img(1_000_000, 10)).can_proceed);
        assert!(!plan(WriteMode::ExtractBoot, "/dev/sdb", img(1_000_000, 10)).can_proceed);
    }

    #[test]
    fn raw_partition_generates_iso_grub_entry() {
        let p = plan(WriteMode::RawPartition, "/dev/sda3", img(6_000_000_000, 10));
        assert!(p.can_proceed, "{:?}", p.checks);
        let g = p.grub_preview.unwrap();
        assert!(g.contains("insmod iso9660"));
        assert!(g.contains("--fs-uuid --set=root 2024-04-23-11-29-00-00"));
        assert!(p.checks.iter().any(|c| c.message.contains("стане недоступним")));
    }

    #[test]
    fn extract_boot_fat32_limit_and_system_partition() {
        let p = plan(WriteMode::ExtractBoot, "/dev/sda3", img(6_000_000_000, 5_000_000_000));
        assert!(!p.can_proceed);
        assert!(p.checks.iter().any(|c| c.message.contains("FAT32 не підтримує")));
        let ok = plan(WriteMode::ExtractBoot, "/dev/sda3", img(6_000_000_000, 3_000_000_000));
        assert!(ok.can_proceed, "{:?}", ok.checks);
        assert_eq!(ok.new_label.as_deref(), Some("UBUNTU 2404"));
        assert!(ok.grub_preview.unwrap().contains("linux /casper/vmlinuz boot=casper"));
        // ESP і swap заблоковані навіть у режимі розпакування.
        assert!(!plan(WriteMode::ExtractBoot, "/dev/sda1", img(1_000_000, 10)).can_proceed);
        assert!(!plan(WriteMode::ExtractBoot, "/dev/sda4", img(1_000_000, 10)).can_proceed);
    }

    #[test]
    fn privilege_and_tools_block() {
        let disks = parse_lsblk(TEST_LSBLK).unwrap();
        let (dev, disk) = locate(&disks, "/dev/sdb").unwrap();
        let mut e = env();
        e.can_elevate = false;
        e.missing_tools.push(("Не знайдено mkfs.vfat".into(), "apt install dosfstools".into()));
        let p = plan_write(&req(WriteMode::RawDisk, "/dev/sdb"), dev, disk, &img(1_000_000, 10), &e);
        assert_eq!(p.checks.iter().filter(|c| c.level == Level::Block).count(), 2);
    }

    fn build_facts() -> BuildFacts {
        BuildFacts {
            has_base: true,
            base_path: Some("/x/in.iso".into()),
            base_is_iso: true,
            base_has_boot: true,
            base_has_udf: false,
            base_content_size: 1000,
            summary: ChangeSummary { live_files: 3, live_bytes: 1000, ..Default::default() },
            largest_file: 500,
            missing_sources: vec![],
            format: IsoFormat::Iso,
            tool: Ok("xorriso".into()),
            boot: BootSpec::default(),
            non_bmp_names: 0,
            output_exists: false,
            output_dir_exists: true,
            output_dir_writable: true,
            free_space: Some(1 << 40),
            op_count: 0,
        }
    }

    #[test]
    fn build_plan_checks() {
        let o = BuildOptions::new("/x/out.iso", "VOL");
        let p = plan_build(&o, &build_facts(), vec![]);
        assert!(p.can_proceed, "{:?}", p.checks);
        assert_eq!(p.mode, "edit");

        let same = BuildOptions { output: "/x/in.iso".into(), ..o.clone() };
        assert!(!plan_build(&same, &build_facts(), vec![]).can_proceed);

        let mut f = build_facts();
        f.free_space = Some(10);
        assert!(!plan_build(&o, &f, vec![]).can_proceed);

        let mut f = build_facts();
        f.tool = Err(("Не знайдено xorriso".into(), "sudo apt install xorriso".into()));
        let p = plan_build(&o, &f, vec![]);
        assert!(!p.can_proceed);
        assert_eq!(p.checks[0].hint.as_deref(), Some("sudo apt install xorriso"));

        let mut f = build_facts();
        f.missing_sources = vec!["/gone/file".into()];
        assert!(!plan_build(&o, &f, vec![]).can_proceed);

        let long = BuildOptions { volume_id: "X".repeat(33), ..o };
        assert!(!plan_build(&long, &build_facts(), vec![]).can_proceed);
    }

    #[test]
    fn udf_plan_and_format_choice() {
        use crate::domain::bootspec;
        assert_eq!(resolve_format(IsoFormat::Auto, true, true, false, 0), IsoFormat::Udf);
        assert_eq!(resolve_format(IsoFormat::Auto, false, false, true, 0), IsoFormat::Udf, "новий образ Windows");
        assert_eq!(resolve_format(IsoFormat::Auto, false, true, true, 100), IsoFormat::Iso, "WinPE на ISO 9660 — xorriso");
        assert_eq!(resolve_format(IsoFormat::Auto, false, true, true, 5 << 30), IsoFormat::Udf, "файл > 4 ГБ");
        assert_eq!(resolve_format(IsoFormat::Auto, false, false, false, 0), IsoFormat::Iso);
        assert_eq!(resolve_format(IsoFormat::Iso, true, true, true, 0), IsoFormat::Iso);

        let o = BuildOptions::new("/x/out.iso", "WIN_ESD");
        let mut f = build_facts();
        f.format = IsoFormat::Udf;
        f.tool = Ok("genisoimage".into());
        f.base_has_udf = true;
        f.boot = bootspec::detect(&["/boot/etfsboot.com".to_string(), "/efi/microsoft/boot/efisys.bin".to_string()], false);
        let p = plan_build(&o, &f, vec![]);
        assert!(p.can_proceed, "{:?}", p.checks);
        assert_eq!(p.format, "udf");
        assert!(p.checks.iter().any(|c| c.message.contains("BIOS: boot/etfsboot.com")));
        assert!(!p.checks.iter().any(|c| c.message.contains("UDF-частина")));
        // Розпакування вихідного образу враховується у вільному місці.
        f.free_space = Some(estimate_iso_size(1000, 3) + 500);
        assert!(!plan_build(&o, &f, vec![]).can_proceed);
        // Немає завантажувача при завантажувальному вихідному образі — попередження.
        let mut f = build_facts();
        f.format = IsoFormat::Udf;
        let p = plan_build(&o, &f, vec![]);
        assert!(p.checks.iter().any(|c| c.level == Level::Warn && c.message.contains("не буде завантажувальним")));
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(512), "512 Б");
        assert_eq!(human(1536), "1.5 КБ");
        assert_eq!(human(4 * 1024 * 1024 * 1024), "4.0 ГБ");
    }
}
