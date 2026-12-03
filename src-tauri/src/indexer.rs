//! STUB — to be implemented.
use crate::{llm::LlmManager, paths::DataPaths};
use std::sync::Arc;
pub struct IndexerHandle;
impl IndexerHandle {
    pub fn start(_app: tauri::AppHandle, _paths: DataPaths, _llm: Arc<LlmManager>) -> anyhow::Result<Self> { Ok(Self) }
}
