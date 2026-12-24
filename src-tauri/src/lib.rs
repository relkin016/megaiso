//! MegaISO — кросплатформний редактор ISO-образів.

pub mod commands;
pub mod domain;
pub mod error;
pub mod helper;
pub mod image;
pub mod jobs;
pub mod proc;
pub mod system;
pub mod tasks;
pub mod tools;
pub mod wim;
pub mod writer;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(commands::AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::tools_status,
            commands::fs_list,
            commands::fs_places,
            commands::fs_home,
            commands::save_text_file,
            commands::session_new,
            commands::session_open,
            commands::session_close,
            commands::session_info,
            commands::session_list,
            commands::session_tree,
            commands::session_add,
            commands::session_mkdir,
            commands::session_rename,
            commands::session_delete,
            commands::session_restore,
            commands::session_set_label,
            commands::build_plan,
            commands::build_start,
            commands::wim_info,
            commands::wim_compose,
            commands::wim_default_names,
            commands::session_replace_file,
            commands::temp_dir,
            commands::extract_start,
            commands::hash_start,
            commands::compare_start,
            commands::devices_list,
            commands::write_plan,
            commands::write_start,
            commands::tasks_list,
            commands::task_cancel,
            commands::tasks_clear,
            commands::logs_get,
        ])
        .run(tauri::generate_context!())
        .expect("помилка запуску MegaISO");
}
