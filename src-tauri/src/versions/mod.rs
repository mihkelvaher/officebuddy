//! File history. Snapshot paths in SQLite are relative to the portable versions folder.
use crate::{
    error::CmdResult,
    fs_ops::{
        FILE_CHANGES, extension,
        io::{FileRevision, read_text, save_file},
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

fn path_string(path: PathBuf) -> Result<String> {
    path.into_os_string().into_string().map_err(|_| anyhow::anyhow!("Could not read the file name."))
}

/// History key of a file: its canonical path when it exists (one key for every spelling: case,
/// `/var` → `/private/var`, `..`), else the absolute path. Older rows were keyed by the absolute
/// path; [`adopt_spellings`] moves them over.
fn path_key(path: &Path) -> Result<String> {
    match crate::indexer::scan::canonical(path) {
        Ok(c) => path_string(c),
        Err(_) => path_string(std::path::absolute(path)?),
    }
}

/// Re-key history stored under another spelling of the same existing file (the absolute path
/// used before keys were canonical, or a different case on a case-insensitive volume). A row is
/// only adopted when its own path resolves to the same file now.
fn adopt_spellings(db: &Connection, path: &Path, key: &str) -> Result<()> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(abs) = std::path::absolute(path).map_err(anyhow::Error::from).and_then(path_string)
        && abs != key
    {
        candidates.push(abs);
    }
    let lower = key.to_lowercase();
    let mut stmt = db.prepare_cached("SELECT DISTINCT path FROM versions WHERE path != ?1 AND lower(path) = lower(?1)")?;
    for p in stmt.query_map([key], |r| r.get::<_, String>(0))? {
        let p = p?;
        if p.to_lowercase() == lower && !candidates.contains(&p) {
            candidates.push(p);
        }
    }
    for c in candidates {
        let same = crate::indexer::scan::canonical(Path::new(&c)).ok().and_then(|p| path_string(p).ok()).as_deref() == Some(key);
        if same {
            db.execute("UPDATE versions SET path=?1 WHERE path=?2", params![key, c])?;
        }
    }
    Ok(())
}

/// The keys under which history of `path` (a file or folder that exists now) may be stored:
/// its canonical path and the absolute spelling. Take these *before* renaming or moving it.
pub fn history_keys(path: &Path) -> Vec<String> {
    let mut keys = Vec::new();
    for k in [path_key(path).ok(), std::path::absolute(path).ok().and_then(|p| path_string(p).ok())].into_iter().flatten() {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// A file or folder was renamed or moved from the item whose [`history_keys`] are `old_keys` to
/// `new_path`: its versions (for a folder, the versions of every file inside) follow it.
pub fn move_history(state: &AppState, old_keys: &[String], new_path: &Path) -> Result<usize> {
    let new_key = path_key(new_path)?;
    let db = state.db.lock();
    let mut moved = 0;
    for old in old_keys.iter().filter(|k| **k != new_key) {
        moved += db.execute("UPDATE versions SET path=?2 WHERE path=?1", params![old, new_key])?;
        let sep = std::path::MAIN_SEPARATOR;
        let prefix = format!("{}{sep}", old.trim_end_matches(sep));
        let new_prefix = format!("{}{sep}", new_key.trim_end_matches(sep));
        moved += db.execute(
            "UPDATE versions SET path = ?2 || substr(path, length(?1) + 1) WHERE substr(path, 1, length(?1)) = ?1",
            params![prefix, new_prefix],
        )?;
    }
    Ok(moved)
}

/// Orphaned history older than this is removed at start (see [`prune_orphans`]).
pub const ORPHAN_DAYS: i64 = 180;

/// Remove the history of files that no longer exist, conservatively: only when the file's
/// folder still exists (so an unplugged drive, a disconnected share or a renamed parent folder
/// never loses history), the newest version is older than `days`, and the user did not keep a
/// version by hand (manual versions are never pruned). Returns the number of versions removed.
pub fn prune_orphans(state: &AppState, days: i64) -> Result<usize> {
    let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(SecondsFormat::Nanos, true);
    let _guard = FILE_CHANGES.lock();
    let paths: Vec<String> = {
        let db = state.db.lock();
        let mut stmt = db.prepare(
            "SELECT path FROM versions GROUP BY path HAVING MAX(created_at) < ?1 AND SUM(reason='manual') = 0",
        )?;
        stmt.query_map([&cutoff], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut removed = 0;
    for path in paths {
        let p = Path::new(&path);
        let orphan = !p.try_exists().unwrap_or(true) && p.parent().is_some_and(|d| d.is_dir());
        if !orphan {
            continue;
        }
        let snaps: Vec<String> = {
            let db = state.db.lock();
            let mut stmt = db.prepare("SELECT snapshot FROM versions WHERE path=?1")?;
            let snaps = stmt.query_map([&path], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            removed += db.execute("DELETE FROM versions WHERE path=?1", [&path])?;
            snaps
        };
        for s in snaps {
            if let Err(e) = fs::remove_file(state.paths.versions().join(s))
                && e.kind() != io::ErrorKind::NotFound
            {
                log::warn!("Could not remove an orphaned file version: {e}");
            }
        }
    }
    Ok(removed)
}

/// Byte-for-byte comparison of two open files (stops at the first difference; no hashing, so
/// an unchanged save of a large file costs two sequential reads and no CPU-heavy digest).
pub(crate) fn same_content(a: &mut File, b: &mut File) -> Result<bool> {
    use std::io::Read;
    const CHUNK: usize = 64 * 1024;
    let (mut ba, mut bb) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let na = read_full(a, &mut ba)?;
        let nb = read_full(b, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
    fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < buf.len() {
            match f.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(n)
    }
}

/// Disk budget for all snapshots together. Above it the oldest automatic versions are removed
/// (never manual ones, and never the newest version of a file, which backs the in-place save).
pub const MAX_TOTAL_BYTES: i64 = 2 * 1024 * 1024 * 1024;

/// Ids and snapshot files to remove so the snapshots of all files fit in `budget` bytes.
fn over_budget(db: &Connection, budget: i64) -> Result<Vec<(i64, String)>> {
    let total: i64 = db.query_row("SELECT COALESCE(SUM(size), 0) FROM versions", [], |r| r.get(0))?;
    if total <= budget {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT id, snapshot, size FROM versions v WHERE reason != 'manual'
           AND id != (SELECT MAX(id) FROM versions w WHERE w.path = v.path) ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut excess = total - budget;
    let mut out = Vec::new();
    while excess > 0 {
        let Some(r) = rows.next()? else { break };
        excess -= r.get::<_, i64>(2)?;
        out.push((r.get(0)?, r.get(1)?));
    }
    Ok(out)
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
    let previous = {
        let db = state.db.lock();
        adopt_spellings(&db, path, &key)?;
        latest(&db, &key)?
    };
    let mut existing = None;
    if let Some((version, stored)) = previous
        && version.size == i64::try_from(meta.len())?
    {
        match File::open(base.join(stored)) {
            Ok(mut prior) => {
                if same_content(&mut source, &mut prior)? {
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
        let mut expired = expired(&tx, &key, limit)?;
        ensure!(
            reason != "restore" || !expired.iter().any(|(id, _)| *id == version.id),
            "Could not keep the current file before restoring. Increase the file history limit and try again."
        );
        for (id, _) in &expired {
            tx.execute("DELETE FROM versions WHERE id=?", [id])?;
        }
        if new_file.is_some() {
            for (id, stored) in over_budget(&tx, MAX_TOTAL_BYTES)? {
                tx.execute("DELETE FROM versions WHERE id=?", [id])?;
                expired.push((id, stored));
            }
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
    adopt_spellings(&db, path, &key)?;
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
    let revision = FileRevision::observe(path, None)?;
    save_file(path, None, revision, |out| {
        // Stage the selected bytes first: adding the undo version may prune this snapshot.
        io::copy(&mut File::open(stored).context("Could not open the saved version.")?, out)?;
        if path.try_exists()? {
            keep(state, path, "restore", None)?;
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

    #[test]
    fn budget_removes_oldest_automatic_versions_but_not_newest_or_manual() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE versions(id INTEGER PRIMARY KEY, path TEXT, snapshot TEXT, size INTEGER, reason TEXT);
            INSERT INTO versions VALUES (1,'a','1',100,'manual'),(2,'a','2',100,'save'),(3,'b','3',100,'save'),
            (4,'a','4',100,'save'),(5,'b','5',100,'ai-edit'),(6,'a','6',100,'save');").unwrap();
        let ids = |budget| over_budget(&db, budget).unwrap().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert!(ids(600).is_empty());
        assert_eq!(ids(500), vec![2]);
        assert_eq!(ids(350), vec![2, 3, 4]);
        // only manual (1) and the newest of each file (5, 6) are left even at budget 0
        assert_eq!(ids(0), vec![2, 3, 4]);
    }

    #[test]
    fn compares_file_contents() {
        let dir = std::env::temp_dir().join(format!("ob-cmp-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut other = big.clone();
        *other.last_mut().unwrap() ^= 1;
        for (name, data) in [("a", &big), ("b", &big), ("c", &other)] {
            fs::write(dir.join(name), data).unwrap();
        }
        fs::write(dir.join("d"), &big[..1000]).unwrap();
        let cmp = |x: &str, y: &str| same_content(&mut File::open(dir.join(x)).unwrap(), &mut File::open(dir.join(y)).unwrap()).unwrap();
        assert!(cmp("a", "b"));
        assert!(!cmp("a", "c"));
        assert!(!cmp("a", "d"));
        let _ = fs::remove_dir_all(dir);
    }
}
