//! OfficeBuddy backend entry point.

pub mod chat;
pub mod db;
pub mod error;
pub mod extract;
pub mod fs_ops;
pub mod indexer;
pub mod lang;
pub mod llm;
pub mod paths;
pub mod search;
pub mod settings;
pub mod state;
pub mod versions;

use state::AppState;
use std::sync::Arc;
use tauri::Manager;

#[tauri::command]
fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> settings::Settings {
    state.settings()
}

#[tauri::command]
fn save_settings(state: tauri::State<'_, Arc<AppState>>, settings: settings::Settings) -> error::CmdResult<()> {
    state.save_settings(settings)?;
    Ok(())
}

#[tauri::command]
fn data_dir(state: tauri::State<'_, Arc<AppState>>) -> String {
    state.paths.root.to_string_lossy().into_owned()
}

/// Editor tells the backend which files are open (the assistant may only edit these).
#[tauri::command]
fn set_open_files(state: tauri::State<'_, Arc<AppState>>, paths: Vec<String>) {
    *state.open_files.write() = paths.into_iter().collect();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let paths = paths::DataPaths::resolve()?;
            let db = db::open(&paths.db())?;
            let settings = settings::Settings::load(&paths.settings());
            let llm = Arc::new(llm::LlmManager::new(paths.clone(), settings.clone()));
            let indexer = indexer::IndexerHandle::start(app.handle().clone(), paths.clone(), llm.clone())?;
            let lang = Arc::new(parking_lot::RwLock::new(lang::LangRegistry::new(&settings.languages, &paths)));
            let state = Arc::new(AppState {
                lang,
                paths,
                db,
                settings: parking_lot::RwLock::new(settings),
                open_files: Default::default(),
                indexer,
                llm,
                chat: chat::ChatRuntime::default(),
            });
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            data_dir,
            set_open_files,
            // fs_ops
            // versions
            // indexer
            // search
            // llm
            // chat
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
