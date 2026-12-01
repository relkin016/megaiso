//! Порівняння двох образів: що додалося, зникло, змінилося.

use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct FileSig {
    pub is_dir: bool,
    pub size: u64,
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Added,
    Removed,
    Changed,
    Retyped,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiffItem {
    pub path: String,
    pub change: Change,
    pub is_dir: bool,
    pub size_a: Option<u64>,
    pub size_b: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiffSummary {
    pub items: Vec<DiffItem>,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub unchanged: usize,
    /// Кількість файлів з однаковим розміром, вміст яких порівнювався за хешем.
    pub hashed: usize,
}

/// Порівнює два списки. Вкладені елементи доданих/видалених каталогів не дублюються —
/// показується лише верхній каталог з кількістю файлів у деталях.
pub fn diff(a: &BTreeMap<String, FileSig>, b: &BTreeMap<String, FileSig>) -> DiffSummary {
    let mut s = DiffSummary::default();
    let covered = |path: &str, roots: &[String]| roots.iter().any(|r| path.starts_with(&format!("{r}/")));
    let mut removed_dirs: Vec<String> = Vec::new();
    let mut added_dirs: Vec<String> = Vec::new();

    let count_under = |m: &BTreeMap<String, FileSig>, dir: &str| -> (usize, u64) {
        let prefix = format!("{dir}/");
        m.range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter(|(_, v)| !v.is_dir)
            .fold((0, 0), |(n, sz), (_, v)| (n + 1, sz + v.size))
    };

    for (path, sa) in a {
        match b.get(path) {
            None => {
                s.removed += 1;
                if covered(path, &removed_dirs) {
                    continue;
                }
                let detail = if sa.is_dir {
                    removed_dirs.push(path.clone());
                    let (n, sz) = count_under(a, path);
                    format!("каталог: {n} файлів, {sz} байт")
                } else {
                    String::new()
                };
                s.items.push(DiffItem {
                    path: path.clone(),
                    change: Change::Removed,
                    is_dir: sa.is_dir,
                    size_a: Some(sa.size),
                    size_b: None,
                    detail,
                });
            }
            Some(sb) if sa.is_dir != sb.is_dir => {
                s.changed += 1;
                s.items.push(DiffItem {
                    path: path.clone(),
                    change: Change::Retyped,
                    is_dir: sb.is_dir,
                    size_a: Some(sa.size),
                    size_b: Some(sb.size),
                    detail: if sb.is_dir { "файл → каталог".into() } else { "каталог → файл".into() },
                });
            }
            Some(sb) if sa.is_dir => {
                let _ = sb;
                s.unchanged += 1;
            }
            Some(sb) => {
                let hashed = sa.hash.is_some() && sb.hash.is_some();
                if hashed && sa.size == sb.size {
                    s.hashed += 1;
                }
                let differs = sa.size != sb.size || (hashed && sa.hash != sb.hash);
                if differs {
                    s.changed += 1;
                    let detail = if sa.size != sb.size {
                        let d = sb.size as i128 - sa.size as i128;
                        format!("розмір {}{d} байт", if d > 0 { "+" } else { "" })
                    } else {
                        "вміст відрізняється (SHA-256)".into()
                    };
                    s.items.push(DiffItem {
                        path: path.clone(),
                        change: Change::Changed,
                        is_dir: false,
                        size_a: Some(sa.size),
                        size_b: Some(sb.size),
                        detail,
                    });
                } else {
                    s.unchanged += 1;
                }
            }
        }
    }
    for (path, sb) in b {
        if a.contains_key(path) {
            continue;
        }
        s.added += 1;
        if covered(path, &added_dirs) {
            continue;
        }
        let detail = if sb.is_dir {
            added_dirs.push(path.clone());
            let (n, sz) = count_under(b, path);
            format!("каталог: {n} файлів, {sz} байт")
        } else {
            String::new()
        };
        s.items.push(DiffItem {
            path: path.clone(),
            change: Change::Added,
            is_dir: sb.is_dir,
            size_a: None,
            size_b: Some(sb.size),
            detail,
        });
    }
    s.items.sort_by(|x, y| x.path.cmp(&y.path));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(items: &[(&str, bool, u64, Option<&str>)]) -> BTreeMap<String, FileSig> {
        items
            .iter()
            .map(|(p, d, s, h)| (p.to_string(), FileSig { is_dir: *d, size: *s, hash: h.map(str::to_string) }))
            .collect()
    }

    #[test]
    fn detects_all_kinds_of_changes() {
        let a = m(&[
            ("/same", false, 10, None),
            ("/grown", false, 10, None),
            ("/content", false, 5, Some("aa")),
            ("/gone", true, 0, None),
            ("/gone/x", false, 3, None),
            ("/gone/y", false, 4, None),
            ("/flip", false, 1, None),
        ]);
        let b = m(&[
            ("/same", false, 10, None),
            ("/grown", false, 15, None),
            ("/content", false, 5, Some("bb")),
            ("/new", false, 7, None),
            ("/flip", true, 0, None),
        ]);
        let d = diff(&a, &b);
        assert_eq!((d.added, d.removed, d.changed, d.unchanged), (1, 3, 3, 1));
        assert_eq!(d.hashed, 1);
        let gone: Vec<_> = d.items.iter().filter(|i| i.path.starts_with("/gone")).collect();
        assert_eq!(gone.len(), 1, "вкладені елементи видаленого каталогу згорнуті");
        assert_eq!(gone[0].detail, "каталог: 2 файлів, 7 байт");
        let grown = d.items.iter().find(|i| i.path == "/grown").unwrap();
        assert_eq!(grown.detail, "розмір +5 байт");
        assert_eq!(d.items.iter().find(|i| i.path == "/flip").unwrap().change, Change::Retyped);
    }

    #[test]
    fn identical_is_empty() {
        let a = m(&[("/x", false, 1, Some("h")), ("/d", true, 0, None)]);
        let d = diff(&a, &a.clone());
        assert!(d.items.is_empty());
        assert_eq!(d.unchanged, 2);
    }
}
