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
    pub fn settings(&self) -> Settings { self.settings.read().clone() }
    pub fn save_settings(&self, s: Settings) -> anyhow::Result<()> {
        s.save(&self.paths.settings())?;
        *self.settings.write() = s;
        Ok(())
    }
}
