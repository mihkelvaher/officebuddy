//! Where OfficeBuddy keeps its data (settings, index, models, versions, logs, modules).
//!
//! Resolution order:
//! 1. `OFFICEBUDDY_DATA` env var (dev/testing override).
//! 2. Debug builds: `<repo>/officebuddy_data` (parent of src-tauri).
//! 3. Portable mode: an `officebuddy_data/` folder (or a `portable` marker file) already exists
//!    next to the app (`OfficeBuddy.app` on macOS, the .exe elsewhere) → use that folder.
//!    This keeps USB-stick / zip installs and earlier portable installs working.
//! 4. Standard install:
//!    - macOS: `~/Library/Application Support/OfficeBuddy` (an app in /Applications can't
//!      write next to itself, and App Translocation moves it to a read-only path anyway).
//!    - Windows: next to the .exe if that folder is writable (the per-user installer puts the
//!      app in `%LOCALAPPDATA%\Programs\OfficeBuddy`), else `%LOCALAPPDATA%\OfficeBuddy`.
//!    - Linux: `$XDG_DATA_HOME/officebuddy` or `~/.local/share/officebuddy`.

use std::path::{Path, PathBuf};

pub const DATA_DIR_NAME: &str = "officebuddy_data";

#[derive(Debug, Clone)]
pub struct DataPaths {
    pub root: PathBuf,
}

/// Folder that holds the app: the parent of `OfficeBuddy.app` on macOS, else the exe's folder.
fn app_dir(exe: &Path) -> PathBuf {
    if let Some(app) = exe.ancestors().find(|a| a.extension().is_some_and(|e| e == "app")) {
        if let Some(p) = app.parent() {
            return p.to_path_buf();
        }
    }
    exe.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn is_writable_dir(dir: &Path) -> bool {
    let probe = dir.join(format!(".officebuddy-write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The standard per-user data folder for this OS (step 4 above, minus the Windows exe check).
fn standard_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        env_dir("HOME").map(|h| h.join("Library/Application Support/OfficeBuddy"))
    } else if cfg!(windows) {
        env_dir("LOCALAPPDATA").map(|d| d.join("OfficeBuddy"))
    } else {
        env_dir("XDG_DATA_HOME")
            .or_else(|| env_dir("HOME").map(|h| h.join(".local/share")))
            .map(|d| d.join("officebuddy"))
    }
}

/// Pure resolution for release builds (testable): `app_dir` is where the app lives.
pub fn resolve_release(app_dir: &Path, standard: Option<PathBuf>) -> PathBuf {
    let portable = app_dir.join(DATA_DIR_NAME);
    if portable.is_dir() || app_dir.join("portable").is_file() {
        return portable;
    }
    if cfg!(windows) && is_writable_dir(app_dir) {
        return portable;
    }
    standard.unwrap_or(portable)
}

impl DataPaths {
    pub fn resolve() -> anyhow::Result<Self> {
        let root = if let Ok(p) = std::env::var("OFFICEBUDDY_DATA") {
            PathBuf::from(p)
        } else if cfg!(debug_assertions) {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join(DATA_DIR_NAME)
        } else {
            resolve_release(&app_dir(&std::env::current_exe()?), standard_dir())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_dir_is_parent_of_bundle() {
        let exe = Path::new("/Applications/OfficeBuddy.app/Contents/MacOS/officebuddy");
        assert_eq!(app_dir(exe), Path::new("/Applications"));
        assert_eq!(app_dir(Path::new("/opt/ob/officebuddy")), Path::new("/opt/ob"));
    }

    #[test]
    fn portable_folder_or_marker_wins() {
        let dir = std::env::temp_dir().join(format!("ob-paths-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let std_dir = Some(dir.join("std"));
        if !cfg!(windows) {
            assert_eq!(resolve_release(&dir, std_dir.clone()), dir.join("std"));
        }
        std::fs::write(dir.join("portable"), b"").unwrap();
        assert_eq!(resolve_release(&dir, std_dir.clone()), dir.join(DATA_DIR_NAME));
        std::fs::remove_file(dir.join("portable")).unwrap();
        std::fs::create_dir_all(dir.join(DATA_DIR_NAME)).unwrap();
        assert_eq!(resolve_release(&dir, std_dir), dir.join(DATA_DIR_NAME));
        let _ = std::fs::remove_dir_all(dir);
    }
}
