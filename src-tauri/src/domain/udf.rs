//! Нативний читач UDF (ECMA-167 / OSTA UDF 1.02–2.60) — файлова система образів Windows,
//! DVD/BD та `mkudffs`. Підтримує розміри блоку 512–4096, фізичні, sparable та metadata-розділи
//! (UDF 2.50+), File Entry та Extended File Entry, short/long/extended allocation descriptors,
//! вбудовані (inline) дані, розріджені екстенти та імена у CS0 (Latin-1 / UTF-16, тобто повний Unicode).
//!
//! Результат — ті самі [`IsoEntry`] з абсолютними байтовими екстентами, що й у читача ISO 9660,
//! тож розпакування, хеші та порівняння працюють однаково для обох файлових систем.

use super::iso9660::{days_from_civil, Extent, IsoEntry};
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};

const MAX_DIR_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000_000;
const MAX_DEPTH: usize = 128;
const MAX_AD_CHAIN: usize = 4096;

const TAG_PVD: u16 = 1;
const TAG_AVDP: u16 = 2;
const TAG_PD: u16 = 5;
const TAG_LVD: u16 = 6;
const TAG_TD: u16 = 8;
const TAG_FSD: u16 = 256;
const TAG_FID: u16 = 257;
const TAG_AED: u16 = 258;
const TAG_IE: u16 = 259;
const TAG_FE: u16 = 261;
const TAG_EFE: u16 = 266;

#[derive(Debug, Clone)]
pub struct UdfImage {
    pub volume_id: String,
    /// Ревізія UDF з Domain Identifier, напр. 0x0102 → "1.02".
    pub revision: Option<u16>,
    pub block_size: u64,
    pub entries: Vec<IsoEntry>,
    pub skipped: Vec<String>,
}

impl UdfImage {
    pub fn revision_text(&self) -> String {
        match self.revision {
            Some(r) => format!("{}.{:02x}", r >> 8, r & 0xff),
            None => "?".into(),
        }
    }
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u64le(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

/// Перевіряє контрольну суму 16-байтового тегу дескриптора і повертає його ідентифікатор.
fn tag(b: &[u8]) -> Option<u16> {
    if b.len() < 16 {
        return None;
    }
    let sum = b[..16].iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |a, (_, &x)| a.wrapping_add(x));
    (sum == b[4]).then(|| u16le(b, 0))
}

/// Декодує рядок OSTA CS0: перший байт — ідентифікатор стиснення (8 — по байту на символ, 16 — UTF-16BE).
pub fn cs0(b: &[u8]) -> String {
    let Some((&comp, rest)) = b.split_first() else {
        return String::new();
    };
    match comp {
        8 | 254 => rest.iter().map(|&c| c as char).collect(),
        16 | 255 => {
            let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::new(),
    }
}

/// d-string фіксованої довжини: останній байт — кількість використаних байтів.
fn dstring(b: &[u8]) -> String {
    let Some(&used) = b.last() else {
        return String::new();
    };
    let used = (used as usize).min(b.len() - 1);
    cs0(&b[..used]).trim_end_matches(['\0', ' ']).to_string()
}

/// Позначка часу ECMA-167 (12 байт) → Unix-час.
pub fn timestamp(b: &[u8]) -> Option<i64> {
    let tz_raw = u16le(b, 0);
    let year = u16le(b, 2) as i16 as i64;
    let (mo, d, h, mi, s) = (b[4] as i64, b[5] as i64, b[6] as i64, b[7] as i64, b[8] as i64);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 || year < 1 {
        return None;
    }
    let mut tz = (tz_raw & 0x0fff) as i64;
    if tz & 0x800 != 0 {
        tz -= 0x1000;
    }
    // -2047 означає «часовий пояс не вказано»; тип 1 — локальний час.
    let off = if (tz_raw >> 12) == 1 && tz != -2047 { tz } else { 0 };
    Some(days_from_civil(year, mo, d) * 86400 + h * 3600 + mi * 60 + s - off * 60)
}

#[derive(Debug, Clone)]
enum PartMap {
    Physical { start: u64 },
    /// Metadata-розділ UDF 2.50+: логічні блоки відображаються через екстенти metadata-файлу.
    Metadata { phys: usize, map: Vec<(u64, u64, u64)> },
}

struct Volume<'a, R: Read + Seek> {
    r: &'a mut R,
    bs: u64,
    parts: Vec<PartMap>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Loc {
    part: u16,
    lbn: u32,
}

struct FileInfo {
    is_dir: bool,
    is_regular: bool,
    size: u64,
    mtime: Option<i64>,
    extents: Vec<Extent>,
}

fn read_at<R: Read + Seek>(r: &mut R, pos: u64, len: usize) -> io::Result<Vec<u8>> {
    r.seek(SeekFrom::Start(pos))?;
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "образ обрізаний"));
        }
        filled += n;
    }
    Ok(buf)
}

impl<R: Read + Seek> Volume<'_, R> {
    fn block(&mut self, abs: u64) -> io::Result<Vec<u8>> {
        read_at(self.r, abs * self.bs, self.bs as usize)
    }

    /// Абсолютний блок для логічного блоку `lbn` розділу `part` (з урахуванням metadata-розділу).
    fn resolve(&self, part: u16, lbn: u64) -> Option<u64> {
        match self.parts.get(part as usize)? {
            PartMap::Physical { start } => Some(start + lbn),
            PartMap::Metadata { phys, map } => {
                let start = match self.parts.get(*phys)? {
                    PartMap::Physical { start } => *start,
                    PartMap::Metadata { .. } => return None,
                };
                map.iter().find(|(m, _, n)| lbn >= *m && lbn < m + n).map(|(m, p, _)| start + p + (lbn - m))
            }
        }
    }

    /// Байтова позиція логічного блоку. short_ad адресує розділ самого ICB (зокрема metadata-розділ —
    /// так зберігаються каталоги UDF 2.50), long_ad — явно вказаний розділ (як і ядро Linux).
    fn data_pos(&self, part: u16, lbn: u64) -> Option<u64> {
        self.resolve(part, lbn).map(|b| b * self.bs)
    }

    /// Читає File Entry / Extended File Entry (з переходом через Indirect Entry).
    fn file_entry(&mut self, mut loc: Loc) -> Result<FileInfo, String> {
        for _ in 0..8 {
            let abs = self.resolve(loc.part, loc.lbn as u64).ok_or("некоректне посилання на ICB")?;
            let b = self.block(abs).map_err(|e| e.to_string())?;
            let id = tag(&b).ok_or("пошкоджений тег ICB")?;
            if id == TAG_IE {
                loc = Loc { part: u16le(&b, 36 + 8), lbn: u32le(&b, 36 + 4) };
                continue;
            }
            let (len_off, mtime_off, ea_off) = match id {
                TAG_FE => (56, 84, 168),
                TAG_EFE => (56, 92, 208),
                _ => return Err(format!("очікувався File Entry, тег {id}")),
            };
            let file_type = b[16 + 11];
            let ad_type = u16le(&b, 16 + 18) & 7;
            let size = u64le(&b, len_off);
            let l_ea = u32le(&b, ea_off) as usize;
            let l_ad = u32le(&b, ea_off + 4) as usize;
            let ad_start = ea_off + 8 + l_ea;
            if ad_start + l_ad > b.len() {
                return Err("пошкоджений File Entry (L_EA/L_AD)".into());
            }
            let ads = b[ad_start..ad_start + l_ad].to_vec();
            let extents = match ad_type {
                3 => vec![Extent { pos: abs * self.bs + ad_start as u64, len: (l_ad as u64).min(size) }],
                0..=2 => self.alloc_descs(&ads, ad_type, loc.part, size)?,
                _ => return Err("невідомий тип allocation descriptor".into()),
            };
            return Ok(FileInfo {
                is_dir: file_type == 4,
                is_regular: matches!(file_type, 5 | 0),
                size,
                mtime: timestamp(&b[mtime_off..mtime_off + 12]),
                extents,
            });
        }
        Err("забагато Indirect Entry".into())
    }

    /// Розбирає ланцюжок allocation descriptors у байтові екстенти довжиною рівно `size`.
    fn alloc_descs(&mut self, first: &[u8], ad_type: u16, part: u16, size: u64) -> Result<Vec<Extent>, String> {
        let step = match ad_type {
            0 => 8,
            1 => 16,
            _ => 20,
        };
        let mut out: Vec<Extent> = Vec::new();
        let mut total = 0u64;
        let mut buf = first.to_vec();
        let mut chain = 0;
        'outer: loop {
            let mut i = 0;
            while i + step <= buf.len() {
                let raw = u32le(&buf, i);
                let kind = raw >> 30;
                let len = (raw & 0x3fff_ffff) as u64;
                let (lbn, p) = match ad_type {
                    0 => (u32le(&buf, i + 4) as u64, part),
                    1 => (u32le(&buf, i + 4) as u64, u16le(&buf, i + 8)),
                    _ => (u32le(&buf, i + 12) as u64, u16le(&buf, i + 16)),
                };
                i += step;
                if len == 0 {
                    break 'outer;
                }
                if kind == 3 {
                    // Продовження: Allocation Extent Descriptor.
                    chain += 1;
                    if chain > MAX_AD_CHAIN {
                        return Err("зациклений ланцюжок allocation descriptors".into());
                    }
                    let pos = self.data_pos(p, lbn);
                    let pos = pos.ok_or("некоректне посилання на AED")?;
                    let b = read_at(self.r, pos, self.bs as usize).map_err(|e| e.to_string())?;
                    if tag(&b) != Some(TAG_AED) {
                        return Err("пошкоджений Allocation Extent Descriptor".into());
                    }
                    let l = (u32le(&b, 20) as usize).min(b.len() - 24);
                    buf = b[24..24 + l].to_vec();
                    continue 'outer;
                }
                let take = len.min(size.saturating_sub(total));
                if take == 0 {
                    continue;
                }
                let ext = if kind == 0 {
                    let pos = self.data_pos(p, lbn).ok_or("екстент поза межами розділу")?;
                    Extent { pos, len: take }
                } else {
                    Extent { pos: Extent::SPARSE, len: take }
                };
                match out.last_mut() {
                    Some(last) if last.pos != Extent::SPARSE && ext.pos != Extent::SPARSE && last.pos + last.len == ext.pos => {
                        last.len += ext.len
                    }
                    Some(last) if last.pos == Extent::SPARSE && ext.pos == Extent::SPARSE => last.len += ext.len,
                    _ => out.push(ext),
                }
                total += take;
            }
            break;
        }
        if total < size {
            // Хвіст без дескрипторів читається як нулі (ECMA-167 4/12.1).
            out.push(Extent { pos: Extent::SPARSE, len: size - total });
        }
        Ok(out)
    }

    fn read_extents(&mut self, extents: &[Extent], limit: u64) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        for e in extents {
            if v.len() as u64 + e.len > limit {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "завеликий каталог"));
            }
            if e.pos == Extent::SPARSE {
                v.resize(v.len() + e.len as usize, 0);
            } else {
                v.extend(read_at(self.r, e.pos, e.len as usize)?);
            }
        }
        Ok(v)
    }
}

struct Fid {
    name: String,
    is_dir: bool,
    icb: Loc,
}

fn parse_fids(buf: &[u8]) -> Vec<Fid> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 38 <= buf.len() {
        let rec = &buf[off..];
        if tag(rec) != Some(TAG_FID) {
            break;
        }
        let chars = rec[18];
        let l_fi = rec[19] as usize;
        let l_iu = u16le(rec, 36) as usize;
        let total = (38 + l_iu + l_fi + 3) & !3;
        if off + 38 + l_iu + l_fi > buf.len() {
            break;
        }
        // 0x04 — видалений, 0x08 — посилання на батьківський каталог.
        if chars & 0x0c == 0 && l_fi > 0 {
            out.push(Fid {
                name: cs0(&rec[38 + l_iu..38 + l_iu + l_fi]),
                is_dir: chars & 0x02 != 0,
                icb: Loc { part: u16le(rec, 28), lbn: u32le(rec, 24) },
            });
        }
        off += total;
    }
    out
}

fn safe_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

/// Чи схоже на UDF: перевіряє наявність Anchor Volume Descriptor Pointer.
pub fn probe<R: Read + Seek>(r: &mut R) -> bool {
    find_anchor(r).is_some()
}

fn find_anchor<R: Read + Seek>(r: &mut R) -> Option<(u64, Vec<u8>)> {
    let end = r.seek(SeekFrom::End(0)).ok()?;
    for bs in [2048u64, 512, 4096, 1024] {
        let last = end / bs;
        for lbn in [256, last.saturating_sub(256), last.saturating_sub(1)] {
            if lbn == 0 || (lbn + 1) * bs > end {
                continue;
            }
            if let Ok(b) = read_at(r, lbn * bs, bs as usize) {
                if tag(&b) == Some(TAG_AVDP) && u32le(&b, 12) as u64 == lbn {
                    return Some((bs, b));
                }
            }
        }
    }
    None
}

pub fn read_udf<R: Read + Seek>(r: &mut R) -> Result<UdfImage, String> {
    let (bs, avdp) = find_anchor(r).ok_or("не знайдено UDF Anchor Volume Descriptor Pointer")?;
    // Основна послідовність дескрипторів тому, при невдачі — резервна.
    let mut pds: Vec<(u16, u64)> = Vec::new();
    let mut lvd: Option<Vec<u8>> = None;
    let mut pvd_id = String::new();
    for ext_off in [16usize, 24] {
        let len = u32le(&avdp, ext_off) as u64;
        let loc = u32le(&avdp, ext_off + 4) as u64;
        let count = (len / bs).clamp(1, 64);
        for i in 0..count {
            let Ok(b) = read_at(r, (loc + i) * bs, bs as usize) else { break };
            match tag(&b) {
                Some(TAG_PVD) if pvd_id.is_empty() => pvd_id = dstring(&b[24..56]),
                Some(TAG_PD) => {
                    let num = u16le(&b, 22);
                    if !pds.iter().any(|(n, _)| *n == num) {
                        pds.push((num, u32le(&b, 188) as u64));
                    }
                }
                Some(TAG_LVD) if lvd.is_none() => {
                    let mt_len = u32le(&b, 264) as usize;
                    let need = (440 + mt_len).min(64 * 1024);
                    lvd = Some(if need > b.len() { read_at(r, (loc + i) * bs, need).map_err(|e| e.to_string())? } else { b });
                }
                Some(TAG_TD) => break,
                _ => {}
            }
        }
        if lvd.is_some() && !pds.is_empty() {
            break;
        }
    }
    let lvd = lvd.ok_or("не знайдено Logical Volume Descriptor")?;
    if pds.is_empty() {
        return Err("не знайдено Partition Descriptor".into());
    }
    let lv_bs = u32le(&lvd, 212) as u64;
    if lv_bs != bs {
        return Err(format!("непідтримуваний розмір логічного блоку UDF: {lv_bs}"));
    }
    let domain = &lvd[216..248];
    let revision = (domain[1..20] == *b"*OSTA UDF Compliant").then(|| u16le(domain, 24));
    let lv_id = dstring(&lvd[84..212]);

    // Карти розділів.
    let n_maps = u32le(&lvd, 268) as usize;
    let table_end = (440 + u32le(&lvd, 264) as usize).min(lvd.len());
    let mut raw_maps: Vec<(u8, u16, Option<u32>)> = Vec::new(); // (тип, номер розділу, metadata file lbn)
    let mut off = 440;
    for _ in 0..n_maps.min(64) {
        if off + 2 > table_end {
            break;
        }
        let (t, l) = (lvd[off], lvd[off + 1] as usize);
        if l < 6 || off + l > table_end {
            break;
        }
        let m = &lvd[off..off + l];
        match t {
            1 => raw_maps.push((1, u16le(m, 4), None)),
            2 if l >= 64 => {
                let ident = &m[5..28];
                let num = u16le(m, 38);
                if ident.starts_with(b"*UDF Metadata Partition") {
                    raw_maps.push((2, num, Some(u32le(m, 40))));
                } else if ident.starts_with(b"*UDF Virtual Partition") {
                    return Err("UDF з VAT (записуваний CD-R) не підтримується".into());
                } else {
                    // Sparable — для образів читаємо як звичайний фізичний.
                    raw_maps.push((1, num, None));
                }
            }
            _ => return Err(format!("невідомий тип карти розділу UDF: {t}")),
        }
        off += l;
    }
    if raw_maps.is_empty() {
        return Err("UDF не містить карт розділів".into());
    }
    let start_of = |num: u16| pds.iter().find(|(n, _)| *n == num).map(|(_, s)| *s);
    let mut parts: Vec<PartMap> = Vec::new();
    for (t, num, _) in &raw_maps {
        let start = start_of(*num).ok_or_else(|| format!("немає Partition Descriptor для розділу {num}"))?;
        // Metadata-розділ заповнюємо після, коли фізичні вже відомі.
        parts.push(if *t == 1 { PartMap::Physical { start } } else { PartMap::Metadata { phys: 0, map: Vec::new() } });
    }
    let mut vol = Volume { r, bs, parts };
    for (i, (t, num, meta_lbn)) in raw_maps.iter().enumerate() {
        if *t != 2 {
            continue;
        }
        let phys = raw_maps
            .iter()
            .position(|(tt, n, _)| *tt == 1 && n == num)
            .ok_or("metadata-розділ без фізичного розділу")?;
        let fe = vol.file_entry(Loc { part: phys as u16, lbn: meta_lbn.unwrap_or(0) })?;
        let pstart = match vol.parts[phys] {
            PartMap::Physical { start } => start,
            PartMap::Metadata { .. } => unreachable!(),
        };
        let mut map = Vec::new();
        let mut logical = 0u64;
        for e in &fe.extents {
            if e.pos != Extent::SPARSE {
                let blocks = e.len.div_ceil(bs);
                map.push((logical, e.pos / bs - pstart, blocks));
            }
            logical += e.len.div_ceil(bs);
        }
        vol.parts[i] = PartMap::Metadata { phys, map };
    }

    // File Set Descriptor → корінь.
    let fsd_loc = Loc { part: u16le(&lvd, 248 + 8), lbn: u32le(&lvd, 248 + 4) };
    let fsd_abs = vol.resolve(fsd_loc.part, fsd_loc.lbn as u64).ok_or("некоректне посилання на File Set Descriptor")?;
    let fsd = vol.block(fsd_abs).map_err(|e| e.to_string())?;
    if tag(&fsd) != Some(TAG_FSD) {
        return Err("не знайдено File Set Descriptor".into());
    }
    let root = Loc { part: u16le(&fsd, 400 + 8), lbn: u32le(&fsd, 400 + 4) };

    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    let mut visited: HashSet<Loc> = HashSet::new();
    visited.insert(root);
    let mut stack: Vec<(String, Loc, usize)> = vec![(String::new(), root, 0)];
    while let Some((dir_path, loc, depth)) = stack.pop() {
        let fe = match vol.file_entry(loc) {
            Ok(f) => f,
            Err(e) => {
                if dir_path.is_empty() {
                    return Err(format!("кореневий каталог UDF: {e}"));
                }
                skipped.push(format!("{dir_path}/ ({e})"));
                continue;
            }
        };
        let data = match vol.read_extents(&fe.extents, MAX_DIR_BYTES) {
            Ok(d) => d,
            Err(e) => {
                skipped.push(format!("{dir_path}/ ({e})"));
                continue;
            }
        };
        for fid in parse_fids(&data) {
            if !safe_name(&fid.name) {
                skipped.push(format!("{dir_path}/{}", fid.name));
                continue;
            }
            let path = format!("{dir_path}/{}", fid.name);
            if fid.is_dir {
                if depth + 1 > MAX_DEPTH || !visited.insert(fid.icb) {
                    skipped.push(format!("{path} (цикл або завелика глибина)"));
                    continue;
                }
                let mtime = vol.file_entry(fid.icb).ok().and_then(|f| f.mtime);
                entries.push(IsoEntry { path: path.clone(), name: fid.name, is_dir: true, size: 0, mtime, extents: Vec::new() });
                stack.push((path, fid.icb, depth + 1));
            } else {
                match vol.file_entry(fid.icb) {
                    Ok(f) if f.is_regular && !f.is_dir => entries.push(IsoEntry {
                        path,
                        name: fid.name,
                        is_dir: false,
                        size: f.size,
                        mtime: f.mtime,
                        extents: f.extents,
                    }),
                    Ok(_) => skipped.push(format!("{path} (спеціальний файл)")),
                    Err(e) => skipped.push(format!("{path} ({e})")),
                }
            }
            if entries.len() > MAX_ENTRIES {
                return Err("образ містить забагато записів".into());
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.dedup_by(|a, b| a.path == b.path);
    Ok(UdfImage {
        volume_id: if pvd_id.is_empty() { lv_id } else { pvd_id },
        revision,
        block_size: bs,
        entries,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_cs0_names() {
        assert_eq!(cs0(&[8, b'a', b'b']), "ab");
        // UTF-16BE: «Привіт» і символ поза BMP (сурогатна пара).
        let mut b = vec![16u8];
        for u in "Привіт 😀".encode_utf16() {
            b.extend(u.to_be_bytes());
        }
        assert_eq!(cs0(&b), "Привіт 😀");
        assert_eq!(cs0(&[]), "");
        let mut d = vec![0u8; 32];
        d[0] = 8;
        d[1..5].copy_from_slice(b"WIN_");
        d[31] = 5;
        assert_eq!(dstring(&d), "WIN_");
    }

    #[test]
    fn decodes_timestamps() {
        // 2024-04-23 11:29:00, тип 1, UTC+2 (120 хв).
        let mut t = [0u8; 12];
        t[0..2].copy_from_slice(&(0x1000u16 | 120).to_le_bytes());
        t[2..4].copy_from_slice(&2024u16.to_le_bytes());
        t[4..9].copy_from_slice(&[4, 23, 11, 29, 0]);
        let utc = days_from_civil(2024, 4, 23) * 86400 + 9 * 3600 + 29 * 60;
        assert_eq!(timestamp(&t), Some(utc));
        t[4] = 13;
        assert_eq!(timestamp(&t), None);
    }

    #[test]
    fn tag_checksum() {
        let mut b = [0u8; 16];
        b[0] = 2;
        b[12] = 0;
        let sum = b.iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |a, (_, &x)| a.wrapping_add(x));
        b[4] = sum;
        assert_eq!(tag(&b), Some(2));
        b[4] ^= 1;
        assert_eq!(tag(&b), None);
    }

    #[test]
    fn rejects_non_udf() {
        let mut c = io::Cursor::new(vec![0u8; 1024 * 1024]);
        assert!(read_udf(&mut c).is_err());
        assert!(!probe(&mut c));
    }
}
