//! Запис на пристрої. Виконується лише у привілейованому помічнику (`helper.rs`),
//! який перед стартом заново перелічує пристрої та повторно перевіряє всі захисні правила.

use crate::domain::devices::BlockDevice;
use crate::domain::grub::{self, GrubTarget};
use crate::domain::plan::{self, EnvFacts, FsKind, ImageFacts, WriteMode, WritePlan, WriteRequest};
use crate::error::{AppError, AppResult};
use crate::image::{self, ImageKind, OpenedImage};
use crate::proc;
use crate::tools::{self, Tool};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Канал повідомлень помічника: прогрес і лог.
pub trait Reporter {
    fn progress(&self, fraction: Option<f64>, message: &str);
    fn log(&self, level: &str, message: &str);
}

/// Факти про образ для dry-run. `need_content` — для режиму розпакування потрібен перелік файлів.
pub fn image_facts(path: &Path) -> AppResult<(ImageFacts, Option<OpenedImage>)> {
    let meta = std::fs::metadata(path).map_err(|e| AppError::new(format!("Образ недоступний: {e}")))?;
    if !meta.is_file() {
        return Err(AppError::new("Обраний шлях не є файлом образу"));
    }
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "image.iso".into());
    let opened = image::open_image(path).ok();
    let mut f = ImageFacts { file_name, size: meta.len(), ..Default::default() };
    if let Some(img) = &opened {
        f.is_iso = img.iso.is_some();
        f.readable_content = true;
        f.content_size = img.content_size();
        f.largest_file = img.largest_file();
        f.file_count = img.file_count();
        f.volume_id = img.label();
        f.iso_uuid = img.iso.as_ref().and_then(|i| i.uuid.clone());
        f.boot = Some(grub::detect(&img.paths(), &f.volume_id));
    } else {
        f.volume_id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    }
    Ok((f, opened))
}

/// Утиліти, потрібні для режиму запису на поточній платформі.
pub fn missing_tools(req: &WriteRequest) -> Vec<(String, String)> {
    let mut need: Vec<Tool> = Vec::new();
    if cfg!(target_os = "linux") {
        need.push(Tool::Lsblk);
        if req.mode == WriteMode::ExtractBoot {
            need.push(Tool::Blkid);
            need.push(match req.filesystem.unwrap_or(FsKind::Fat32) {
                FsKind::Fat32 => Tool::MkfsVfat,
                FsKind::Exfat => Tool::MkfsExfat,
                FsKind::Ntfs => Tool::MkfsNtfs,
            });
        }
    }
    if cfg!(windows) {
        need.push(Tool::PowerShell);
    }
    need.into_iter()
        .filter(|t| tools::find(*t).is_none())
        .map(|t| (format!("Не знайдено утиліту «{}» — {}", t.id(), t.purpose().to_lowercase()), tools::install_hint(t)))
        .collect()
}

pub fn env_facts(req: &WriteRequest, assume_privileged: bool) -> EnvFacts {
    EnvFacts {
        windows: cfg!(windows),
        privileged: assume_privileged || tools::is_privileged(),
        can_elevate: tools::can_elevate(),
        missing_tools: missing_tools(req),
        app_version: APP_VERSION.into(),
    }
}

// ----------------------------------------------------------------------------

fn unmount_all(dev: &BlockDevice, rep: &dyn Reporter) -> AppResult<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    // Від найглибших до кореня (LVM/LUKS усередині розділів).
    let mut list: Vec<&BlockDevice> = dev.walk().into_iter().filter(|d| !d.mountpoints.is_empty()).collect();
    list.reverse();
    for d in list {
        for m in &d.mountpoints {
            rep.log("info", &format!("Відмонтування {m} ({})", d.path));
            let out = proc::run_capture(proc::command("umount").arg(m))?;
            if !out.ok() {
                return Err(AppError::with_hint(
                    format!("Не вдалося відмонтувати {m}: {}", out.error_tail()),
                    "Закрийте програми, що використовують цей носій, і спробуйте ще раз",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_target_write(path: &str) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // O_EXCL на блочному пристрої в Linux не дає відкрити змонтований пристрій.
    std::fs::OpenOptions::new().write(true).read(true).custom_flags(libc::O_EXCL).open(path)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn open_target_write(path: &str) -> std::io::Result<File> {
    std::fs::OpenOptions::new().write(true).read(true).open(path)
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
    const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;

    pub fn open_rw(path: &str) -> io::Result<File> {
        let w: Vec<u16> = OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect();
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(h as _) })
    }

    pub fn lock_and_dismount(f: &File) -> io::Result<()> {
        let h = f.as_raw_handle() as _;
        for code in [FSCTL_LOCK_VOLUME, FSCTL_DISMOUNT_VOLUME] {
            let mut ret = 0u32;
            let ok = unsafe {
                DeviceIoControl(h, code, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut ret, std::ptr::null_mut())
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Відкриває ціль для запису. У Windows блокує й відмонтовує томи (тримаючи їхні дескриптори).
fn open_target(dev: &BlockDevice, rep: &dyn Reporter) -> AppResult<(File, Vec<File>)> {
    #[cfg(windows)]
    {
        let mut locks = Vec::new();
        let vols: Vec<&BlockDevice> = dev.walk().into_iter().filter(|d| d.drive_letter.is_some()).collect();
        for v in &vols {
            if v.path == dev.path {
                continue;
            }
            rep.log("info", &format!("Блокування тому {}", v.path));
            let f = win::open_rw(&v.path).map_err(|e| AppError::new(format!("Не вдалося відкрити том {}: {e}", v.path)))?;
            win::lock_and_dismount(&f).map_err(|e| {
                AppError::with_hint(format!("Не вдалося заблокувати том {}: {e}", v.path), "Закрийте програми, що використовують носій")
            })?;
            locks.push(f);
        }
        let f = win::open_rw(&dev.path).map_err(|e| AppError::new(format!("Не вдалося відкрити {}: {e}", dev.path)))?;
        if dev.drive_letter.is_some() {
            win::lock_and_dismount(&f).map_err(|e| AppError::new(format!("Не вдалося заблокувати том {}: {e}", dev.path)))?;
        }
        Ok((f, locks))
    }
    #[cfg(unix)]
    {
        let _ = rep;
        let f = open_target_write(&dev.path).map_err(|e| {
            if e.raw_os_error() == Some(libc::EBUSY) {
                AppError::with_hint(format!("Пристрій {} зайнятий: {e}", dev.path), "Можливо, його ще змонтовано або використовує інша програма")
            } else {
                AppError::new(format!("Не вдалося відкрити {} для запису: {e}", dev.path))
            }
        })?;
        Ok((f, Vec::new()))
    }
}

const CHUNK: usize = 4 * 1024 * 1024;

fn raw_write(req: &WriteRequest, dev: &BlockDevice, rep: &dyn Reporter, cancel: &AtomicBool) -> AppResult<Value> {
    unmount_all(dev, rep)?;
    let mut src = File::open(&req.image_path)?;
    let (mut dst, _locks) = open_target(dev, rep)?;
    rep.log("info", &format!("Запис {} → {}", req.image_path, dev.path));
    let (written, verified) = stream_copy(&mut src, &mut dst, req.verify, rep, cancel)?;
    drop(dst);
    if req.mode == WriteMode::RawDisk && cfg!(target_os = "linux") {
        let _ = proc::run_capture(proc::command("blockdev").args(["--rereadpt", &dev.path]));
    }
    Ok(json!({ "written": written, "verified": verified, "target": dev.path }))
}

/// Побайтовий запис `src` у `dst` (пристрій або файл) з опційною перевіркою читанням.
/// Повертає (записано байтів, перевірено).
pub fn stream_copy(src: &mut File, dst: &mut File, verify: bool, rep: &dyn Reporter, cancel: &AtomicBool) -> AppResult<(u64, bool)> {
    let total = src.metadata()?.len();
    src.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; CHUNK];
    let mut written = 0u64;
    let write_share = if verify { 0.5 } else { 1.0 };
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = dst.sync_all();
            return Err(AppError::with_hint("Запис скасовано", "Дані на пристрої неповні — запишіть образ знову або відформатуйте носій"));
        }
        let mut n = 0;
        while n < CHUNK {
            let r = src.read(&mut buf[n..])?;
            if r == 0 {
                break;
            }
            n += r;
        }
        if n == 0 {
            break;
        }
        let mut len = n;
        if cfg!(windows) && n % 512 != 0 {
            // Сирий доступ у Windows вимагає кратності сектору.
            let padded = n.div_ceil(512) * 512;
            buf[n..padded].fill(0);
            len = padded;
        }
        dst.write_all(&buf[..len]).map_err(|e| AppError::new(format!("Помилка запису на зміщенні {written}: {e}")))?;
        written += n as u64;
        rep.progress(
            Some(write_share * written as f64 / total.max(1) as f64),
            &format!("Запис: {} / {}", plan::human(written), plan::human(total)),
        );
    }
    rep.progress(Some(write_share), "Скидання кешів на пристрій…");
    dst.sync_all()?;

    if !verify {
        return Ok((written, false));
    }
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::io::AsRawFd;
        // Скидаємо page cache, щоб перевірка читала саме носій.
        libc::posix_fadvise(dst.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
    src.seek(SeekFrom::Start(0))?;
    dst.seek(SeekFrom::Start(0))?;
    let mut a = vec![0u8; CHUNK];
    let mut b = vec![0u8; CHUNK];
    let mut checked = 0u64;
    while checked < total {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::new("Перевірку скасовано (запис завершено)"));
        }
        let want = ((total - checked) as usize).min(CHUNK);
        src.read_exact(&mut a[..want])?;
        let read_len = if cfg!(windows) { want.div_ceil(512) * 512 } else { want };
        dst.read_exact(&mut b[..read_len]).map_err(|e| AppError::new(format!("Помилка читання для перевірки: {e}")))?;
        if a[..want] != b[..want] {
            let off = a[..want].iter().zip(&b[..want]).position(|(x, y)| x != y).unwrap_or(0) as u64 + checked;
            return Err(AppError::with_hint(
                format!("Перевірка не пройдена: дані відрізняються на зміщенні {off}"),
                "Носій може бути пошкоджений або підробленого об'єму",
            ));
        }
        checked += want as u64;
        rep.progress(
            Some(0.5 + 0.5 * checked as f64 / total.max(1) as f64),
            &format!("Перевірка: {} / {}", plan::human(checked), plan::human(total)),
        );
    }
    rep.log("success", "Перевірка пройдена: записані дані збігаються з образом");
    Ok((written, true))
}

// ----------------------------------------------------------------------------

/// Серійний номер FAT/exFAT у форматі GRUB ("ABCD-1234") з виводу `vol X:`.
pub fn parse_vol_serial(text: &str) -> Option<String> {
    for token in text.split(|c: char| c.is_whitespace() || c == ':') {
        let t = token.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != '-');
        if t.len() == 9 && t.as_bytes()[4] == b'-' && t.chars().filter(|c| *c != '-').all(|c| c.is_ascii_hexdigit()) {
            return Some(t.to_uppercase());
        }
    }
    None
}

/// Серійний номер NTFS (16 hex) з виводу `fsutil fsinfo ntfsinfo X:` — так його бачить GRUB.
pub fn parse_ntfs_serial(text: &str) -> Option<String> {
    text.split_whitespace()
        .filter_map(|t| t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")))
        .find(|h| h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|h| h.to_uppercase())
}

struct Mounted {
    dir: PathBuf,
    mounted: bool,
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if self.mounted {
            let _ = proc::run_capture(proc::command("umount").arg(&self.dir));
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn format_partition(dev: &BlockDevice, fs: FsKind, label: &str, rep: &dyn Reporter) -> AppResult<()> {
    rep.progress(None, &format!("Форматування {} у {}", dev.path, fs.title()));
    if cfg!(windows) {
        let letter = dev.drive_letter.clone().ok_or("Розділ не має літери диска")?;
        let fsname = match fs {
            FsKind::Fat32 => "FAT32",
            FsKind::Exfat => "exFAT",
            FsKind::Ntfs => "NTFS",
        };
        let script = format!(
            "Format-Volume -DriveLetter {letter} -FileSystem {fsname} -NewFileSystemLabel '{}' -Force -Confirm:$false | Out-Null",
            label.replace('\'', "''")
        );
        let ps = tools::require(Tool::PowerShell)?;
        let out = proc::run_capture(proc::command(ps).args(["-NoProfile", "-NonInteractive", "-Command", &script]))?;
        if !out.ok() {
            return Err(AppError::new(format!("Форматування не вдалося: {}", out.error_tail())));
        }
        return Ok(());
    }
    let (tool, args): (Tool, Vec<String>) = match fs {
        FsKind::Fat32 => (Tool::MkfsVfat, vec!["-F".into(), "32".into(), "-n".into(), label.into(), dev.path.clone()]),
        FsKind::Exfat => (Tool::MkfsExfat, vec!["-L".into(), label.into(), dev.path.clone()]),
        FsKind::Ntfs => (Tool::MkfsNtfs, vec!["-f".into(), "-L".into(), label.into(), dev.path.clone()]),
    };
    let exe = tools::require(tool)?;
    let mut out = proc::run_capture(proc::command(&exe).args(&args))?;
    if !out.ok() && fs == FsKind::Exfat {
        // Старий exfat-utils використовує -n замість -L.
        out = proc::run_capture(proc::command(&exe).args(["-n", label, &dev.path]))?;
    }
    if !out.ok() {
        return Err(AppError::new(format!("{} завершився з помилкою: {}", tool.id(), out.error_tail())));
    }
    rep.log("success", &format!("{} відформатовано у {} («{label}»)", dev.path, fs.title()));
    Ok(())
}

fn mount_partition(dev: &BlockDevice, fs: FsKind) -> AppResult<Mounted> {
    let dir = PathBuf::from(format!("/run/megaiso-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut m = Mounted { dir: dir.clone(), mounted: false };
    let types: &[&str] = match fs {
        FsKind::Fat32 => &["vfat"],
        FsKind::Exfat => &["exfat"],
        FsKind::Ntfs => &["ntfs3", "ntfs-3g", "ntfs"],
    };
    let mut last = String::new();
    for t in types {
        // Імена у UTF-8: для FAT ядро інакше може використати iocharset=ascii/iso8859-1.
        let opts: &[&str] = match *t {
            "vfat" => &["-o", "utf8=1"],
            "exfat" => &["-o", "iocharset=utf8"],
            _ => &[],
        };
        let out = proc::run_capture(proc::command("mount").args(["-t", t]).args(opts).arg(&dev.path).arg(&dir))?;
        if out.ok() {
            m.mounted = true;
            return Ok(m);
        }
        last = out.error_tail();
    }
    Err(AppError::new(format!("Не вдалося змонтувати {}: {last}", dev.path)))
}

fn fs_uuid(dev: &BlockDevice, fs: FsKind) -> Option<String> {
    if cfg!(windows) {
        let letter = dev.drive_letter.clone()?;
        return match fs {
            FsKind::Ntfs => proc::run_capture(proc::command("fsutil").args(["fsinfo", "ntfsinfo", &format!("{letter}:")]))
                .ok()
                .and_then(|o| parse_ntfs_serial(&o.stdout)),
            _ => proc::run_capture(proc::command("cmd").args(["/C", "vol", &format!("{letter}:")]))
                .ok()
                .and_then(|o| parse_vol_serial(&o.stdout)),
        };
    }
    let blkid = tools::find(Tool::Blkid)?;
    let out = proc::run_capture(proc::command(blkid).args(["-p", "-s", "UUID", "-o", "value", &dev.path])).ok()?;
    let u = out.stdout.trim().to_string();
    (!u.is_empty()).then_some(u)
}

fn extract_boot(req: &WriteRequest, dev: &BlockDevice, plan: &WritePlan, img: &OpenedImage, facts: &ImageFacts, rep: &dyn Reporter, cancel: &AtomicBool) -> AppResult<Value> {
    let fs = req.filesystem.unwrap_or(FsKind::Fat32);
    let label = plan.new_label.clone().unwrap_or_else(|| "MEGAISO".into());
    unmount_all(dev, rep)?;
    format_partition(dev, fs, &label, rep)?;

    let (root, _mount): (PathBuf, Option<Mounted>) = if cfg!(windows) {
        (PathBuf::from(format!("{}:\\", dev.drive_letter.clone().unwrap_or_default())), None)
    } else {
        let m = mount_partition(dev, fs)?;
        (m.dir.clone(), Some(m))
    };
    let iso_share = if req.copy_iso_for_loopback { facts.size } else { 0 };
    let total = (img.content_size() + iso_share).max(1);
    let mut done = 0u64;
    rep.log("info", &format!("Розпакування {} файлів на {}", img.file_count(), dev.path));
    image::extract(img, "/", &root, true, cancel, &mut |n, f| {
        done += n;
        rep.progress(Some(0.95 * done as f64 / total as f64), &format!("Розпакування: {f}"));
        !cancel.load(Ordering::Relaxed)
    })?;

    let mut loop_path = None;
    if req.copy_iso_for_loopback {
        let isos = root.join("isos");
        std::fs::create_dir_all(&isos)?;
        let dst = isos.join(&facts.file_name);
        let mut s = File::open(&req.image_path)?;
        let mut d = File::create(&dst)?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(AppError::cancelled());
            }
            let n = s.read(&mut buf)?;
            if n == 0 {
                break;
            }
            d.write_all(&buf[..n])?;
            done += n as u64;
            rep.progress(Some(0.95 * done as f64 / total as f64), "Копіювання ISO для loopback");
        }
        d.sync_all()?;
        loop_path = Some(format!("/isos/{}", facts.file_name));
    }

    rep.progress(Some(0.96), "Генерація меню GRUB");
    let uuid = fs_uuid(dev, fs);
    if uuid.is_none() {
        rep.log("warn", "UUID файлової системи не визначено — меню GRUB шукатиме розділ за міткою");
    }
    let boot = facts.boot.clone().unwrap_or_else(|| grub::detect(&img.paths(), &facts.volume_id));
    let target = GrubTarget {
        fs_uuid: uuid.clone(),
        fs_label: label.clone(),
        fs: fs.id().into(),
        part_name: dev.name.clone(),
        loopback_iso: loop_path.filter(|_| boot.kernel.is_some()),
        iso_volume_id: facts.volume_id.clone(),
    };
    let cfg = grub::generate(&boot, &target, APP_VERSION);
    let cfg_dir = root.join("megaiso");
    std::fs::create_dir_all(&cfg_dir)?;
    std::fs::write(cfg_dir.join("grub.cfg"), &cfg)?;
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    rep.progress(Some(0.99), "Відмонтування");
    drop(_mount);
    rep.log("success", &format!("Розділ {} готовий; меню GRUB збережено в megaiso/grub.cfg", dev.path));
    Ok(json!({
        "target": dev.path,
        "uuid": uuid,
        "label": label,
        "filesystem": fs.title(),
        "grubConfig": cfg,
        "family": boot.family,
    }))
}

/// Виконує запис після повторної перевірки (викликається в привілейованому процесі).
pub fn execute(req: &WriteRequest, confirm: &str, expected_size: u64, rep: &dyn Reporter, cancel: &AtomicBool) -> AppResult<Value> {
    rep.progress(None, "Повторна перевірка пристрою");
    let disks = crate::system::list_block_devices()?;
    let (dev, disk) = crate::domain::devices::locate(&disks, &req.target_path)
        .ok_or_else(|| AppError::new(format!("Пристрій {} більше не знайдено", req.target_path)))?;
    if dev.size != expected_size {
        return Err(AppError::new("Розмір пристрою змінився з моменту перевірки — оновіть перелік і повторіть"));
    }
    let (facts, opened) = image_facts(Path::new(&req.image_path))?;
    let env = env_facts(req, true);
    let p = plan::plan_write(req, dev, disk, &facts, &env);
    if !p.can_proceed {
        let blocks: Vec<String> = p
            .checks
            .iter()
            .filter(|c| c.level == plan::Level::Block)
            .map(|c| c.message.clone())
            .collect();
        return Err(AppError::new(format!("Запис заблоковано: {}", blocks.join("; "))));
    }
    if confirm != p.target.confirm_name {
        return Err(AppError::new(format!("Підтвердження не збігається: очікувалось «{}»", p.target.confirm_name)));
    }
    match req.mode {
        WriteMode::RawDisk | WriteMode::RawPartition => raw_write(req, dev, rep, cancel),
        WriteMode::ExtractBoot => {
            let img = opened.ok_or("Вміст образу неможливо прочитати")?;
            if let ImageKind::SevenZip(_) = img.kind {
                tools::require(Tool::SevenZip)?;
            }
            extract_boot(req, dev, &p, &img, &facts, rep, cancel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;
    impl Reporter for Quiet {
        fn progress(&self, _: Option<f64>, _: &str) {}
        fn log(&self, _: &str, _: &str) {}
    }

    #[test]
    fn raw_copy_to_file_target_with_verify() {
        let d = tempfile::tempdir().unwrap();
        let img = d.path().join("img.iso");
        let data: Vec<u8> = (0..(CHUNK * 2 + 12345)).map(|i| (i * 7 % 256) as u8).collect();
        std::fs::write(&img, &data).unwrap();
        // «Пристрій» більший за образ і заповнений сміттям — хвіст має лишитися, початок — збігатися.
        let dev = d.path().join("dev.img");
        std::fs::write(&dev, vec![0xAAu8; data.len() + 4096]).unwrap();
        let mut src = File::open(&img).unwrap();
        let mut dst = std::fs::OpenOptions::new().read(true).write(true).open(&dev).unwrap();
        let (n, verified) = stream_copy(&mut src, &mut dst, true, &Quiet, &AtomicBool::new(false)).unwrap();
        assert_eq!(n, data.len() as u64);
        assert!(verified);
        let got = std::fs::read(&dev).unwrap();
        assert_eq!(&got[..data.len()], &data[..]);
        assert!(got[data.len()..].iter().all(|&b| b == 0xAA));
        // Скасування.
        let mut src = File::open(&img).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(stream_copy(&mut src, &mut dst, false, &Quiet, &cancel).is_err());
    }

    #[test]
    fn parses_volume_serials() {
        let en = " Volume in drive E is UBUNTU\n Volume Serial Number is 4A1B-2C3D\n";
        assert_eq!(parse_vol_serial(en).as_deref(), Some("4A1B-2C3D"));
        let uk = " Том у пристрої E має мітку UBUNTU\n Серійний номер тому: 4a1b-2c3d\n";
        assert_eq!(parse_vol_serial(uk).as_deref(), Some("4A1B-2C3D"));
        assert_eq!(parse_vol_serial("nothing here"), None);
        let ntfs = "NTFS Volume Serial Number :        0x01d9ab12cd34ef56\nNTFS Version   :                3.1";
        assert_eq!(parse_ntfs_serial(ntfs).as_deref(), Some("01D9AB12CD34EF56"));
    }
}
