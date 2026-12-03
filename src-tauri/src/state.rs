//! Shared application state handed to every Tauri command.

use crate::{db::Db, paths::DataPaths, settings::Settings};
use parking_lot::RwLock;
use std::collections::HashSet;
use std::sync::Arc;

pub struct AppState {
    pub paths: DataPaths,
    pub db: Db,
    pub settings: RwLock<Settings>,
    /// Absolute paths of files currently open in editor tabs.
    /// The chat assistant may only propose edits to these.
    pub open_files: RwLock<HashSet<String>>,
    /// Language modules used for keyword normalization (rebuilt when settings.languages changes).
    pub lang: Arc<RwLock<crate::lang::LangRegistry>>,
    pub indexer: crate::indexer::IndexerHandle,
    pub llm: Arc<crate::llm::LlmManager>,
    pub chat: crate::chat::ChatRuntime,
}

impl AppState {
    /// Open the database, load settings, create the AI runtime manager and start the background
    /// indexer. `app` enables UI events ("index-status", "runtime-status"); `None` runs headless
    /// (tests, tools) with identical behaviour otherwise.
    pub fn open(paths: DataPaths, app: Option<tauri::AppHandle>) -> anyhow::Result<Self> {
        let db = crate::db::open(&paths.db())?;
        let settings = Settings::load(&paths.settings());
        let llm = Arc::new(crate::llm::LlmManager::new(paths.clone(), settings.clone()));
        if let Some(app) = &app {
            llm.attach_app(app.clone());
        }
        let indexer = crate::indexer::IndexerHandle::start_with(app, paths.clone(), llm.clone())?;
        let lang = Arc::new(RwLock::new(crate::lang::LangRegistry::new(&settings.languages, &paths)));
        Ok(Self {
            lang,
            paths,
            db,
            settings: RwLock::new(settings),
            open_files: Default::default(),
            indexer,
            llm,
            chat: crate::chat::ChatRuntime::default(),
        })
    }

    pub fn settings(&self) -> Settings { self.settings.read().clone() }
    pub fn save_settings(&self, s: Settings) -> anyhow::Result<()> {
        s.save(&self.paths.settings())?;
        *self.settings.write() = s;
        Ok(())
    }
}
