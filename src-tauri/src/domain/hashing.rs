//! Потокове обчислення SHA-256 / MD5 за один прохід і розбір файлів контрольних сум.

use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::Path;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Algos {
    pub sha256: bool,
    pub md5: bool,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Digests {
    pub sha256: Option<String>,
    pub md5: Option<String>,
}

/// Читає `r` до кінця, повідомляючи кількість прочитаних байтів; `on_chunk` повертає false для скасування.
pub fn hash_reader<R: Read>(mut r: R, algos: Algos, mut on_chunk: impl FnMut(u64) -> bool) -> io::Result<Digests> {
    let mut sha = algos.sha256.then(Sha256::new);
    let mut md = algos.md5.then(Md5::new);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if let Some(h) = sha.as_mut() {
            h.update(&buf[..n]);
        }
        if let Some(h) = md.as_mut() {
            h.update(&buf[..n]);
        }
        if !on_chunk(n as u64) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "скасовано"));
        }
    }
    Ok(Digests { sha256: sha.map(|h| hex::encode(h.finalize())), md5: md.map(|h| hex::encode(h.finalize())) })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Algo {
    Sha256,
    Md5,
}

/// Нормалізує очікуваний хеш, введений користувачем: приймає «hex», «hex  file», «SHA256 (file) = hex».
pub fn parse_expected(text: &str) -> Option<(Algo, String)> {
    let t = text.trim();
    let candidate = if let Some(i) = t.rfind('=') { t[i + 1..].trim() } else { t.split_whitespace().next().unwrap_or("") };
    let hex: String = candidate.trim_start_matches('\\').to_ascii_lowercase();
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        64 => Some((Algo::Sha256, hex)),
        32 => Some((Algo::Md5, hex)),
        _ => None,
    }
}

/// Шукає хеш для `file_name` у тексті формату `sha256sum`/`md5sum` або BSD-формату.
pub fn find_in_sums(text: &str, file_name: &str) -> Option<(Algo, String)> {
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        // BSD: "SHA256 (file.iso) = abc…"
        if let (Some(a), Some(b)) = (l.find('('), l.rfind(')')) {
            if a < b && l[a + 1..b] == *file_name {
                if let Some(r) = parse_expected(l) {
                    return Some(r);
                }
            }
        }
        // GNU: "abc…  file.iso" або "abc… *file.iso"
        let mut parts = l.splitn(2, char::is_whitespace);
        let (Some(h), Some(name)) = (parts.next(), parts.next()) else { continue };
        let name = name.trim().trim_start_matches('*').trim_start_matches("./");
        if name == file_name || name.rsplit(['/', '\\']).next() == Some(file_name) {
            if let Some(r) = parse_expected(h) {
                return Some(r);
            }
        }
    }
    None
}

/// Знаходить очікуваний хеш у файлах поруч: `<file>.sha256`, `<file>.md5`, `SHA256SUMS`, `MD5SUMS`…
pub fn find_sidecar(file: &Path) -> Option<(Algo, String, String)> {
    let dir = file.parent()?;
    let name = file.file_name()?.to_string_lossy().into_owned();
    let candidates = [
        format!("{name}.sha256"),
        format!("{name}.sha256sum"),
        format!("{name}.md5"),
        "SHA256SUMS".to_string(),
        "sha256sum.txt".to_string(),
        "SHA256SUMS.txt".to_string(),
        "MD5SUMS".to_string(),
        "md5sum.txt".to_string(),
    ];
    for c in candidates {
        let p = dir.join(&c);
        let Ok(meta) = std::fs::metadata(&p) else { continue };
        if meta.len() > 4 * 1024 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let hit = find_in_sums(&text, &name).or_else(|| {
            // Файл «<name>.sha256» може містити лише сам хеш.
            if c.starts_with(&name) {
                parse_expected(&text)
            } else {
                None
            }
        });
        if let Some((a, h)) = hit {
            return Some((a, h, c));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        let d = hash_reader(&b"abc"[..], Algos { sha256: true, md5: true }, |_| true).unwrap();
        assert_eq!(d.sha256.unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(d.md5.unwrap(), "900150983cd24fb0d6963f7d28e17f72");
        let only = hash_reader(&b""[..], Algos { sha256: false, md5: true }, |_| true).unwrap();
        assert!(only.sha256.is_none());
        assert_eq!(only.md5.unwrap(), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn cancel_stops_hashing() {
        let data = vec![0u8; 3 << 20];
        let err = hash_reader(&data[..], Algos { sha256: true, md5: false }, |_| false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn parses_expected_formats() {
        let h = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        assert_eq!(parse_expected(h).unwrap(), (Algo::Sha256, h.to_lowercase()));
        assert_eq!(parse_expected(&format!("{h}  ubuntu.iso")).unwrap().0, Algo::Sha256);
        assert_eq!(parse_expected("MD5 (x.iso) = 900150983cd24fb0d6963f7d28e17f72").unwrap().0, Algo::Md5);
        assert!(parse_expected("xyz").is_none());
        assert!(parse_expected("abcd").is_none());
    }

    #[test]
    fn finds_in_sums_file() {
        let text = "# comment\n1111111111111111111111111111111111111111111111111111111111111111 *other.iso\nba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  ./ubuntu.iso\nSHA256 (bsd.iso) = 2222222222222222222222222222222222222222222222222222222222222222\n";
        assert_eq!(find_in_sums(text, "ubuntu.iso").unwrap().1, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(find_in_sums(text, "bsd.iso").unwrap().1, "2".repeat(64));
        assert!(find_in_sums(text, "missing.iso").is_none());
    }

    #[test]
    fn sidecar_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let iso = dir.path().join("a.iso");
        std::fs::write(&iso, b"x").unwrap();
        std::fs::write(dir.path().join("a.iso.md5"), "900150983cd24fb0d6963f7d28e17f72\n").unwrap();
        let (algo, hash, src) = find_sidecar(&iso).unwrap();
        assert_eq!(algo, Algo::Md5);
        assert_eq!(hash, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(src, "a.iso.md5");
    }
}
