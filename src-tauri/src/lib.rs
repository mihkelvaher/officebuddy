//! OfficeBuddy backend entry point.

pub mod chat;
pub mod db;
pub mod error;
pub mod extract;
pub mod fs_ops;
pub mod indexer;
pub mod lang;
pub mod llm;
pub mod office;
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
    let langs_changed = state.settings.read().languages != settings.languages;
    state.llm.update_settings(&settings);
    if langs_changed {
        *state.lang.write() = lang::LangRegistry::new(&settings.languages, &state.paths);
    }
    state.save_settings(settings)?;
    state.indexer.notify_settings_changed();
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

/// App menu without the default "Close Window" (Cmd+W) accelerator, so Cmd/Ctrl+W closes editor tabs.
/// The Edit menu is required on macOS for copy/paste shortcuts inside the webview.
fn build_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, PredefinedMenuItem as P, Submenu};
    let app_menu = Submenu::with_items(app, "OfficeBuddy", true, &[
        &P::about(app, None, None)?,
        &P::separator(app)?,
        &P::hide(app, None)?,
        &P::hide_others(app, None)?,
        &P::separator(app)?,
        &P::quit(app, None)?,
    ])?;
    let edit = Submenu::with_items(app, "Edit", true, &[
        &P::undo(app, None)?,
        &P::redo(app, None)?,
        &P::separator(app)?,
        &P::cut(app, None)?,
        &P::copy(app, None)?,
        &P::paste(app, None)?,
        &P::select_all(app, None)?,
    ])?;
    let window = Submenu::with_items(app, "Window", true, &[&P::minimize(app, None)?, &P::fullscreen(app, None)?])?;
    Menu::with_items(app, &[&app_menu, &edit, &window])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_menu(build_menu(app.handle())?)?;
            let paths = paths::DataPaths::resolve()?;
            let db = db::open(&paths.db())?;
            let settings = settings::Settings::load(&paths.settings());
            let llm = Arc::new(llm::LlmManager::new(paths.clone(), settings.clone()));
            llm.attach_app(app.handle().clone());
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
            fs_ops::list_dir,
            fs_ops::create_file,
            fs_ops::create_dir,
            fs_ops::rename_path,
            fs_ops::move_paths,
            fs_ops::duplicate_path,
            fs_ops::trash_paths,
            fs_ops::reveal_in_os,
            fs_ops::open_with_os,
            fs_ops::read_text_file,
            fs_ops::write_text_file,
            fs_ops::read_binary_file,
            fs_ops::write_binary_file,
            fs_ops::watch_paths,
            versions::list_versions,
            versions::snapshot_version,
            versions::restore_version,
            versions::read_version_text,
            versions::delete_version,
            office::read_workbook,
            office::write_cells,
            office::read_slides,
            lang::list_languages,
            lang::analyze_text,
            indexer::commands::list_index_roots,
            indexer::commands::add_index_root,
            indexer::commands::remove_index_root,
            indexer::commands::index_status,
            indexer::commands::set_index_paused,
            indexer::commands::reindex_all,
            indexer::commands::estimate_folder,
            search::search_files,
            chat::list_conversations,
            chat::create_conversation,
            chat::rename_conversation,
            chat::delete_conversation,
            chat::set_conversation_flags,
            chat::get_messages,
            chat::send_message,
            chat::cancel_chat,
            chat::resolve_proposal,
            chat::search_history,
            chat::list_memories,
            chat::add_memory,
            chat::update_memory,
            chat::delete_memory,
            chat::list_glossary,
            chat::upsert_glossary,
            chat::delete_glossary,
            llm::commands::hardware_info,
            llm::commands::model_catalog,
            llm::commands::list_local_models,
            llm::commands::add_model_from_disk,
            llm::commands::set_active_model,
            llm::commands::delete_model,
            llm::commands::download_model,
            llm::commands::cancel_download,
            llm::commands::runtime_status,
            llm::commands::install_runtime,
            llm::commands::set_runtime_from_disk,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<Arc<AppState>>() {
                    state.chat.cancel_all();
                    state.llm.shutdown();
                }
            }
        });
}
