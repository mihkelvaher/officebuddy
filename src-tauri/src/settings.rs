//! User settings persisted as JSON in officebuddy_data/settings.json.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// First-run wizard finished.
    pub onboarded: bool,
    /// UI language ("en", "et").
    pub ui_language: String,
    /// Language modules enabled for search normalization, e.g. ["et", "en"].
    pub languages: Vec<String>,
    /// Absolute or data-relative path to the embedding GGUF.
    pub embed_model: Option<String>,
    /// Absolute or data-relative path to the chat GGUF.
    pub chat_model: Option<String>,
    pub chat_context: u32,
    pub chat_temperature: f32,
    /// Unload models after this many idle seconds (saves RAM).
    pub model_idle_unload_secs: u64,
    /// Max CPU threads used for indexing/embedding (0 = auto: half the cores).
    pub max_threads: u32,
    /// Pause background indexing when on battery.
    pub pause_on_battery: bool,
    /// Keep file versions on save.
    pub versioning: bool,
    pub max_versions_per_file: u32,
    /// Workspace folders shown in the file tree (not necessarily indexed).
    pub workspace_folders: Vec<String>,
    /// File tree preferences.
    pub tree_sort: String, // "default" | "type" | "modified"
    pub show_hidden: bool,
    pub theme: String, // "system" | "light" | "dark"
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            onboarded: false,
            ui_language: "en".into(),
            languages: vec!["en".into(), "et".into()],
            embed_model: None,
            chat_model: None,
            chat_context: 8192,
            chat_temperature: 0.3,
            model_idle_unload_secs: 600,
            max_threads: 0,
            pause_on_battery: true,
            versioning: true,
            max_versions_per_file: 30,
            workspace_folders: vec![],
            tree_sort: "default".into(),
            show_hidden: false,
            theme: "system".into(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}
