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
    /// Absolute or data-relative path to the image projector (`mmproj-*.gguf`) that lets the
    /// embedding model read pictures.
    pub embed_mmproj: Option<String>,
    /// "Search images too": None = automatic (on when the computer has >= 12 GB memory).
    pub image_search: Option<bool>,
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
            embed_mmproj: None,
            image_search: None,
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

/// Memory from which "Search images too" is on by default.
pub const IMAGE_SEARCH_MIN_RAM_GB: f64 = 12.0;

impl Settings {
    /// Effective "Search images too" (the automatic default depends on installed memory).
    pub fn image_search_enabled(&self) -> bool {
        self.image_search.unwrap_or_else(|| image_search_default(crate::llm::hardware::total_ram_gb()))
    }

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

/// Default for "Search images too": on with >= 12 GB memory (unknown memory: off).
pub fn image_search_default(ram_gb: f64) -> bool {
    ram_gb >= IMAGE_SEARCH_MIN_RAM_GB - 0.5 // "12 GB" machines report a little less
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_search_default_by_memory() {
        assert!(!super::image_search_default(8.0));
        assert!(!super::image_search_default(0.0));
        assert!(super::image_search_default(11.7));
        assert!(super::image_search_default(16.0));
        let s = super::Settings { image_search: Some(false), ..Default::default() };
        assert!(!s.image_search_enabled());
        let s = super::Settings { image_search: Some(true), ..Default::default() };
        assert!(s.image_search_enabled());
    }
}
