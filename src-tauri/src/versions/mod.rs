//! File history. Snapshot paths in SQLite are relative to the portable versions folder.
use crate::{
    error::CmdResult,
    fs_ops::{
        FILE_CHANGES, extension,
        io::{atomic_write, read_text},
    },
    state::AppState,
};
use anyhow::{Context, Result, ensure};
use chrono::{SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::State;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub id: i64,
    pub path: String,
    pub size: i64,
    pub created_at: String,
    pub reason: String,
    /// Optional text supplied by the user. The UI translates the reason separately.
    pub label: Option<String>,
}

fn row(r: &Row<'_>) -> rusqlite::Result<Version> {
    Ok(Version {
        id: r.get("id")?,
        path: r.get("path")?,
        size: r.get("size")?,
        created_at: r.get("created_at")?,
        reason: r.get("reason")?,
        label: r.get("label")?,
    })
}

fn latest(db: &Connection, path: &str) -> Result<Option<(Version, String)>> {
    Ok(db
        .query_row(
            "SELECT * FROM versions WHERE path=?1 ORDER BY id DESC LIMIT 1",
            [path],
            |r| Ok((row(r)?, r.get("snapshot")?)),
        )
        .optional()?)
}

fn lookup(state: &AppState, id: i64) -> Result<(Version, PathBuf)> {
    let (version, stored) = state
        .db
        .lock()
        .query_row("SELECT * FROM versions WHERE id=?1", [id], |r| {
            Ok((row(r)?, r.get::<_, String>("snapshot")?))
        })
        .optional()?
        .context("This version is no longer available.")?;
    Ok((version, state.paths.versions().join(stored)))
}

fn path_key(path: &Path) -> Result<String> {
    std::path::absolute(path)?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Could not read the file name."))
}

fn file_hash(file: &mut File) -> Result<[u8; 32]> {
    let mut sha = Sha256::new();
    io::copy(file, &mut sha)?;
    Ok(sha.finalize().into())
}

fn expired(db: &Connection, path: &str, limit: u32) -> Result<Vec<(i64, String)>> {
    // Manual versions occupy slots first and can outnumber the limit. Among
    // automatic versions keep the newest ones that fit in the remaining slots.
    let mut stmt = db.prepare("SELECT id, snapshot FROM versions WHERE path=?1 AND reason!='manual'
        ORDER BY id DESC LIMIT -1 OFFSET MAX(0, ?2 - (SELECT COUNT(*) FROM versions WHERE path=?1 AND reason='manual'))")?;
    let mut expired = stmt
        .query_map(params![path, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    expired.reverse();
    Ok(expired)
}

struct SnapshotResult {
    version: Option<Version>,
    created: bool,
}

fn capture(
    state: &AppState,
    path: &Path,
    reason: &str,
    label: Option<&str>,
) -> Result<SnapshotResult> {
    ensure!(
        matches!(reason, "manual" | "save" | "ai-edit" | "restore"),
        "Please choose a valid reason for this version."
    );
    let _guard = FILE_CHANGES.lock();
    let key = path_key(path)?;
    let limit = state.settings.read().max_versions_per_file;
    let base = state.paths.versions();
    let mut source = File::open(path).context("Could not open the file to save a version.")?;
    let meta = source.metadata()?;
    ensure!(meta.is_file(), "Please choose a file.");
    let previous = latest(&state.db.lock(), &key)?;
    let mut existing = None;
    if let Some((version, stored)) = previous
        && version.size == i64::try_from(meta.len())?
    {
        match File::open(base.join(stored)) {
            Ok(mut prior) => {
                if file_hash(&mut source)? == file_hash(&mut prior)? {
                    existing = Some(version);
                }
                source.rewind()?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }

    let mut new_file = None;
    let created = existing.is_none();
    let result: Result<_> = (|| {
        let version = if let Some(mut version) = existing {
            // Pin a matching automatic version when the user explicitly keeps it.
            if reason == "manual" {
                version.reason = "manual".into();
                if let Some(label) = label {
                    version.label = Some(label.into());
                }
            }
            version
        } else {
            let hash = hex::encode(Sha256::digest(key.as_bytes()));
            let now = Utc::now();
            // Keep the relative path readable on either desktop OS.
            let folder = format!("{}/{}", &hash[..2], hash);
            let mut relative = format!("{folder}/{}-{reason}", now.format("%Y%m%dT%H%M%S%.9fZ"));
            if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
                relative.push('.');
                relative.push_str(ext);
            }
            fs::create_dir_all(base.join(folder))?;
            let stored = base.join(&relative);
            let mut out = File::create_new(&stored)?;
            new_file = Some((relative, stored));
            let size = i64::try_from(io::copy(&mut source, &mut out)?)?;
            out.sync_all()?;
            Version {
                id: 0,
                path: key.clone(),
                size,
                created_at: now.to_rfc3339_opts(SecondsFormat::Nanos, true),
                reason: reason.into(),
                label: label.map(str::to_owned),
            }
        };
        let mut db = state.db.lock();
        let tx = db.transaction()?;
        let mut version = version;
        if let Some((relative, _)) = &new_file {
            tx.execute("INSERT INTO versions(path,snapshot,size,created_at,reason,label) VALUES(?,?,?,?,?,?)",
                params![key, relative, version.size, version.created_at, version.reason, version.label])?;
            version.id = tx.last_insert_rowid();
        } else if reason == "manual" {
            tx.execute(
                "UPDATE versions SET reason='manual', label=? WHERE id=?",
                params![version.label, version.id],
            )?;
        }
        let expired = expired(&tx, &key, limit)?;
        for (id, _) in &expired {
            tx.execute("DELETE FROM versions WHERE id=?", [id])?;
        }
        tx.commit()?;
        Ok((version, expired))
    })();
    let (version, expired) = match result {
        Ok(value) => value,
        Err(e) => {
            if let Some((_, stored)) = new_file {
                let _ = fs::remove_file(stored);
            }
            return Err(e);
        }
    };
    let kept = !expired.iter().any(|(id, _)| *id == version.id);
    for (_, stored) in expired {
        if let Err(e) = fs::remove_file(base.join(stored))
            && e.kind() != io::ErrorKind::NotFound
        {
            log::warn!("Could not remove a retired file version: {e}");
        }
    }
    Ok(SnapshotResult {
        version: kept.then_some(version),
        created,
    })
}

pub fn snapshot(
    state: &AppState,
    path: &Path,
    reason: &str,
    label: Option<&str>,
) -> Result<Option<Version>> {
    let result = capture(state, path, reason, label)?;
    Ok(if result.created { result.version } else { None })
}

/// Snapshot before a save. Returns the stored snapshot file that holds the file's current bytes
/// (new or an identical earlier one), or None when no such snapshot is kept.
pub fn backup(state: &AppState, path: &Path, reason: &str) -> Result<Option<PathBuf>> {
    let result = capture(state, path, reason, None)?;
    Ok(match result.version {
        Some(v) => Some(lookup(state, v.id)?.1).filter(|p| p.is_file()),
        None => None,
    })
}

/// All versions of `path`, newest first.
pub fn list(state: &AppState, path: &Path) -> Result<Vec<Version>> {
    let key = path_key(path)?;
    let db = state.db.lock();
    let mut stmt = db.prepare("SELECT * FROM versions WHERE path=? ORDER BY id DESC")?;
    Ok(stmt.query_map([key], row)?.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Keep a version now (manual versions are never pruned automatically).
pub fn keep(state: &AppState, path: &Path, reason: &str, label: Option<&str>) -> Result<Version> {
    capture(state, path, reason, label)?
        .version
        .context("There is no room for another automatic version. You can still keep a manual version.")
}

/// Put a saved version back in place; the current content is kept as a "restore" version first.
pub fn restore(state: &AppState, id: i64) -> Result<()> {
    let _guard = FILE_CHANGES.lock();
    let (version, stored) = lookup(state, id)?;
    let path = Path::new(&version.path);
    fs::create_dir_all(path.parent().context("Could not find the original folder.")?)?;
    atomic_write(path, |out| {
        // Stage the selected bytes first: adding the undo version may prune this snapshot.
        io::copy(&mut File::open(stored).context("Could not open the saved version.")?, out)?;
        if path.try_exists()? {
            snapshot(state, path, "restore", None)?;
        }
        Ok(())
    })?;
    Ok(())
}

/// Text of a saved version (extracted for office formats).
pub fn version_text(state: &AppState, id: i64) -> Result<String> {
    let _guard = FILE_CHANGES.lock();
    let (version, stored) = lookup(state, id)?;
    match extension(Path::new(&version.path)).as_str() {
        "docx" | "xlsx" | "xlsm" | "xls" | "ods" | "pptx" | "odt" | "odp" | "pdf" => {
            let extracted = crate::extract::extract(&stored)?;
            Ok(extracted.segments.into_iter().map(|s| s.text).collect::<Vec<_>>().join("\n\n"))
        }
        _ => Ok(read_text(&stored)?.0),
    }
}

pub fn delete(state: &AppState, id: i64) -> Result<()> {
    let _guard = FILE_CHANGES.lock();
    let (_, stored) = lookup(state, id)?;
    let tombstone = stored.with_file_name(format!(".deleting-{}", uuid::Uuid::new_v4()));
    let moved = match fs::rename(&stored, &tombstone) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if let Err(e) = state.db.lock().execute("DELETE FROM versions WHERE id=?", [id]) {
        if moved {
            fs::rename(tombstone, stored)?;
        }
        return Err(e.into());
    }
    if moved {
        fs::remove_file(tombstone)?;
    }
    Ok(())
}

#[tauri::command(async)]
pub fn list_versions(state: State<'_, Arc<AppState>>, path: String) -> CmdResult<Vec<Version>> {
    Ok(list(&state, Path::new(&path))?)
}

#[tauri::command(async)]
pub fn snapshot_version(
    state: State<'_, Arc<AppState>>,
    path: String,
    reason: String,
    label: Option<String>,
) -> CmdResult<Version> {
    Ok(keep(&state, Path::new(&path), &reason, label.as_deref())?)
}

#[tauri::command(async)]
pub fn restore_version(state: State<'_, Arc<AppState>>, id: i64) -> CmdResult<()> {
    Ok(restore(&state, id)?)
}

#[tauri::command(async)]
pub fn read_version_text(state: State<'_, Arc<AppState>>, id: i64) -> CmdResult<String> {
    Ok(version_text(&state, id)?)
}

#[tauri::command(async)]
pub fn delete_version(state: State<'_, Arc<AppState>>, id: i64) -> CmdResult<()> {
    Ok(delete(&state, id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pruning_keeps_manual_versions_and_newest_automatic_versions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE versions(id INTEGER PRIMARY KEY, path TEXT, snapshot TEXT, reason TEXT);
            INSERT INTO versions VALUES (1,'a','1','save'),(2,'a','2','manual'),(3,'a','3','ai-edit'),
            (4,'a','4','restore'),(5,'a','5','manual'),(6,'other','6','save');").unwrap();
        let ids = |limit| {
            expired(&db, "a", limit)
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(3), vec![1, 3]);
        assert_eq!(ids(0), vec![1, 3, 4]);
        assert!(ids(5).is_empty());
    }
}
