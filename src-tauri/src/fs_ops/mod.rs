//! Commands used by the file tree and document editors.
pub(crate) mod io;
mod transfer;
mod watch;

pub use transfer::*;
pub use watch::*;

use crate::{
    error::{CmdResult, msg},
    state::AppState,
    versions,
};
use anyhow::Context;
use parking_lot::ReentrantMutex;
use serde::Serialize;
use std::{
    cmp::Ordering,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{
    State,
    ipc::{InvokeBody, Request, Response},
};
use tauri_plugin_opener::OpenerExt;

// Keep a save and its before-save snapshot together, including during restores.
pub(crate) static FILE_CHANGES: ReentrantMutex<()> = ReentrantMutex::new(());

pub(crate) fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Match the ordinary absolute paths stored by the indexer, including when
/// Windows returns a verbatim path from canonicalize().
pub(crate) fn display_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(drive) = path.strip_prefix(r"\\?\") {
            return drive.into();
        }
    }
    path.into_owned()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    mtime: i64,
    ext: String,
    hidden: bool,
    indexed_root: bool,
    indexed: bool,
}

fn natural_cmp(mut left: &[u8], mut right: &[u8]) -> Ordering {
    while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
            let (a, rest_left) = left.split_at(digits(left));
            let (b, rest_right) = right.split_at(digits(right));
            let a = significant_digits(a);
            let b = significant_digits(b);
            let order = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
            if order != Ordering::Equal {
                return order;
            }
            left = rest_left;
            right = rest_right;
        } else {
            if a != b {
                return a.cmp(&b);
            }
            left = &left[1..];
            right = &right[1..];
        }
    }
    left.len().cmp(&right.len())
}

fn significant_digits(run: &[u8]) -> &[u8] {
    &run[run.iter().position(|&b| b != b'0').unwrap_or(run.len())..]
}

fn hidden(name: &str, _metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if _metadata.file_attributes() & 2 != 0 {
            return true;
        }
    }
    name.starts_with('.')
}

fn junk(name: &str) -> bool {
    name.starts_with("~$")
        || name.starts_with("._")
        || [".DS_Store", "Thumbs.db", "desktop.ini"]
            .iter()
            .any(|s| name.eq_ignore_ascii_case(s))
}

#[tauri::command(async)]
pub fn list_dir(
    state: State<'_, Arc<AppState>>,
    path: String,
    show_hidden: bool,
) -> CmdResult<Vec<DirEntry>> {
    let roots = {
        let db = state.db.lock();
        let mut stmt = db.prepare("SELECT path FROM roots WHERE enabled <> 0")?;
        stmt.query_map([], |r| r.get::<_, String>(0).map(PathBuf::from))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let dir = std::path::absolute(path)?;
    let indexed_dir = if roots.is_empty() {
        dir.clone()
    } else {
        PathBuf::from(display_path(&dir.canonicalize()?))
    };
    let mut entries = Vec::new();
    for item in fs::read_dir(&dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if junk(&name) || (!show_hidden && name.starts_with('.')) {
            continue;
        }
        let path = item.path();
        let meta = match fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path)) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let hidden = hidden(&name, &meta);
        if hidden && !show_hidden {
            continue;
        }
        let is_dir = meta.is_dir();
        let ext = if is_dir {
            String::new()
        } else {
            extension(&path)
        };
        let indexed_path = indexed_dir.join(item.file_name());
        let indexed_root = is_dir && (roots.contains(&indexed_path) || roots.contains(&path));
        let indexed = (is_dir || (meta.is_file() && (crate::extract::supported(&ext) || crate::imaging::is_image_ext(&ext))))
            && roots
                .iter()
                .any(|root| indexed_path.starts_with(root) || path.starts_with(root));
        let sort_name = name.to_lowercase();
        entries.push((
            sort_name,
            DirEntry {
                name,
                path: display_path(&path),
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                mtime: io::mtime(&meta),
                ext,
                hidden,
                indexed_root,
                indexed,
            },
        ));
    }
    entries.sort_unstable_by(|(ka, a), (kb, b)| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(ka.as_bytes(), kb.as_bytes()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries.into_iter().map(|(_, e)| e).collect())
}

#[tauri::command(async)]
pub fn reveal_in_os(_app: tauri::AppHandle, path: String) -> CmdResult<()> {
    let path = std::path::absolute(path)?;
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .status()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()?;
        return Ok(());
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    return Ok(_app
        .opener()
        .reveal_item_in_dir(path)
        .context("Could not show this item in its folder.")?);
    #[cfg(target_os = "macos")]
    if status.success() {
        Ok(())
    } else {
        Err(msg("Could not show this item in Finder."))
    }
}

#[tauri::command(async)]
pub fn open_with_os(app: tauri::AppHandle, path: String) -> CmdResult<()> {
    let path = std::path::absolute(path)?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<String>)
        .context("Could not open this file.")?;
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFile {
    text: String,
    encoding: String,
    mtime: i64,
}

#[tauri::command(async)]
pub fn read_text_file(path: String) -> CmdResult<TextFile> {
    let path = Path::new(&path);
    io::check_read_size(path, io::MAX_TEXT_READ)?;
    let modified = io::mtime(&path.metadata()?);
    let (text, encoding) = io::read_text(path)?;
    Ok(TextFile {
        text,
        encoding: encoding.name().into(),
        mtime: modified,
    })
}

/// Version snapshot before a save. Returns the snapshot holding the current bytes (the save
/// then writes in place, see [`io::save_file`]), or None (versioning off / new file).
pub(crate) fn before_save(state: &AppState, path: &Path) -> anyhow::Result<Option<PathBuf>> {
    if state.settings.read().versioning && path.try_exists()? {
        return versions::backup(state, path, "save");
    }
    Ok(None)
}

#[tauri::command(async)]
pub fn write_text_file(
    state: State<'_, Arc<AppState>>,
    path: String,
    text: String,
    expected_mtime: Option<i64>,
) -> CmdResult<i64> {
    Ok(write_text_checked(&state, Path::new(&path), &text, expected_mtime)?)
}

/// Save text keeping the file's encoding/BOM (version snapshot first). Returns the new mtime.
pub fn write_text_at(state: &AppState, path: &Path, text: &str) -> anyhow::Result<i64> {
    write_text_checked(state, path, text, None)
}

/// [`write_text_at`] that first checks the file still has mtime `expected_mtime`;
/// otherwise fails with an error starting with "CONFLICT:".
pub fn write_text_checked(state: &AppState, path: &Path, text: &str, expected_mtime: Option<i64>) -> anyhow::Result<i64> {
    let _guard = FILE_CHANGES.lock();
    let revision = io::FileRevision::observe(path, expected_mtime)?;
    let encoding = if path.try_exists()? {
        io::TextEncoding::detect(&fs::read(path)?)
    } else {
        io::TextEncoding::detect(&[])
    };
    let backup = before_save(state, path)?;
    io::save_file(path, backup.as_deref(), revision, |out| encoding.write(text, out))
}

#[tauri::command(async)]
pub fn read_binary_file(path: String) -> CmdResult<Response> {
    io::check_read_size(Path::new(&path), io::MAX_BINARY_READ)?;
    Ok(Response::new(fs::read(path)?))
}

fn decode_path(header: &str) -> anyhow::Result<String> {
    let mut bytes = header.bytes();
    let mut path = Vec::with_capacity(header.len());
    while let Some(b) = bytes.next() {
        path.push(if b == b'%' {
            let mut digit = || {
                bytes
                    .next()
                    .and_then(|c| (c as char).to_digit(16))
                    .context("Could not read the file name.")
            };
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    Ok(String::from_utf8(path).context("Could not read the file name.")?)
}

#[tauri::command(async)]
pub fn write_binary_file(state: State<'_, Arc<AppState>>, request: Request<'_>) -> CmdResult<i64> {
    let path = decode_path(
        request
            .headers()
            .get("path")
            .and_then(|v| v.to_str().ok())
            .context("Please choose a file.")?,
    )?;
    let expected_mtime = match request.headers().get("expected-mtime").and_then(|v| v.to_str().ok()) {
        Some(v) if !v.trim().is_empty() => Some(
            v.trim()
                .parse::<f64>()
                .map(|n| n as i64)
                .map_err(|_| msg("Could not read the file's modification time."))?,
        ),
        _ => None,
    };
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(msg("Could not read the file contents."));
    };
    Ok(write_bytes_checked(&state, Path::new(&path), bytes, expected_mtime)?)
}

/// Save bytes (version snapshot first), refusing with "CONFLICT:" when the file's mtime is no
/// longer `expected_mtime`.
pub fn write_bytes_checked(state: &AppState, path: &Path, bytes: &[u8], expected_mtime: Option<i64>) -> anyhow::Result<i64> {
    let _guard = FILE_CHANGES.lock();
    let revision = io::FileRevision::observe(path, expected_mtime)?;
    let backup = before_save(state, path)?;
    io::save_file(path, backup.as_deref(), revision, |file| Ok(file.write_all(bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_order_and_binary_path() {
        assert_eq!(natural_cmp(b"report2", b"report10"), Ordering::Less);
        assert_eq!(
            decode_path("%2FMay%20%26%20June%2F%C3%95+%25").unwrap(),
            "/May & June/Õ+%"
        );
        assert!(decode_path("bad%2").is_err());
    }
}
