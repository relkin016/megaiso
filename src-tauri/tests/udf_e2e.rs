//! Наскрізний тест UDF: genisoimage (як у застосунку) → нативний читач UDF → редагування сесії →
//! перезбірка через jobs::run_build (UDF і ISO 9660) → перевірка вмісту, Unicode-імен, El Torito та SHA-256.
//! Пропускається, якщо genisoimage / xorriso не встановлено.

use megaiso_lib::domain::bootspec;
use megaiso_lib::domain::hashing::{self, Algos};
use megaiso_lib::domain::plan::{BuildOptions, IsoFormat};
use megaiso_lib::domain::session::{BaseEntry, Session, ROOT};
use megaiso_lib::domain::udf;
use megaiso_lib::image::{self, ImageKind, OpenedImage};
use megaiso_lib::jobs::{self, BuildJob};
use megaiso_lib::tasks::PlainCtx;
use megaiso_lib::tools::{self, Tool};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const UNICODE_NAMES: &[&str] = &["Привіт світ.txt", "日本語のファイル.txt", "Ελληνικά", "emoji 😀 файл.txt"];

fn session_of(img: &OpenedImage) -> Session {
    let entries: Vec<BaseEntry> =
        img.entries.iter().map(|e| BaseEntry { path: e.path.clone(), is_dir: e.is_dir, size: e.size, mtime: e.mtime }).collect();
    Session::from_base(&img.label(), &entries)
}

fn id_of(s: &Session, path: &str) -> u64 {
    let mut id = ROOT;
    for c in path.split('/').filter(|c| !c.is_empty()) {
        id = s.list(id).unwrap().into_iter().find(|n| n.name == c).unwrap_or_else(|| panic!("{path}: немає {c}")).id;
    }
    id
}

fn read_file(img: &OpenedImage, path: &str) -> Vec<u8> {
    let e = img.find(path).unwrap_or_else(|| panic!("{path} відсутній"));
    let mut r = BufReader::new(File::open(&img.path).unwrap());
    let mut out = Vec::new();
    megaiso_lib::domain::iso9660::copy_extents(&mut r, &e.extents, &mut out, |_| true).unwrap();
    out
}

fn build(base: Option<Arc<OpenedImage>>, s: &Session, out: &Path, format: IsoFormat, vol: &str) -> serde_json::Value {
    let mut opts = BuildOptions::new(out.display().to_string(), vol);
    opts.format = format;
    let live: Vec<String> = s.live_paths().into_keys().collect();
    let job = BuildJob { opts, base, ops: s.edit_ops(), estimated: 0, format, boot: bootspec::detect(&live, false) };
    let ctx = PlainCtx { echo: true, ..Default::default() };
    jobs::run_build(&ctx, job).unwrap_or_else(|e| panic!("збірка: {} {:?}", e.message, e.hint))
}

#[test]
fn udf_build_read_edit_rebuild() {
    if tools::find(Tool::Genisoimage).is_none() {
        eprintln!("genisoimage не знайдено — тест пропущено");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    for d in ["boot", "efi/microsoft/boot", "sources", "deep/a/b/c/d/e/f/g/h/i"] {
        std::fs::create_dir_all(src.join(d)).unwrap();
    }
    std::fs::write(src.join("boot/etfsboot.com"), vec![0x90u8; 4096]).unwrap();
    std::fs::write(src.join("efi/microsoft/boot/efisys.bin"), vec![0u8; 1440 * 1024]).unwrap();
    let wim: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(src.join("sources/install.wim"), &wim).unwrap();
    std::fs::write(src.join("deep/a/b/c/d/e/f/g/h/i/leaf.txt"), "deep").unwrap();
    std::fs::write(src.join("empty.txt"), "").unwrap();
    for n in UNICODE_NAMES {
        if n.ends_with(".txt") {
            std::fs::write(src.join(n), n.as_bytes()).unwrap();
        } else {
            std::fs::create_dir_all(src.join(n).join("підтека")).unwrap();
            std::fs::write(src.join(n).join("підтека/файл.txt"), "x").unwrap();
        }
    }

    // 1. Новий образ із сесії → UDF (Windows-подібний вміст обирає UDF автоматично).
    let mut s = Session::new_empty("WIN_ESD");
    let entries: Vec<_> = std::fs::read_dir(&src).unwrap().map(|e| e.unwrap().path()).collect();
    s.add_host_paths(ROOT, &entries).unwrap();
    let live: Vec<String> = s.live_paths().into_keys().collect();
    assert!(bootspec::looks_like_windows(&live));
    let iso1 = tmp.path().join("one.iso");
    let r1 = build(None, &s, &iso1, IsoFormat::Udf, "WIN_ESD");
    assert_eq!(r1["format"], "udf");
    // SHA-256 у результаті та у .sha256 поруч — збігаються з реальним.
    let real = hashing::hash_reader(File::open(&iso1).unwrap(), Algos { sha256: true, md5: false }, |_| true).unwrap().sha256.unwrap();
    assert_eq!(r1["sha256"], real.as_str());
    let side = std::fs::read_to_string(format!("{}.sha256", iso1.display())).unwrap();
    assert_eq!(side, format!("{real}  one.iso\n"));

    // 2. Нативний читач UDF.
    let u = udf::read_udf(&mut BufReader::new(File::open(&iso1).unwrap())).unwrap();
    assert!(u.revision.is_some(), "domain id");
    assert!(u.skipped.is_empty(), "{:?}", u.skipped);

    // xorriso (ISO 9660 + Joliet UTF-16 + Rock Ridge) зберігає й емодзі.
    if tools::find(Tool::Xorriso).is_some() {
        let isox = tmp.path().join("x.iso");
        build(None, &s, &isox, IsoFormat::Iso, "XORR");
        let ix = image::open_image(&isox).unwrap();
        assert!(ix.find("/emoji 😀 файл.txt").is_some(), "{:?}", ix.paths());
    }
    let img = image::open_image(&iso1).unwrap();
    assert!(matches!(img.kind, ImageKind::Udf(_)), "{:?}", img.kind);
    let iso = img.iso.clone().unwrap();
    assert!(iso.has_udf && iso.has_el_torito);
    assert_eq!(img.label(), "WIN_ESD");
    for n in UNICODE_NAMES {
        // Символи поза BMP genisoimage не підтримує — застосунок замінює їх на «_», решта імені ціла.
        let n = jobs::bmp_safe(n);
        assert!(img.find(&format!("/{n}")).is_some(), "Unicode-ім'я {n} втрачено: {:?}", img.paths());
    }
    assert!(img.find("/boot.catalog").is_none(), "каталог завантаження прихований");
    assert_eq!(read_file(&img, "/sources/install.wim"), wim);
    assert_eq!(read_file(&img, "/Привіт світ.txt"), "Привіт світ.txt".as_bytes());
    assert_eq!(read_file(&img, "/emoji _ файл.txt"), "emoji 😀 файл.txt".as_bytes());
    assert_eq!(read_file(&img, "/deep/a/b/c/d/e/f/g/h/i/leaf.txt"), b"deep");
    assert_eq!(img.find("/empty.txt").unwrap().size, 0);
    assert_eq!(read_file(&img, "/Ελληνικά/підтека/файл.txt"), b"x");

    // Розпакування всього дерева (нативно, без 7-Zip).
    let out = tmp.path().join("unpacked");
    image::extract(&img, "/", &out, false, &AtomicBool::new(false), &mut |_, _| true).unwrap();
    assert_eq!(std::fs::read(out.join("sources/install.wim")).unwrap(), wim);
    assert!(out.join("日本語のファイル.txt").is_file());

    // 3. Редагування: видалення, перейменування в Unicode, заміна install.wim на install.esd, нова тека.
    let img = Arc::new(img);
    let mut s2 = session_of(&img);
    s2.delete(&[id_of(&s2, "/empty.txt")]).unwrap();
    s2.rename(id_of(&s2, "/Привіт світ.txt"), "Здрастуй, світе!.txt").unwrap();
    let esd = tmp.path().join("install.esd");
    std::fs::write(&esd, b"ESD-DATA").unwrap();
    s2.replace_with_host(id_of(&s2, "/sources/install.wim"), &esd).unwrap();
    s2.mkdir(ROOT, "Нова тека").unwrap();
    let extra = tmp.path().join("драйвери");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("readme=1.txt"), "graft з «=» в імені").unwrap();
    s2.add_host_paths(ROOT, std::slice::from_ref(&extra)).unwrap();

    let iso2 = tmp.path().join("two.iso");
    build(Some(img.clone()), &s2, &iso2, IsoFormat::Udf, "EDITED");
    let img2 = image::open_image(&iso2).unwrap();
    assert!(matches!(img2.kind, ImageKind::Udf(_)));
    assert!(img2.iso.as_ref().unwrap().has_el_torito, "завантаження збережено");
    assert!(img2.find("/empty.txt").is_none());
    assert!(img2.find("/Привіт світ.txt").is_none());
    assert_eq!(read_file(&img2, "/Здрастуй, світе!.txt"), "Привіт світ.txt".as_bytes());
    assert!(img2.find("/sources/install.wim").is_none());
    assert_eq!(read_file(&img2, "/sources/install.esd"), b"ESD-DATA");
    assert!(img2.find("/Нова тека").is_some_and(|e| e.is_dir));
    assert_eq!(read_file(&img2, "/драйвери/readme=1.txt"), "graft з «=» в імені".as_bytes());
    assert_eq!(read_file(&img2, "/boot/etfsboot.com"), vec![0x90u8; 4096]);

    // 4. UDF → ISO 9660 через xorriso (перепакування), Unicode зберігається у Rock Ridge / Joliet.
    if tools::find(Tool::Xorriso).is_some() {
        let iso3 = tmp.path().join("three.iso");
        let img2 = Arc::new(img2);
        let s3 = session_of(&img2);
        let r3 = build(Some(img2.clone()), &s3, &iso3, IsoFormat::Iso, "AS_ISO");
        assert_eq!(r3["tool"], "xorriso");
        let img3 = image::open_image(&iso3).unwrap();
        assert_eq!(img3.kind, ImageKind::Iso9660);
        for p in ["/Здрастуй, світе!.txt", "/日本語のファイル.txt", "/emoji _ файл.txt", "/Ελληνικά/підтека/файл.txt"] {
            assert!(img3.find(p).is_some(), "{p}: {:?}", img3.paths());
        }
        assert_eq!(read_file(&img3, "/sources/install.esd"), b"ESD-DATA");
    }
}
