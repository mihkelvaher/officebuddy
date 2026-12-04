//! Tauri commands for indexed folders and indexer control.

use super::{scan, IndexStatus};
use crate::{
    error::{msg, CmdResult},
    state::AppState,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRoot {
    pub id: i64,
    pub path: String,
    pub enabled: bool,
    pub files: i64,
    pub done: i64,
    pub errors: i64,
    /// Folder not reachable right now (drive unplugged, VPN off, moved/deleted); its index is kept.
    pub offline: bool,
    /// Files whose content is only in the cloud (found by name only).
    pub cloud_only: i64,
    /// End of the last complete check of the folder (RFC 3339).
    pub last_synced: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEstimate {
    pub files: u64,
    pub bytes: u64,
    pub seconds: u64,
}

const ROOT_SELECT: &str = "SELECT r.id, r.path, r.enabled,
        (SELECT count(*) FROM files f WHERE f.root_id = r.id),
        (SELECT count(*) FROM files f WHERE f.root_id = r.id AND f.status IN ('text', 'embedded', 'cloud')),
        (SELECT count(*) FROM files f WHERE f.root_id = r.id AND f.status = 'error'),
        r.offline,
        (SELECT count(*) FROM files f WHERE f.root_id = r.id AND f.status = 'cloud'),
        r.last_sync
     FROM roots r";

fn root_from_row(r: &rusqlite::Row) -> rusqlite::Result<IndexRoot> {
    Ok(IndexRoot {
        id: r.get(0)?,
        path: r.get(1)?,
        enabled: r.get::<_, i64>(2)? != 0,
        files: r.get(3)?,
        done: r.get(4)?,
        errors: r.get(5)?,
        offline: r.get::<_, i64>(6)? != 0,
        cloud_only: r.get(7)?,
        last_synced: r.get(8)?,
    })
}

pub fn list_roots(conn: &Connection) -> rusqlite::Result<Vec<IndexRoot>> {
    conn.prepare(&format!("{ROOT_SELECT} ORDER BY r.path"))?.query_map([], root_from_row)?.collect()
}

fn get_root(conn: &Connection, id: i64) -> rusqlite::Result<Option<IndexRoot>> {
    conn.query_row(&format!("{ROOT_SELECT} WHERE r.id = ?1"), [id], root_from_row).optional()
}

/// Outcome of adding a folder (pure DB logic, testable).
#[derive(Debug, PartialEq)]
pub enum AddOutcome {
    Added(i64),
    /// Already indexed, or inside an indexed folder: that root.
    Existing(i64),
}

pub fn add_root(conn: &Connection, path: &Path, data_dir: &Path) -> anyhow::Result<AddOutcome> {
    if !path.is_dir() {
        anyhow::bail!("This folder doesn’t exist.");
    }
    if path.starts_with(data_dir) {
        anyhow::bail!("This is OfficeBuddy’s own data folder. Please choose another folder.");
    }
    let roots: Vec<(i64, String, bool)> = conn
        .prepare("SELECT id, path, enabled FROM roots")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?
        .collect::<Result<_, _>>()?;
    for (id, p, enabled) in &roots {
        let rp = Path::new(p);
        if path == rp || path.starts_with(rp) {
            if !enabled && path == rp {
                conn.execute("UPDATE roots SET enabled = 1 WHERE id = ?1", [id])?;
            }
            return Ok(AddOutcome::Existing(*id));
        }
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO roots (path, added_at, enabled) VALUES (?1, ?2, 1)",
        params![path.to_string_lossy(), chrono::Utc::now().to_rfc3339()],
    )?;
    let new_id = tx.last_insert_rowid();
    // Folders inside the new one are absorbed: their files move over, nothing is re-read.
    for (id, p, _) in &roots {
        if Path::new(p).starts_with(path) {
            tx.execute("UPDATE files SET root_id = ?1 WHERE root_id = ?2", params![new_id, id])?;
            tx.execute("DELETE FROM roots WHERE id = ?1", [id])?;
        }
    }
    tx.commit()?;
    Ok(AddOutcome::Added(new_id))
}

pub fn remove_root(conn: &Connection, id: i64) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    scan::delete_root_files(&tx, id)?;
    tx.execute("DELETE FROM roots WHERE id = ?1", [id])?;
    tx.commit()?;
    crate::search::vectors::bump_generation();
    Ok(())
}

/// Rough time to index: text extraction + embedding on an average laptop CPU.
pub fn estimate_seconds(files: u64, bytes: u64) -> u64 {
    // ~0.05 s per file overhead; office files hold roughly 1 chunk of text per 6 KB on disk;
    // ~0.15 s per chunk to embed on CPU.
    let chunks = bytes as f64 / 6000.0;
    (files as f64 * 0.05 + chunks * 0.15).ceil() as u64
}

fn busy(conn: &Connection) {
    let _ = conn.busy_timeout(Duration::from_secs(5));
}

#[tauri::command]
pub fn list_index_roots(state: tauri::State<'_, Arc<AppState>>) -> CmdResult<Vec<IndexRoot>> {
    Ok(list_roots(&state.db.lock())?)
}

#[tauri::command]
pub async fn add_index_root(state: tauri::State<'_, Arc<AppState>>, path: String) -> CmdResult<IndexRoot> {
    let p = scan::canonical(Path::new(&path)).map_err(|_| msg("This folder doesn’t exist."))?;
    let data_dir = scan::canonical(&state.paths.root).unwrap_or_else(|_| state.paths.root.clone());
    let root = {
        let conn = state.db.lock();
        busy(&conn);
        let id = match add_root(&conn, &p, &data_dir)? {
            AddOutcome::Added(id) | AddOutcome::Existing(id) => id,
        };
        get_root(&conn, id)?.ok_or_else(|| msg("The folder couldn’t be added."))?
    };
    state.indexer.roots_changed();
    Ok(root)
}

#[tauri::command]
pub async fn remove_index_root(state: tauri::State<'_, Arc<AppState>>, id: i64) -> CmdResult<()> {
    {
        let conn = state.db.lock();
        busy(&conn);
        remove_root(&conn, id)?;
    }
    state.indexer.roots_changed();
    Ok(())
}

#[tauri::command]
pub fn index_status(state: tauri::State<'_, Arc<AppState>>) -> IndexStatus {
    state.indexer.status()
}

#[tauri::command]
pub fn set_index_paused(state: tauri::State<'_, Arc<AppState>>, paused: bool) {
    state.indexer.set_paused(paused);
}

#[tauri::command]
pub fn reindex_all(state: tauri::State<'_, Arc<AppState>>) {
    state.indexer.reindex_all();
}

#[tauri::command]
pub async fn estimate_folder(state: tauri::State<'_, Arc<AppState>>, path: String) -> CmdResult<FolderEstimate> {
    let p = scan::canonical(Path::new(&path)).map_err(|_| msg("This folder doesn’t exist."))?;
    let data_dir: PathBuf = scan::canonical(&state.paths.root).unwrap_or_else(|_| state.paths.root.clone());
    let est = tauri::async_runtime::spawn_blocking(move || {
        let found = scan::walk(&p, &data_dir, &|| false);
        let bytes: u64 = found.iter().map(|f| f.size as u64).sum();
        let files = found.len() as u64;
        FolderEstimate { files, bytes, seconds: estimate_seconds(files, bytes) }
    })
    .await
    .map_err(|e| msg(e.to_string()))?;
    Ok(est)
}
