//! Portable storage: everything lives in `officebuddy_data/` next to the app.
//!
//! Resolution order:
//! 1. `OFFICEBUDDY_DATA` env var (dev/testing override)
//! 2. Debug builds: `<repo>/officebuddy_data` (parent of src-tauri)
//! 3. macOS: next to the `.app` bundle (…/OfficeBuddy.app/../officebuddy_data)
//! 4. Otherwise: next to the executable.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DataPaths {
    pub root: PathBuf,
}

impl DataPaths {
    pub fn resolve() -> anyhow::Result<Self> {
        let root = if let Ok(p) = std::env::var("OFFICEBUDDY_DATA") {
            PathBuf::from(p)
        } else if cfg!(debug_assertions) {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("officebuddy_data")
        } else {
            let exe = std::env::current_exe()?;
            let mut dir = exe.parent().unwrap().to_path_buf();
            // macOS: exe is OfficeBuddy.app/Contents/MacOS/officebuddy
            if let Some(app) = exe.ancestors().find(|a| a.extension().map(|e| e == "app").unwrap_or(false)) {
                dir = app.parent().unwrap().to_path_buf();
            }
            dir.join("officebuddy_data")
        };
        let p = Self { root };
        for d in [p.models(), p.runtime(), p.versions(), p.logs(), p.modules()] {
            std::fs::create_dir_all(d)?;
        }
        Ok(p)
    }
    pub fn db(&self) -> PathBuf { self.root.join("officebuddy.sqlite") }
    pub fn settings(&self) -> PathBuf { self.root.join("settings.json") }
    /// GGUF model files (downloaded or copied/linked here).
    pub fn models(&self) -> PathBuf { self.root.join("models") }
    /// llama.cpp server binaries per platform/backend.
    pub fn runtime(&self) -> PathBuf { self.root.join("runtime") }
    /// File version snapshots.
    pub fn versions(&self) -> PathBuf { self.root.join("versions") }
    pub fn logs(&self) -> PathBuf { self.root.join("logs") }
    /// Language module data (e.g. Estonian vabamorf lexicons).
    pub fn modules(&self) -> PathBuf { self.root.join("modules") }
    pub fn is_inside(&self, p: &Path) -> bool { p.starts_with(&self.root) }
}
