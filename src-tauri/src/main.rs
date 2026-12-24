#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Привілейований помічник для запису на пристрої: той самий бінарник,
    // запущений через pkexec (Linux) або вже з правами адміністратора (Windows).
    if args.get(1).map(String::as_str) == Some(megaiso_lib::helper::HELPER_FLAG) {
        std::process::exit(megaiso_lib::helper::run(&args[2..]));
    }
    megaiso_lib::run();
}
