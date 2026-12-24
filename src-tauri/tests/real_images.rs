//! Перевірка на справжніх образах (вимкнена за замовчуванням):
//!   MEGAISO_REAL_ISOS="/шлях/a.iso;/шлях/b.iso" MEGAISO_WORK=/тимчасовий/каталог \
//!   cargo test --release --test real_images -- --ignored --nocapture
//! Для кожного образу: нативне відкриття → звірка списку файлів з 7-Zip (для UDF) →
//! перезбірка без змін (формат обирається як у застосунку) → повторне відкриття →
//! порівняння дерева, El Torito та SHA-256 кожного файлу.
//! MEGAISO_KEEP=1 — не видаляти зібрані образи (для тесту завантаження в QEMU).

use megaiso_lib::domain::bootspec;
use megaiso_lib::domain::hashing::{self, Algos};
use megaiso_lib::domain::iso9660;
use megaiso_lib::domain::plan::{self, BuildOptions, IsoFormat};
use megaiso_lib::domain::session::{BaseEntry, Session};
use megaiso_lib::image::{self, ImageKind, OpenedImage};
use megaiso_lib::jobs::{self, BuildJob};
use megaiso_lib::tasks::PlainCtx;
use megaiso_lib::tools::{self, Tool};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

fn tree(img: &OpenedImage) -> BTreeMap<String, (bool, u64)> {
    img.entries.iter().map(|e| (e.path.clone(), (e.is_dir, e.size))).collect()
}

fn file_hashes(img: &OpenedImage) -> BTreeMap<String, String> {
    let mut r = BufReader::with_capacity(1 << 20, File::open(&img.path).unwrap());
    let mut out = BTreeMap::new();
    for e in img.entries.iter().filter(|e| !e.is_dir) {
        struct W(sha2::Sha256);
        impl std::io::Write for W {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                sha2::Digest::update(&mut self.0, b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut w = W(<sha2::Sha256 as sha2::Digest>::new());
        iso9660::copy_extents(&mut r, &e.extents, &mut w, |_| true).unwrap_or_else(|err| panic!("{}: {err}", e.path));
        out.insert(e.path.clone(), hex::encode(sha2::Digest::finalize(w.0)));
    }
    out
}

fn seven_zip_tree(path: &Path) -> Option<BTreeMap<String, (bool, u64)>> {
    let exe = tools::find(Tool::SevenZip)?;
    let out = std::process::Command::new(exe).env("LC_ALL", "C.UTF-8").args(["l", "-slt", "--"]).arg(path).output().ok()?;
    let (_, entries) = image::parse_7z_slt(&String::from_utf8_lossy(&out.stdout));
    Some(entries.iter().map(|e| (e.path.clone(), (e.is_dir, e.size))).collect())
}

#[test]
#[ignore]
fn real_images_roundtrip() {
    let Ok(list) = std::env::var("MEGAISO_REAL_ISOS") else {
        eprintln!("MEGAISO_REAL_ISOS не задано");
        return;
    };
    let work = PathBuf::from(std::env::var("MEGAISO_WORK").expect("MEGAISO_WORK"));
    std::fs::create_dir_all(&work).unwrap();
    let keep = std::env::var("MEGAISO_KEEP").is_ok();
    let mut report = Vec::new();
    for src in list.split(';').filter(|s| !s.trim().is_empty()) {
        let src = PathBuf::from(src.trim());
        let name = src.file_stem().unwrap().to_string_lossy().into_owned();
        eprintln!("\n=== {}", src.display());
        let t = Instant::now();
        let img = image::open_image(&src).unwrap_or_else(|e| panic!("{}: {}", src.display(), e.message));
        let info = img.iso.clone().unwrap_or_default();
        eprintln!(
            "відкрито за {:?}: {:?}, {} файлів, мітка «{}», El Torito: {}, UDF: {}, імена: {}",
            t.elapsed(),
            img.kind,
            img.file_count(),
            img.label(),
            info.has_el_torito,
            info.has_udf,
            info.names_from
        );
        for w in &img.warnings {
            eprintln!("  попередження: {w}");
        }

        // Звірка нативного UDF з 7-Zip (7-Zip для таких образів теж читає UDF).
        if matches!(img.kind, ImageKind::Udf(_)) {
            if let Some(z) = seven_zip_tree(&src) {
                let ours = tree(&img);
                let only_ours: Vec<_> = ours.iter().filter(|(k, v)| z.get(*k) != Some(v)).take(5).collect();
                let only_7z: Vec<_> = z.iter().filter(|(k, v)| ours.get(*k) != Some(v)).take(5).collect();
                assert!(only_ours.is_empty() && only_7z.is_empty(), "розбіжність з 7-Zip:\n наш: {only_ours:?}\n 7z: {only_7z:?}");
                eprintln!("  збігається з 7-Zip: {} записів", ours.len());
            }
        }

        let img = Arc::new(img);
        let entries: Vec<BaseEntry> =
            img.entries.iter().map(|e| BaseEntry { path: e.path.clone(), is_dir: e.is_dir, size: e.size, mtime: e.mtime }).collect();
        let s = Session::from_base(&img.label(), &entries);
        let live: Vec<String> = s.live_paths().into_keys().collect();
        let format = plan::resolve_format(IsoFormat::Auto, img.is_udf(), true, bootspec::looks_like_windows(&live), s.largest_file());
        let boot = bootspec::choose(bootspec::detect(&live, false), Some(megaiso_lib::commands::catalog_boot(&img, &live)));
        let format = match std::env::var("MEGAISO_FORCE").as_deref() {
            Ok("udf") => IsoFormat::Udf,
            Ok("iso") => IsoFormat::Iso,
            _ => format,
        };
        let out = work.join(format!("{name}-rebuilt.iso"));
        let mut opts = BuildOptions::new(out.display().to_string(), img.label());
        opts.format = format;
        let job = BuildJob { opts, base: Some(img.clone()), ops: s.edit_ops(), estimated: 0, format, boot: boot.clone() };
        let t = Instant::now();
        let ctx = PlainCtx { echo: true, ..Default::default() };
        let res = jobs::run_build(&ctx, job).unwrap_or_else(|e| panic!("збірка {}: {} {:?}", src.display(), e.message, e.hint));
        eprintln!("  зібрано за {:?}: {} ({}), boot: {}", t.elapsed(), res["tool"], res["format"], boot.describe());

        let img2 = image::open_image(&out).unwrap();
        let (a, mut b) = (tree(&img), tree(&img2));
        // Приховані образи завантаження, витягнуті у файли (у UDF-дереві genisoimage їх не приховує).
        b.retain(|k, _| !k.starts_with(&format!("/{}", image::HIDDEN_BOOT_DIR)));
        let missing: Vec<_> = a.iter().filter(|(k, v)| b.get(*k) != Some(v)).take(10).collect();
        let extra: Vec<_> = b.iter().filter(|(k, v)| a.get(*k) != Some(v)).take(10).collect();
        assert!(missing.is_empty() && extra.is_empty(), "дерево змінилось:\n зникло/змінилось: {missing:?}\n нове: {extra:?}");
        if info.has_el_torito {
            assert!(img2.iso.as_ref().is_some_and(|i| i.has_el_torito), "{}: втрачено El Torito", src.display());
        }
        // Вміст образів завантаження (у т.ч. прихованих) має збігтися за платформою.
        let read_at = |path: &Path, pos: u64, len: u64| {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = File::open(path).unwrap();
            f.seek(SeekFrom::Start(pos)).unwrap();
            let mut v = Vec::new();
            f.take(len).read_to_end(&mut v).unwrap();
            v
        };
        let (bf1, bf2) = (img.boot_files(), img2.boot_files());
        for o in bf1.iter().filter(|o| !o.info_table) {
            let len = o.hidden.map(|h| h.len).or_else(|| img.find(&o.path).map(|e| e.size)).unwrap_or(0);
            let Some(n) = bf2.iter().find(|n| n.entry.platform == o.entry.platform) else {
                panic!("{}: немає запису El Torito для платформи {:#x}", src.display(), o.entry.platform)
            };
            let a1 = read_at(&img.path, o.entry.lba as u64 * 2048, len);
            let a2 = read_at(&img2.path, n.entry.lba as u64 * 2048, len);
            assert!(a1 == a2, "{}: образ завантаження {:#x} ({}) відрізняється", src.display(), o.entry.platform, o.path);
            eprintln!("  образ завантаження {:#x} {} ({} Б) збігається", o.entry.platform, o.path, len);
        }
        let t = Instant::now();
        let (ha, hb) = (file_hashes(&img), file_hashes(&img2));
        // Каталог El Torito і BIOS-образи з boot-info-table містять LBA — їх законно переписує утиліта збірки.
        let patched = |p: &str| {
            let l = p.to_lowercase();
            l.ends_with("/boot.cat")
                || l.ends_with("/boot.catalog")
                || boot.bios.as_ref().is_some_and(|b| b.info_table && l.trim_start_matches('/') == b.image.to_lowercase())
        };
        let differ: Vec<_> = ha.iter().filter(|(k, v)| hb.get(*k) != Some(v)).map(|(k, _)| k.clone()).collect();
        let unexpected: Vec<_> = differ.iter().filter(|k| !patched(k)).take(10).collect();
        assert!(unexpected.is_empty(), "вміст файлів відрізняється: {unexpected:?}");
        if !differ.is_empty() {
            eprintln!("  оновлено завантажувачем (очікувано): {differ:?}");
        }
        let whole = hashing::hash_reader(File::open(&out).unwrap(), Algos { sha256: true, md5: false }, |_| true).unwrap().sha256.unwrap();
        assert_eq!(res["sha256"], whole.as_str());
        eprintln!("  SHA-256 {} файлів збігаються ({:?}); образ {}", ha.len(), t.elapsed(), whole);
        report.push(format!("{name}: {:?} → {} ({}), {} файлів, boot {}", img.kind, res["format"], res["tool"], ha.len(), boot.describe()));
        if !keep {
            let _ = std::fs::remove_file(&out);
            let _ = std::fs::remove_file(format!("{}.sha256", out.display()));
        }
    }
    eprintln!("\nПІДСУМОК:\n{}", report.join("\n"));
}
