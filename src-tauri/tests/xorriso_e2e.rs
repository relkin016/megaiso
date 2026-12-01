//! Наскрізний тест зі справжнім xorriso: створення ISO → читання нативним парсером →
//! редагування сесії → перезбірка тими самими аргументами, що й у застосунку → перевірка.
//! Пропускається, якщо xorriso не встановлено.

use isoforge_lib::domain::compare;
use isoforge_lib::domain::grub;
use isoforge_lib::domain::plan::BuildOptions;
use isoforge_lib::domain::session::{BaseEntry, Session, ROOT};
use isoforge_lib::image::{self, ImageKind};
use isoforge_lib::jobs::xorriso_args;
use isoforge_lib::tools::{self, Tool};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn xorriso() -> Option<std::path::PathBuf> {
    tools::find(Tool::Xorriso)
}

fn run(args: Vec<std::ffi::OsString>) {
    let out = Command::new(xorriso().unwrap()).args(&args).output().unwrap();
    assert!(out.status.success(), "xorriso failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn sig_map(path: &Path) -> BTreeMap<String, compare::FileSig> {
    image::open_image(path)
        .unwrap()
        .entries
        .iter()
        .map(|e| (e.path.clone(), compare::FileSig { is_dir: e.is_dir, size: e.size, hash: None }))
        .collect()
}

#[test]
fn create_open_edit_rebuild_roundtrip() {
    if xorriso().is_none() {
        eprintln!("xorriso не знайдено — тест пропущено");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir_all(src.join("casper")).unwrap();
    std::fs::create_dir_all(src.join("deep/a/b/c/d/e/f/g/h/i")).unwrap();
    std::fs::write(src.join("casper/vmlinuz"), vec![1u8; 70_000]).unwrap();
    std::fs::write(src.join("casper/initrd"), vec![2u8; 30_000]).unwrap();
    std::fs::write(src.join("Довге ім'я файлу з пробілами.txt"), "unicode ok").unwrap();
    std::fs::write(src.join("deep/a/b/c/d/e/f/g/h/i/leaf.txt"), "deep").unwrap();
    std::fs::write(src.join("weird[*?].txt"), "pattern chars").unwrap();
    std::fs::write(src.join("README"), "readme").unwrap();

    // 1. Новий ISO з нуля через сесію (як «Новий ISO» + перетягування).
    let mut s = Session::new_empty("TEST_ISO");
    let entries: Vec<_> = std::fs::read_dir(&src).unwrap().map(|e| e.unwrap().path()).collect();
    let warnings = s.add_host_paths(ROOT, &entries).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let iso1 = tmp.path().join("one.iso");
    let opts = BuildOptions { output: iso1.display().to_string(), volume_id: "TEST_ISO".into(), keep_boot: true };
    run(xorriso_args(None, None, &iso1, &opts, None, &s.edit_ops()));

    // 2. Нативне читання: Rock Ridge імена, глибокі каталоги, вміст.
    let img = image::open_image(&iso1).unwrap();
    assert_eq!(img.kind, ImageKind::Iso9660);
    let info = img.iso.clone().unwrap();
    assert_eq!(info.volume_id, "TEST_ISO");
    assert!(info.has_rock_ridge);
    assert!(info.uuid.is_some());
    let paths = img.paths();
    for p in [
        "/casper/vmlinuz",
        "/casper/initrd",
        "/Довге ім'я файлу з пробілами.txt",
        "/deep/a/b/c/d/e/f/g/h/i/leaf.txt",
        "/weird[*?].txt",
        "/README",
    ] {
        assert!(paths.contains(&p.to_string()), "немає {p} у {paths:?}");
    }
    assert_eq!(img.find("/casper/vmlinuz").unwrap().size, 70_000);
    let det = grub::detect(&paths, &info.volume_id);
    assert_eq!(det.family, grub::Family::Casper);

    let out = tmp.path().join("x");
    let cancel = AtomicBool::new(false);
    image::extract(&img, "/", &out, false, &cancel, &mut |_, _| true).unwrap();
    assert_eq!(std::fs::read_to_string(out.join("deep/a/b/c/d/e/f/g/h/i/leaf.txt")).unwrap(), "deep");
    assert_eq!(std::fs::read(out.join("casper/vmlinuz")).unwrap(), vec![1u8; 70_000]);

    // 3. Редагування: видалення, перейменування, заміна, додавання, нова папка.
    let base: Vec<BaseEntry> = img
        .entries
        .iter()
        .map(|e| BaseEntry { path: e.path.clone(), is_dir: e.is_dir, size: e.size, mtime: e.mtime })
        .collect();
    let mut s2 = Session::from_base(&img.label(), &base);
    let find = |s: &Session, name: &str| s.list(ROOT).unwrap().into_iter().find(|v| v.name == name).unwrap().id;
    let readme = find(&s2, "README");
    let weird = find(&s2, "weird[*?].txt");
    let casper = find(&s2, "casper");
    s2.delete(&[readme]).unwrap();
    s2.rename(weird, "renamed*.txt").unwrap();
    s2.rename(casper, "live").unwrap();
    let newk = tmp.path().join("vmlinuz");
    std::fs::write(&newk, vec![9u8; 1234]).unwrap();
    let live = find(&s2, "live");
    s2.add_host_paths(live, std::slice::from_ref(&newk)).unwrap();
    let docs = s2.mkdir(ROOT, "docs").unwrap();
    let extra = tmp.path().join("notes.md");
    std::fs::write(&extra, "# notes").unwrap();
    s2.add_host_paths(docs, std::slice::from_ref(&extra)).unwrap();

    let iso2 = tmp.path().join("two.iso");
    let opts2 = BuildOptions { output: iso2.display().to_string(), volume_id: "EDITED".into(), keep_boot: true };
    run(xorriso_args(Some(&iso1), None, &iso2, &opts2, Some("keep"), &s2.edit_ops()));

    let img2 = image::open_image(&iso2).unwrap();
    assert_eq!(img2.label(), "EDITED");
    let p2 = img2.paths();
    assert!(!p2.contains(&"/README".to_string()));
    assert!(p2.contains(&"/renamed*.txt".to_string()), "{p2:?}");
    assert!(!p2.contains(&"/casper".to_string()));
    assert_eq!(img2.find("/live/vmlinuz").unwrap().size, 1234);
    assert_eq!(img2.find("/live/initrd").unwrap().size, 30_000);
    assert!(p2.contains(&"/docs/notes.md".to_string()));
    assert!(p2.contains(&"/deep/a/b/c/d/e/f/g/h/i/leaf.txt".to_string()));

    // 4. Порівняння образів.
    let d = compare::diff(&sig_map(&iso1), &sig_map(&iso2));
    assert!(d.removed >= 3, "README, casper, weird: {d:?}");
    assert!(d.added >= 4, "live, renamed, docs: {d:?}");
}
