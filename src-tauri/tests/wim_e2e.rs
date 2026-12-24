//! Наскрізний тест WIM/ESD зі справжнім wimlib-imagex: конвертація WIM → ESD, видалення редакцій,
//! об'єднання двох файлів в один (як x86 + x64). Пропускається, якщо wimlib не встановлено.
//! На справжніх файлах: MEGAISO_WIM_A=/a.esd MEGAISO_WIM_B=/b.esd MEGAISO_WORK=/каталог
//!   cargo test --release --test wim_e2e -- --ignored --nocapture

use megaiso_lib::tasks::PlainCtx;
use megaiso_lib::tools::{self, Tool};
use megaiso_lib::wim::{self, ComposeItem, ComposeRequest, WimFormat};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn capture(dir: &Path, wim: &Path, name: &str, append: bool) {
    let exe = tools::find(Tool::Wimlib).unwrap();
    let out = Command::new(exe)
        .arg(if append { "append" } else { "capture" })
        .arg(dir)
        .arg(wim)
        .arg(name)
        .arg("--compress=LZX")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn item(src: &Path, index: u32, name: &str) -> ComposeItem {
    ComposeItem { source: src.display().to_string(), index, name: name.into(), description: String::new(), total_bytes: 1000 }
}

#[test]
fn convert_delete_merge() {
    if tools::find(Tool::Wimlib).is_none() {
        eprintln!("wimlib-imagex не знайдено — тест пропущено");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for (sub, n) in [("a1", 1), ("a2", 2), ("b1", 3)] {
        std::fs::create_dir_all(d.join(sub).join("Windows/System32")).unwrap();
        std::fs::write(d.join(sub).join("Windows/System32/kernel.bin"), vec![n as u8; 200_000 * n]).unwrap();
        std::fs::write(d.join(sub).join("Файл з кирилицею.txt"), format!("образ {n}")).unwrap();
    }
    let a = d.join("a.wim");
    capture(&d.join("a1"), &a, "Windows Pro", false);
    capture(&d.join("a2"), &a, "Windows Home", true);
    let b = d.join("b.wim");
    capture(&d.join("b1"), &b, "Windows Pro", false);

    let ia = wim::info(&a).unwrap();
    assert_eq!(ia.images.len(), 2);
    assert_eq!(ia.images[1].name, "Windows Home");
    assert!(!ia.solid);

    let ctx = PlainCtx { echo: true, ..Default::default() };

    // 1. WIM → ESD (усі редакції).
    let esd = d.join("out/install.esd");
    let req = ComposeRequest { items: vec![item(&a, 1, ""), item(&a, 2, "")], output: esd.display().to_string(), format: WimFormat::Esd, check: false };
    wim::run_compose(&ctx, req).unwrap();
    let ie = wim::info(&esd).unwrap();
    assert_eq!(ie.images.len(), 2);
    assert_eq!(ie.compression.to_uppercase(), "LZMS");
    assert!(ie.solid, "ESD має бути solid");

    // 2. Видалення редакції: лишаємо тільки «Windows Home» → WIM.
    let one = d.join("home.wim");
    let req = ComposeRequest { items: vec![item(&esd, 2, "")], output: one.display().to_string(), format: WimFormat::WimMax, check: true };
    wim::run_compose(&ctx, req).unwrap();
    let io = wim::info(&one).unwrap();
    assert_eq!(io.images.len(), 1);
    assert_eq!(io.images[0].name, "Windows Home");
    assert_eq!(io.compression.to_uppercase(), "LZX");

    // 3. Об'єднання двох файлів з однаковими іменами — потрібні унікальні імена.
    let merged = d.join("merged.esd");
    let dup = ComposeRequest {
        items: vec![item(&a, 1, "Windows Pro"), item(&b, 1, "Windows Pro")],
        output: merged.display().to_string(),
        format: WimFormat::Esd,
        check: false,
    };
    assert!(wim::run_compose(&ctx, dup).is_err(), "дублікати імен відхиляються до запуску");
    let req = ComposeRequest {
        items: vec![item(&a, 1, "Windows Pro x86"), item(&a, 2, ""), item(&b, 1, "Windows Pro x64")],
        output: merged.display().to_string(),
        format: WimFormat::Esd,
        check: false,
    };
    let res = wim::run_compose(&ctx, req).unwrap();
    assert_eq!(res["images"].as_array().unwrap().len(), 3);
    let im = wim::info(&merged).unwrap();
    let names: Vec<_> = im.images.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, vec!["Windows Pro x86", "Windows Home", "Windows Pro x64"]);
    assert!(!Path::new(&format!("{}.megaiso-partial", merged.display())).exists());

    // Вміст справді з різних джерел: розпаковуємо образ 3 і перевіряємо файл.
    let ex = d.join("apply3");
    let st = Command::new(tools::find(Tool::Wimlib).unwrap()).arg("apply").arg(&merged).arg("3").arg(&ex).output().unwrap();
    assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
    assert_eq!(std::fs::read_to_string(ex.join("Файл з кирилицею.txt")).unwrap(), "образ 3");
}

#[test]
#[ignore]
fn real_esd_merge() {
    let (Ok(a), Ok(b), Ok(work)) = (std::env::var("MEGAISO_WIM_A"), std::env::var("MEGAISO_WIM_B"), std::env::var("MEGAISO_WORK")) else {
        eprintln!("MEGAISO_WIM_A / MEGAISO_WIM_B / MEGAISO_WORK не задано");
        return;
    };
    let (a, b, work) = (Path::new(&a), Path::new(&b), Path::new(&work));
    let ia = wim::info(a).unwrap();
    let ib = wim::info(b).unwrap();
    for i in [&ia, &ib] {
        eprintln!("{}: {} {}, {} редакцій", i.path, i.compression, if i.solid { "solid" } else { "" }, i.images.len());
        for im in &i.images {
            eprintln!("  #{} {} [{}] {} {}", im.index, im.name, im.architecture, im.edition_id, im.version);
        }
    }
    let ctx = PlainCtx { echo: true, ..Default::default() };

    // Видалення: з A лишаємо одну (першу) редакцію, без перестискання в інший формат (ESD → ESD).
    let pairs: Vec<(String, String)> = ia.images.iter().chain(ib.images.iter()).map(|i| (i.name.clone(), i.architecture.clone())).collect();
    let names = wim::default_names(&pairs);
    let t = Instant::now();
    let one = work.join("a-first.esd");
    let req = ComposeRequest {
        items: vec![ComposeItem { source: a.display().to_string(), index: 1, name: String::new(), description: String::new(), total_bytes: ia.images[0].total_bytes }],
        output: one.display().to_string(),
        format: WimFormat::Esd,
        check: false,
    };
    wim::run_compose(&ctx, req).unwrap();
    eprintln!("видалення редакцій ({} → 1): {:?}, {} байт", ia.images.len(), t.elapsed(), std::fs::metadata(&one).unwrap().len());

    // Об'єднання A + B (наприклад, x86 + x64) в один ESD.
    let mut items = Vec::new();
    for (k, (src, im)) in ia.images.iter().map(|i| (a, i)).chain(ib.images.iter().map(|i| (b, i))).enumerate() {
        items.push(ComposeItem {
            source: src.display().to_string(),
            index: im.index,
            name: if names[k] == im.name { String::new() } else { names[k].clone() },
            description: String::new(),
            total_bytes: im.total_bytes,
        });
    }
    let n = items.len();
    let merged = work.join("merged.esd");
    let t = Instant::now();
    let req = ComposeRequest { items, output: merged.display().to_string(), format: WimFormat::Esd, check: false };
    wim::run_compose(&ctx, req).unwrap();
    let im = wim::info(&merged).unwrap();
    assert_eq!(im.images.len(), n);
    eprintln!("об'єднання: {:?}, {} байт", t.elapsed(), std::fs::metadata(&merged).unwrap().len());
    for i in &im.images {
        eprintln!("  #{} {} [{}]", i.index, i.name, i.architecture);
    }
}
