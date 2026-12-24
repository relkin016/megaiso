//! Нативний читач ISO 9660 з підтримкою Joliet, Rock Ridge (NM/CE/CL/RE),
//! multi-extent файлів (> 4 ГіБ) та виявленням El Torito / UDF.
//! Працює з будь-яким `Read + Seek`, тож легко тестується на синтетичних образах.

use serde::Serialize;
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom, Write};

pub const SECTOR: u64 = 2048;
const MAX_DIR_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000_000;
const MAX_DEPTH: usize = 128;

/// Ділянка даних файлу: абсолютна байтова позиція в образі та довжина.
/// `pos == Extent::SPARSE` — розріджена ділянка (читається як нулі, буває в UDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Extent {
    pub pos: u64,
    pub len: u64,
}

impl Extent {
    pub const SPARSE: u64 = u64::MAX;

    pub fn at_lba(lba: u32, len: u64) -> Self {
        Extent { pos: lba as u64 * SECTOR, len }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IsoEntry {
    /// Абсолютний шлях усередині образу: "/dir/file".
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub extents: Vec<Extent>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IsoInfo {
    pub volume_id: String,
    pub system_id: String,
    pub publisher: String,
    /// UUID у форматі GRUB/blkid ("YYYY-MM-DD-HH-MM-SS-CC") з дати модифікації PVD.
    pub uuid: Option<String>,
    pub has_joliet: bool,
    pub has_rock_ridge: bool,
    pub has_udf: bool,
    pub has_el_torito: bool,
    pub volume_bytes: u64,
    /// Звідки взято імена: "Rock Ridge", "Joliet" або "ISO 9660".
    pub names_from: String,
    /// Записи каталогу El Torito (для відтворення завантаження при збірці з каталогу).
    #[serde(skip)]
    pub boot_entries: Vec<BootEntry>,
    #[serde(skip)]
    pub boot_catalog_lba: Option<u32>,
}

/// Запис завантаження El Torito.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootEntry {
    /// 0 — x86 BIOS, 0xEF — UEFI, 1 — PowerPC, 2 — Mac.
    pub platform: u8,
    /// 0 — без емуляції, 1–3 — емуляція дискети, 4 — жорсткого диска.
    pub media: u8,
    pub lba: u32,
    /// Кількість віртуальних 512-байтних секторів для завантаження.
    pub sectors: u16,
}

/// Читає каталог El Torito: початковий запис і всі секції (BIOS, UEFI…).
pub fn read_boot_catalog(catalog: &[u8]) -> Vec<BootEntry> {
    let mut out = Vec::new();
    if catalog.len() < 64 || catalog[0] != 1 || catalog[30] != 0x55 || catalog[31] != 0xAA {
        return out;
    }
    let entry = |e: &[u8], platform: u8| BootEntry {
        platform,
        media: e[1] & 0x0f,
        sectors: u16::from_le_bytes([e[6], e[7]]),
        lba: le32(&e[8..12]),
    };
    if catalog[32] == 0x88 {
        out.push(entry(&catalog[32..64], catalog[1]));
    }
    let mut off = 64;
    while off + 32 <= catalog.len() {
        let h = &catalog[off..off + 32];
        if h[0] != 0x90 && h[0] != 0x91 {
            break;
        }
        let platform = h[1];
        let count = u16::from_le_bytes([h[2], h[3]]) as usize;
        off += 32;
        let mut seen = 0;
        while seen < count && off + 32 <= catalog.len() {
            let e = &catalog[off..off + 32];
            off += 32;
            if e[0] == 0x44 {
                continue; // запис-розширення
            }
            seen += 1;
            if e[0] == 0x88 {
                out.push(entry(e, platform));
            }
        }
        if h[0] == 0x91 {
            break;
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct IsoImage {
    pub info: IsoInfo,
    pub entries: Vec<IsoEntry>,
    pub skipped: Vec<String>,
}

fn read_sectors<R: Read + Seek>(r: &mut R, lba: u64, bytes: u64) -> io::Result<Vec<u8>> {
    let len = bytes.div_ceil(SECTOR) * SECTOR;
    r.seek(SeekFrom::Start(lba * SECTOR))?;
    let mut buf = vec![0u8; len as usize];
    let mut filled = 0;
    // Останній сектор образу може бути обрізаний — читаємо скільки є.
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled < bytes as usize {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "образ обрізаний"));
    }
    Ok(buf)
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn trim_a(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim_end_matches(['\0', ' ']).trim().to_string()
}

fn ucs2be(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_end_matches(['\0', ' ']).to_string()
}

/// Кількість днів від 1970-01-01 (алгоритм Говарда Гіннанта).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Дата запису каталогу (7 байт) → Unix-час.
fn record_time(b: &[u8]) -> Option<i64> {
    let (y, mo, d, h, mi, s) = (b[0] as i64, b[1] as i64, b[2] as i64, b[3] as i64, b[4] as i64, b[5] as i64);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let off = b[6] as i8 as i64;
    Some(days_from_civil(1900 + y, mo, d) * 86400 + h * 3600 + mi * 60 + s - off * 900)
}

/// UUID ISO-образу так, як його показують GRUB та blkid (з дати модифікації тому).
fn volume_uuid(b: &[u8]) -> Option<String> {
    let digits = &b[..16];
    if !digits.iter().all(|c| c.is_ascii_digit()) || digits.iter().all(|&c| c == b'0') {
        return None;
    }
    let s = std::str::from_utf8(digits).ok()?;
    Some(format!(
        "{}-{}-{}-{}-{}-{}-{}",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[8..10],
        &s[10..12],
        &s[12..14],
        &s[14..16]
    ))
}

#[derive(Debug, Clone)]
struct RawRecord {
    lba: u32,
    len: u64,
    flags: u8,
    name: Vec<u8>,
    su: Vec<u8>,
    mtime: Option<i64>,
}

impl RawRecord {
    fn is_dir(&self) -> bool {
        self.flags & 0x02 != 0
    }
    fn multi_extent(&self) -> bool {
        self.flags & 0x80 != 0
    }
    fn is_self_or_parent(&self) -> bool {
        self.name == [0] || self.name == [1]
    }
}

fn parse_records(buf: &[u8]) -> Vec<RawRecord> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let len = buf[pos] as usize;
        if len == 0 {
            // Записи не перетинають межу сектора — переходимо до наступного.
            pos = (pos / SECTOR as usize + 1) * SECTOR as usize;
            continue;
        }
        if len < 34 || pos + len > buf.len() {
            break;
        }
        let r = &buf[pos..pos + len];
        let name_len = r[32] as usize;
        if 33 + name_len > len {
            pos += len;
            continue;
        }
        let su_start = 33 + name_len + usize::from(name_len % 2 == 0);
        out.push(RawRecord {
            lba: le32(&r[2..6]),
            len: le32(&r[10..14]) as u64,
            flags: r[25],
            name: r[33..33 + name_len].to_vec(),
            su: if su_start < len { r[su_start..].to_vec() } else { Vec::new() },
            mtime: record_time(&r[18..25]),
        });
        pos += len;
    }
    out
}

/// Записи SUSP: (сигнатура, дані).
fn susp_entries(su: &[u8]) -> Vec<([u8; 2], &[u8])> {
    let mut v = Vec::new();
    let mut p = 0;
    while p + 4 <= su.len() {
        let len = su[p + 2] as usize;
        if len < 4 || p + len > su.len() {
            break;
        }
        let sig = [su[p], su[p + 1]];
        if &sig == b"ST" {
            break;
        }
        v.push((sig, &su[p + 4..p + len]));
        p += len;
    }
    v
}

#[derive(Default, Debug)]
struct RockRidge {
    name: Option<String>,
    relocated: bool,
    child_link: Option<u32>,
    any: bool,
}

fn rock_ridge<R: Read + Seek>(r: &mut R, su: &[u8]) -> RockRidge {
    let mut rr = RockRidge::default();
    let mut name: Vec<u8> = Vec::new();
    let mut have_name = false;
    let mut areas: Vec<Vec<u8>> = vec![su.to_vec()];
    let mut i = 0;
    while i < areas.len() && i < 8 {
        let area = areas[i].clone();
        for (sig, data) in susp_entries(&area) {
            match &sig {
                b"NM" if !data.is_empty() => {
                    rr.any = true;
                    let flags = data[0];
                    if flags & 0x06 == 0 {
                        name.extend_from_slice(&data[1..]);
                        have_name = true;
                    }
                }
                b"RE" => {
                    rr.any = true;
                    rr.relocated = true;
                }
                b"CL" if data.len() >= 4 => {
                    rr.any = true;
                    rr.child_link = Some(le32(&data[0..4]));
                }
                b"PX" | b"TF" | b"RR" | b"SL" | b"PN" => rr.any = true,
                b"CE" if data.len() >= 24 => {
                    let block = le32(&data[0..4]) as u64;
                    let off = le32(&data[8..12]) as u64;
                    let len = le32(&data[16..20]) as u64;
                    if len > 0 && len < 64 * 1024 {
                        if let Ok(buf) = read_sectors(r, block, off + len) {
                            areas.push(buf[off as usize..(off + len) as usize].to_vec());
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    if have_name {
        rr.name = Some(String::from_utf8_lossy(&name).into_owned());
    }
    rr
}

fn plain_name(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b).into_owned();
    let s = match s.rfind(';') {
        Some(i) => s[..i].to_string(),
        None => s,
    };
    s.strip_suffix('.').map(str::to_string).unwrap_or(s)
}

fn joliet_name(b: &[u8]) -> String {
    let s = ucs2be(b);
    match s.rfind(';') {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

/// Відкидає імена, що можуть вийти за межі каталогу при розпакуванні.
fn safe_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum NameMode {
    RockRidge,
    Joliet,
    Plain,
}

struct Descriptors {
    pvd: Option<Vec<u8>>,
    joliet: Option<Vec<u8>>,
    el_torito: bool,
    catalog_lba: Option<u32>,
    udf: bool,
}

fn scan_descriptors<R: Read + Seek>(r: &mut R) -> io::Result<Descriptors> {
    let mut d = Descriptors { pvd: None, joliet: None, el_torito: false, catalog_lba: None, udf: false };
    let mut terminated = false;
    for lba in 16..16 + 64u64 {
        let s = match read_sectors(r, lba, SECTOR) {
            Ok(s) => s,
            Err(_) => break,
        };
        let id = &s[1..6];
        match id {
            b"CD001" if !terminated => match s[0] {
                0 if &s[7..30] == b"EL TORITO SPECIFICATION" => {
                    d.el_torito = true;
                    d.catalog_lba = Some(le32(&s[0x47..0x4b]));
                }
                1 if d.pvd.is_none() => d.pvd = Some(s),
                2 => {
                    let esc = &s[88..120];
                    let is_joliet = esc.windows(3).any(|w| w == b"%/@" || w == b"%/C" || w == b"%/E");
                    if is_joliet && d.joliet.is_none() {
                        d.joliet = Some(s);
                    }
                }
                255 => terminated = true,
                _ => {}
            },
            b"NSR02" | b"NSR03" => d.udf = true,
            b"BEA01" | b"TEA01" | b"CD001" => {}
            _ => {
                if terminated {
                    break;
                }
            }
        }
    }
    Ok(d)
}

/// Повністю зчитує дерево ISO 9660.
pub fn read_iso<R: Read + Seek>(r: &mut R) -> Result<IsoImage, String> {
    let d = scan_descriptors(r).map_err(|e| format!("не вдалося прочитати образ: {e}"))?;
    let pvd = d.pvd.ok_or_else(|| "не знайдено первинний дескриптор тому ISO 9660 (CD001)".to_string())?;
    let block = u16::from_le_bytes([pvd[128], pvd[129]]);
    if block as u64 != SECTOR {
        return Err(format!("непідтримуваний розмір логічного блоку: {block}"));
    }
    let mut info = IsoInfo {
        volume_id: trim_a(&pvd[40..72]),
        system_id: trim_a(&pvd[8..40]),
        publisher: trim_a(&pvd[318..446]),
        uuid: volume_uuid(&pvd[830..847]),
        has_joliet: d.joliet.is_some(),
        has_rock_ridge: false,
        has_udf: d.udf,
        has_el_torito: d.el_torito,
        boot_catalog_lba: d.catalog_lba,
        boot_entries: d.catalog_lba.and_then(|lba| read_sectors(r, lba as u64, SECTOR).ok()).map(|c| read_boot_catalog(&c)).unwrap_or_default(),
        volume_bytes: le32(&pvd[80..84]) as u64 * SECTOR,
        names_from: String::new(),
    };
    if let Some(j) = &d.joliet {
        let jid = ucs2be(&j[40..72]);
        if info.volume_id.is_empty() && !jid.is_empty() {
            info.volume_id = jid;
        }
    }

    // Rock Ridge виявляємо за записом "." кореневого каталогу (SUSP "SP") або RR-записами.
    let pvd_root = parse_records(&pvd[156..190]).first().cloned().ok_or("пошкоджений кореневий запис PVD")?;
    let root_dir = read_sectors(r, pvd_root.lba as u64, pvd_root.len.min(MAX_DIR_BYTES))
        .map_err(|e| format!("не вдалося прочитати кореневий каталог: {e}"))?;
    let root_recs = parse_records(&root_dir);
    let has_rr = root_recs.first().is_some_and(|dot| dot.su.starts_with(b"SP"))
        || root_recs.iter().take(16).any(|rec| rock_ridge(r, &rec.su).any);
    info.has_rock_ridge = has_rr;

    let (mode, root) = if has_rr {
        (NameMode::RockRidge, pvd_root)
    } else if let Some(j) = &d.joliet {
        let recs = parse_records(&j[156..190]);
        match recs.first() {
            Some(rec) => (NameMode::Joliet, rec.clone()),
            None => (NameMode::Plain, pvd_root),
        }
    } else {
        (NameMode::Plain, pvd_root)
    };
    info.names_from = match mode {
        NameMode::RockRidge => "Rock Ridge",
        NameMode::Joliet => "Joliet",
        NameMode::Plain => "ISO 9660",
    }
    .to_string();

    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    let mut visited: HashSet<u32> = HashSet::new();
    // (шлях каталогу, lba, розмір, глибина)
    let mut stack: Vec<(String, u32, u64, usize)> = vec![(String::new(), root.lba, root.len, 0)];
    visited.insert(root.lba);
    while let Some((dir_path, lba, size, depth)) = stack.pop() {
        if size > MAX_DIR_BYTES {
            skipped.push(format!("{dir_path}/ (завеликий каталог)"));
            continue;
        }
        let buf = read_sectors(r, lba as u64, size).map_err(|e| format!("каталог {dir_path}/: {e}"))?;
        let recs = parse_records(&buf);
        let mut children: Vec<IsoEntry> = Vec::new();
        let mut pending: Option<IsoEntry> = None;
        for rec in recs {
            if rec.is_self_or_parent() {
                continue;
            }
            let mut name = match mode {
                NameMode::Joliet => joliet_name(&rec.name),
                _ => plain_name(&rec.name),
            };
            let mut is_dir = rec.is_dir();
            let mut lba = rec.lba;
            let mut len = rec.len;
            if mode == NameMode::RockRidge {
                let rr = rock_ridge(r, &rec.su);
                if rr.relocated {
                    continue;
                }
                if let Some(n) = rr.name {
                    name = n;
                }
                if let Some(cl) = rr.child_link {
                    // Глибоко вкладений каталог, перенесений у rr_moved: читаємо його "." запис.
                    if let Ok(b) = read_sectors(r, cl as u64, SECTOR) {
                        if let Some(dot) = parse_records(&b).first() {
                            is_dir = true;
                            lba = cl;
                            len = dot.len;
                        }
                    }
                }
            }
            if !safe_name(&name) {
                skipped.push(format!("{dir_path}/{name}"));
                continue;
            }
            let path = format!("{dir_path}/{name}");
            // Продовження multi-extent файлу.
            if let Some(p) = pending.as_mut() {
                if p.name == name && !is_dir {
                    p.extents.push(Extent::at_lba(lba, len));
                    p.size += len;
                    if !rec.multi_extent() {
                        children.push(pending.take().unwrap());
                    }
                    continue;
                }
                children.push(pending.take().unwrap());
            }
            let e = IsoEntry {
                path,
                name,
                is_dir,
                size: if is_dir { 0 } else { len },
                mtime: rec.mtime,
                extents: if is_dir { Vec::new() } else { vec![Extent::at_lba(lba, len)] },
            };
            if is_dir {
                if depth + 1 > MAX_DEPTH || !visited.insert(lba) {
                    skipped.push(format!("{} (цикл або завелика глибина)", e.path));
                    continue;
                }
                stack.push((e.path.clone(), lba, len, depth + 1));
                children.push(e);
            } else if rec.multi_extent() {
                pending = Some(e);
            } else {
                children.push(e);
            }
        }
        if let Some(p) = pending.take() {
            children.push(p);
        }
        entries.extend(children);
        if entries.len() > MAX_ENTRIES {
            return Err("образ містить забагато записів".into());
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.dedup_by(|a, b| a.path == b.path);
    Ok(IsoImage { info, entries, skipped })
}

/// Копіює вміст файлу (його екстенти) з образу у `w`, повідомляючи кількість скопійованих байтів.
pub fn copy_extents<R: Read + Seek, W: Write>(
    r: &mut R,
    extents: &[Extent],
    w: &mut W,
    mut on_progress: impl FnMut(u64) -> bool,
) -> io::Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    for ext in extents {
        let sparse = ext.pos == Extent::SPARSE;
        if sparse {
            buf.fill(0);
        } else {
            r.seek(SeekFrom::Start(ext.pos))?;
        }
        let mut left = ext.len;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            if !sparse {
                r.read_exact(&mut buf[..n])?;
            }
            w.write_all(&buf[..n])?;
            left -= n as u64;
            if !on_progress(n as u64) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "скасовано"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod testimg {
    //! Генератор мінімальних ISO-образів для тестів (PVD + опційно Joliet + Rock Ridge NM).

    pub struct TFile {
        pub path: &'static str,
        pub data: Vec<u8>,
    }

    fn both16(v: u16) -> [u8; 4] {
        let mut b = [0u8; 4];
        b[..2].copy_from_slice(&v.to_le_bytes());
        b[2..].copy_from_slice(&v.to_be_bytes());
        b
    }
    fn both32(v: u32) -> [u8; 8] {
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&v.to_le_bytes());
        b[4..].copy_from_slice(&v.to_be_bytes());
        b
    }

    fn record(name: &[u8], lba: u32, len: u32, dir: bool, su: &[u8]) -> Vec<u8> {
        let pad = usize::from(name.len() % 2 == 0);
        let total = 33 + name.len() + pad + su.len();
        let total = total + total % 2;
        let mut r = vec![0u8; total];
        r[0] = total as u8;
        r[2..10].copy_from_slice(&both32(lba));
        r[10..18].copy_from_slice(&both32(len));
        r[18..25].copy_from_slice(&[124, 6, 15, 12, 30, 0, 0]);
        r[25] = if dir { 2 } else { 0 };
        r[28..32].copy_from_slice(&both16(1));
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name);
        let s = 33 + name.len() + pad;
        r[s..s + su.len()].copy_from_slice(su);
        r
    }

    fn nm(name: &str) -> Vec<u8> {
        let mut v = vec![b'N', b'M', (5 + name.len()) as u8, 1, 0];
        v.extend_from_slice(name.as_bytes());
        v
    }

    /// Будує образ: тільки плоский корінь + один підкаталог "SUB" (для простоти).
    /// `rr` — додати Rock Ridge NM з оригінальними іменами.
    pub fn build(files: &[TFile], rr: bool, el_torito: bool) -> Vec<u8> {
        // Розкладка: 16 PVD, 17 (boot rec?), далі терміатор, 20 корінь, 21 SUB, 22.. дані.
        let root_lba = 20u32;
        let sub_lba = 21u32;
        let mut data_lba = 22u32;
        let mut root_recs: Vec<Vec<u8>> = Vec::new();
        let mut sub_recs: Vec<Vec<u8>> = Vec::new();
        let mut blobs: Vec<(u32, Vec<u8>)> = Vec::new();
        let sp: Vec<u8> = if rr { vec![b'S', b'P', 7, 1, 0xBE, 0xEF, 0] } else { vec![] };
        root_recs.push(record(&[0], root_lba, 2048, true, &sp));
        root_recs.push(record(&[1], root_lba, 2048, true, &[]));
        sub_recs.push(record(&[0], sub_lba, 2048, true, &[]));
        sub_recs.push(record(&[1], root_lba, 2048, true, &[]));
        let mut has_sub = false;
        for f in files {
            let (dir, name) = match f.path.trim_start_matches('/').split_once('/') {
                Some((d, n)) => (Some(d), n),
                None => (None, f.path.trim_start_matches('/')),
            };
            let iso_name = format!("{};1", name.to_uppercase().replace('-', "_"));
            let su = if rr { nm(name) } else { vec![] };
            let rec = record(iso_name.as_bytes(), data_lba, f.data.len() as u32, false, &su);
            blobs.push((data_lba, f.data.clone()));
            data_lba += (f.data.len() as u32).div_ceil(2048).max(1);
            match dir {
                Some(_) => {
                    has_sub = true;
                    sub_recs.push(rec)
                }
                None => root_recs.push(rec),
            }
        }
        if has_sub {
            let su = if rr { nm("sub") } else { vec![] };
            root_recs.push(record(b"SUB", sub_lba, 2048, true, &su));
        }
        let total = data_lba as usize;
        let mut img = vec![0u8; total * 2048];
        let put = |img: &mut Vec<u8>, lba: u32, recs: &[Vec<u8>]| {
            let mut off = lba as usize * 2048;
            for r in recs {
                img[off..off + r.len()].copy_from_slice(r);
                off += r.len();
            }
        };
        put(&mut img, root_lba, &root_recs);
        put(&mut img, sub_lba, &sub_recs);
        for (lba, d) in blobs {
            let off = lba as usize * 2048;
            img[off..off + d.len()].copy_from_slice(&d);
        }
        // PVD
        let p = 16 * 2048;
        img[p] = 1;
        img[p + 1..p + 6].copy_from_slice(b"CD001");
        img[p + 6] = 1;
        let vol = b"TEST_VOLUME";
        img[p + 40..p + 72].fill(b' ');
        img[p + 40..p + 40 + vol.len()].copy_from_slice(vol);
        img[p + 80..p + 88].copy_from_slice(&both32(total as u32));
        img[p + 128..p + 132].copy_from_slice(&both16(2048));
        let rootrec = record(&[0], root_lba, 2048, true, &[]);
        img[p + 156..p + 156 + 34].copy_from_slice(&rootrec[..34]);
        img[p + 830..p + 847].copy_from_slice(b"2024042311290000\0");
        let mut next = 17;
        if el_torito {
            let b = next * 2048;
            img[b] = 0;
            img[b + 1..b + 6].copy_from_slice(b"CD001");
            img[b + 7..b + 30].copy_from_slice(b"EL TORITO SPECIFICATION");
            next += 1;
        }
        let t = next * 2048;
        img[t] = 255;
        img[t + 1..t + 6].copy_from_slice(b"CD001");
        img
    }
}

#[cfg(test)]
mod tests {
    use super::testimg::*;
    use super::*;
    use std::io::Cursor;

    fn files() -> Vec<TFile> {
        vec![
            TFile { path: "/readme-long.txt", data: b"hello iso".to_vec() },
            TFile { path: "/sub/kernel", data: vec![7u8; 5000] },
        ]
    }

    #[test]
    fn reads_plain_iso() {
        let img = build(&files(), false, false);
        let iso = read_iso(&mut Cursor::new(img)).unwrap();
        assert_eq!(iso.info.volume_id, "TEST_VOLUME");
        assert_eq!(iso.info.names_from, "ISO 9660");
        assert!(!iso.info.has_el_torito);
        let paths: Vec<_> = iso.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["/README_LONG.TXT", "/SUB", "/SUB/KERNEL"]);
        let k = iso.entries.iter().find(|e| e.name == "KERNEL").unwrap();
        assert_eq!(k.size, 5000);
        assert!(!k.is_dir);
    }

    #[test]
    fn reads_rock_ridge_names_and_content() {
        let img = build(&files(), true, true);
        let mut cur = Cursor::new(img);
        let iso = read_iso(&mut cur).unwrap();
        assert!(iso.info.has_rock_ridge);
        assert!(iso.info.has_el_torito);
        assert_eq!(iso.info.uuid.as_deref(), Some("2024-04-23-11-29-00-00"));
        let paths: Vec<_> = iso.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["/readme-long.txt", "/sub", "/sub/kernel"]);
        let f = iso.entries.iter().find(|e| e.name == "readme-long.txt").unwrap();
        let mut out = Vec::new();
        copy_extents(&mut cur, &f.extents, &mut out, |_| true).unwrap();
        assert_eq!(out, b"hello iso");
    }

    #[test]
    fn rejects_non_iso() {
        let junk = vec![0u8; 64 * 2048];
        assert!(read_iso(&mut Cursor::new(junk)).is_err());
    }

    #[test]
    fn parses_boot_catalog() {
        let mut c = vec![0u8; 2048];
        c[0] = 1;
        c[30] = 0x55;
        c[31] = 0xAA;
        // Початковий запис: BIOS, без емуляції, 4 сектори, LBA 30.
        c[32] = 0x88;
        c[38] = 4;
        c[40..44].copy_from_slice(&30u32.to_le_bytes());
        // Остання секція: UEFI, 1 запис, LBA 40.
        c[64] = 0x91;
        c[65] = 0xEF;
        c[66] = 1;
        c[96] = 0x88;
        c[102] = 0;
        c[104..108].copy_from_slice(&40u32.to_le_bytes());
        let e = read_boot_catalog(&c);
        assert_eq!(e, vec![BootEntry { platform: 0, media: 0, lba: 30, sectors: 4 }, BootEntry { platform: 0xEF, media: 0, lba: 40, sectors: 0 }]);
        assert!(read_boot_catalog(&[0u8; 64]).is_empty());
    }

    #[test]
    fn name_helpers() {
        assert_eq!(plain_name(b"FILE.TXT;1"), "FILE.TXT");
        assert_eq!(plain_name(b"NOEXT.;1"), "NOEXT");
        assert!(!safe_name(".."));
        assert!(!safe_name("a/b"));
        assert!(safe_name("ok name"));
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
    }
}
