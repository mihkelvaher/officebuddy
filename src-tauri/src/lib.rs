//! OfficeBuddy backend entry point.

pub mod chat;
pub mod db;
pub mod error;
pub mod extract;
pub mod fs_ops;
pub mod imaging;
pub mod indexer;
pub mod lang;
pub mod llm;
pub mod office;
pub mod paths;
pub mod search;
pub mod settings;
pub mod state;
pub mod sysfonts;
pub mod versions;

use state::AppState;
use std::sync::Arc;
use tauri::Manager;

#[tauri::command]
fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> settings::Settings {
    state.settings()
}

/// Async (off the UI thread): writes settings.json and may reload language modules.
#[tauri::command(async)]
fn save_settings(state: tauri::State<'_, Arc<AppState>>, settings: settings::Settings) -> error::CmdResult<()> {
    let langs_changed = state.settings.read().languages != settings.languages;
    // Persist first: if writing settings.json fails, the engine keeps the old settings too.
    state.save_settings(settings.clone())?;
    state.llm.update_settings(&settings);
    if langs_changed {
        *state.lang.write() = lang::LangRegistry::new(&settings.languages, &state.paths);
    }
    state.indexer.notify_settings_changed();
    Ok(())
}

#[tauri::command]
fn data_dir(state: tauri::State<'_, Arc<AppState>>) -> String {
    state.paths.root.to_string_lossy().into_owned()
}

/// Open the system print dialog for the main window (the Word editor prepares print-only pages
/// first). Both macOS and Windows offer "Save as PDF" there. `window.print()` does nothing in
/// the macOS webview, so this goes through Tauri.
#[tauri::command]
fn print_window(window: tauri::WebviewWindow) -> error::CmdResult<()> {
    window.print().map_err(|e| error::msg(format!("Printing is not available: {e}")).into())
}

/// Editor tells the backend which files are open (the assistant may only edit these).
#[tauri::command]
fn set_open_files(state: tauri::State<'_, Arc<AppState>>, paths: Vec<String>) {
    *state.open_files.write() = paths.into_iter().collect();
}

/// Dev-only smoke test: with `OFFICEBUDDY_SMOKE=1` in a debug build, the page reports its
/// rendered text and any JS errors to `officebuddy_data/logs/smoke.txt` a few seconds after start.
/// Lets automation verify the real window (CSP, rendering, IPC) without screen capture.
#[tauri::command]
fn smoke_enabled() -> bool {
    cfg!(debug_assertions) && std::env::var("OFFICEBUDDY_SMOKE").is_ok()
}

/// Dev-only: a file the smoke run opens, edits and saves (`OFFICEBUDDY_SMOKE_OPEN`).
#[tauri::command]
fn smoke_open_path() -> Option<String> {
    if !smoke_enabled() {
        return None;
    }
    std::env::var("OFFICEBUDDY_SMOKE_OPEN").ok().filter(|v| !v.is_empty())
}

#[tauri::command(async)]
fn smoke_report(state: tauri::State<'_, Arc<AppState>>, report: String) {
    if cfg!(debug_assertions) {
        let _ = std::fs::write(state.paths.logs().join("smoke.txt"), report);
    }
}

fn smoke_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("ob-smoke")
        .js_init_script(
            r#"(() => {
  const errs = [];
  addEventListener('error', e => errs.push('error: ' + e.message + ' @ ' + (e.filename||'') + ':' + (e.lineno||'')));
  addEventListener('unhandledrejection', e => errs.push('rejection: ' + (e.reason && (e.reason.message || e.reason))));
  document.addEventListener('securitypolicyviolation', e => errs.push('csp: ' + e.violatedDirective + ' ' + e.blockedURI));
  const ce = console.error.bind(console);
  console.error = (...a) => { errs.push('console: ' + a.map(String).join(' ')); ce(...a); };
  window.__obSmokeErrors = errs;
})();"#.to_string(),
        )
        .build()
}



/// App menu without the default "Close Window" (Cmd+W) accelerator, so Cmd/Ctrl+W closes editor tabs.
/// The Edit menu is required on macOS for copy/paste shortcuts inside the webview.
fn build_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as P, Submenu};
    // Our own Quit (not the predefined one, which terminates the app directly): it asks the
    // window to close, so the frontend can offer to save unsaved tabs first.
    let quit = MenuItem::with_id(app, "ob-quit", "Quit OfficeBuddy", true, Some("CmdOrCtrl+Q"))?;
    let app_menu = Submenu::with_items(app, "OfficeBuddy", true, &[
        &P::about(app, None, None)?,
        &P::separator(app)?,
        &P::hide(app, None)?,
        &P::hide_others(app, None)?,
        &P::separator(app)?,
        &quit,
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
    let mut builder = tauri::Builder::default();
    if cfg!(debug_assertions) && std::env::var("OFFICEBUDDY_SMOKE").is_ok() {
        builder = builder.plugin(smoke_plugin());
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            {
                unsafe extern "C" {
                    fn officebuddy_install_quit_guard(window: *mut std::ffi::c_void);
                }
                if let Some(window) = app.get_webview_window("main") {
                    // SAFETY: setup runs on AppKit's main thread. The guard keeps a weak NSWindow reference.
                    unsafe { officebuddy_install_quit_guard(window.ns_window()?); }
                }
                app.set_menu(build_menu(app.handle())?)?;
                app.on_menu_event(|app, event| {
                    if event.id() == "ob-quit" {
                        match app.get_webview_window("main") {
                            Some(w) => {
                                let _ = w.close(); // -> CloseRequested -> unsaved-changes prompt
                            }
                            None => app.exit(0),
                        }
                    }
                });
            }
            let started = std::time::Instant::now();
            let paths = paths::DataPaths::resolve()?;
            let state = Arc::new(AppState::open(paths, Some(app.handle().clone()))?);
            {
                // History of files deleted long ago (see versions::prune_orphans). Not urgent:
                // wait until the window and the first folder listings are done, so a slow disk
                // is not shared with them at start.
                let state = state.clone();
                let _ = std::thread::Builder::new().name("officebuddy-prune-versions".into()).spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    match versions::prune_orphans(&state, versions::ORPHAN_DAYS) {
                        Ok(0) => {}
                        Ok(n) => log::info!("versions: removed {n} orphaned version(s)"),
                        Err(e) => log::warn!("versions: pruning orphans failed: {e:#}"),
                    }
                });
            }
            app.manage(state);
            if cfg!(debug_assertions) {
                // No logger is installed; dev builds print startup cost to the terminal.
                eprintln!("[officebuddy] backend state ready in {} ms", started.elapsed().as_millis());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            data_dir,
            smoke_report,
            smoke_enabled,
            smoke_open_path,
            set_open_files,
            print_window,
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
            office::write_slide_text,
            office::docx::read_docx_paragraphs,
            lang::list_languages,
            lang::install_language_module,
            lang::analyze_text,
            lang::spell::spell_status,
            lang::spell::spell_check,
            lang::spell::spell_add_word,
            lang::spell::spell_remove_word,
            lang::spell::spell_dictionary,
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
            llm::commands::set_runtime_backend,
            llm::commands::set_runtime_from_disk,
            llm::commands::download_mmproj,
            llm::commands::add_mmproj_from_disk,
            llm::commands::set_active_mmproj,
            llm::commands::image_thumbnail,
            sysfonts::system_font_faces,
            sysfonts::read_system_font,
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
