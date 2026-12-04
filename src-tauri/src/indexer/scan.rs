//! Walking folders and keeping the `files` table (plus file-name FTS rows) in sync with disk.

use crate::lang::LangRegistry;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MIB: u64 = 1024 * 1024;

/// Folder names never walked (developer/system clutter).
const SKIP_DIRS: &[&str] = &[
    "node_modules", "__pycache__", "venv", "$RECYCLE.BIN", "System Volume Information",
    "officebuddy_data", "bower_components", "site-packages",
];
/// Skipped only directly inside the user's home folder.
const SKIP_HOME_DIRS: &[&str] = &["Library", "AppData"];

pub fn size_limit(ext: &str) -> u64 {
    if ext == "pdf" { 200 * MIB } else { 50 * MIB }
}

pub fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

pub fn skip_dir(path: &Path, name: &str) -> bool {
    if name.starts_with('.') || SKIP_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name)) {
        return true;
    }
    if SKIP_HOME_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name)) {
        if let (Some(parent), Some(home)) = (path.parent(), home_dir()) {
            return parent == home;
        }
    }
    false
}

/// Files that typically hold credentials or keys (never indexed, never shown to the assistant).
pub fn is_secret_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const EXACT: &[&str] = &[".npmrc", ".netrc", "_netrc", ".git-credentials", ".pgpass", ".htpasswd", "known_hosts", "authorized_keys"];
    const EXTS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".kdbx", ".ppk", ".gpg", ".asc", ".ovpn"];
    n.starts_with(".env")
        || n.starts_with("id_rsa")
        || n.starts_with("id_dsa")
        || n.starts_with("id_ecdsa")
        || n.starts_with("id_ed25519")
        || (n.starts_with("credentials") && n.ends_with(".json"))
        || n.starts_with("client_secret") && n.ends_with(".json")
        || n == "credentials"
        || EXACT.contains(&n.as_str())
        || EXTS.iter().any(|e| n.ends_with(e))
}

/// Files that are being written or are scratch copies: Office owner/lock files (`~$x.docx`),
/// Word temp files (`~WRL0001.tmp`), editor backups (`x.txt~`), partial downloads
/// (`.crdownload`, `.part`, `.partial`, `.download`) and `.tmp` files. (Most are also caught by
/// the supported-type list; this keeps the rule explicit.)
pub fn is_temp_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const EXTS: &[&str] = &[".tmp", ".temp", ".crdownload", ".part", ".partial", ".download", ".opdownload", ".!ut"];
    n.starts_with("~$") || n.starts_with("~wrl") || n.ends_with('~') || EXTS.iter().any(|e| n.ends_with(e))
}

/// Name/type/size rules for a file (size `None` = unknown, not checked).
pub fn accept_file(name: &str, size: Option<u64>) -> bool {
    if name.starts_with('.') || is_temp_file(name) || is_secret_file(name) {
        return false;
    }
    let ext = ext_of(Path::new(name));
    (crate::extract::supported(&ext) || crate::imaging::is_image_ext(&ext)) && size.is_none_or(|s| s <= size_limit(&ext))
}

/// Is `path` (somewhere under `root`) excluded by a skipped folder or hidden component?
pub fn excluded_under(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let mut cur = root.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (i, c) in comps.iter().enumerate() {
        cur.push(c);
        let name = c.as_os_str().to_string_lossy();
        // The path itself may be a skipped folder (a watcher event for `node_modules`).
        if skip_dir(&cur, &name) {
            return true;
        }
        if i + 1 == comps.len() && is_secret_file(&name) {
            return true;
        }
    }
    false
}

/// Watcher paths and queued files can acquire a directory link after the original walk.
pub(crate) fn within_root(root: &Path, path: &Path) -> std::io::Result<bool> {
    if !path.starts_with(root) || excluded_under(root, path) {
        return Ok(false);
    }
    let resolved = canonical(path)?;
    if !resolved.starts_with(root) || excluded_under(root, &resolved) {
        return Ok(false);
    }
    if resolved != path {
        // Canonicalization may also correct spelling or casing. Permit those differences,
        // but apply the walk's no-links rule to every component below the selected root.
        for ancestor in path.ancestors().take_while(|p| p.starts_with(root)) {
            if std::fs::symlink_metadata(ancestor)?.file_type().is_symlink() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(crate) fn checked_metadata(root: &Path, path: &Path) -> std::io::Result<std::fs::Metadata> {
    if !within_root(root, path)? {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "File is outside the indexed folder."));
    }
    std::fs::metadata(path)
}

#[derive(Debug, Clone)]
pub struct Found {
    pub path: String,
    pub name: String,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
    /// Cloud-only placeholder (OneDrive Files On-Demand, iCloud/File Provider dataless file):
    /// the name is indexed, the content is never read (reading would download it).
    pub cloud: bool,
}

/// Windows file attributes that mark a cloud placeholder whose data is not on this disk.
#[cfg_attr(not(windows), allow(dead_code))]
const WIN_CLOUD_ATTRS: u32 = 0x0040_0000 /* RECALL_ON_DATA_ACCESS */ | 0x0004_0000 /* RECALL_ON_OPEN */ | 0x1000 /* OFFLINE */;
/// macOS `st_flags` bit of a "dataless" file (File Provider / iCloud Drive evicted file).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const SF_DATALESS: u32 = 0x4000_0000;

/// Is this file's content only in the cloud (opening/reading it would start a download)?
/// Uses metadata only; never opens the file.
pub fn is_cloud_only(md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return md.file_attributes() & WIN_CLOUD_ATTRS != 0;
    }
    #[cfg(target_os = "macos")]
    {
        #[allow(deprecated)]
        use std::os::macos::fs::MetadataExt;
        return md.st_flags() & SF_DATALESS != 0;
    }
    #[allow(unreachable_code)]
    {
        let _ = md;
        false
    }
}

/// Root on a network share or external/removable drive (heuristic, no OS calls): changes made
/// by other computers are often not reported by the file watcher there, and the drive can go
/// away, so it is reconciled more often. Windows: UNC paths and drive letters other than the
/// system drive; macOS: anything under /Volumes.
pub fn likely_remote(root: &Path) -> bool {
    let s = root.to_string_lossy();
    if cfg!(windows) {
        if s.starts_with(r"\\") || s.starts_with("//") {
            return true;
        }
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        return s.len() >= 2 && s.as_bytes()[1] == b':' && !s[..2].eq_ignore_ascii_case(&sys[..sys.len().min(2)]);
    }
    s.starts_with("/Volumes/")
}

pub fn mtime_ms(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Result of walking a scope.
#[derive(Debug, Default)]
pub struct Walked {
    pub found: Vec<Found>,
    /// Folders (or the scope itself) that could not be read (permissions, a network hiccup):
    /// indexed files below them are kept as they are instead of being treated as deleted.
    pub unreadable: Vec<PathBuf>,
}

/// Walk `scope` (a folder or a single file) applying the skip rules.
/// `stop` is polled so a long walk can be abandoned.
pub fn walk(scope: &Path, data_dir: &Path, stop: &dyn Fn() -> bool) -> Vec<Found> {
    walk_full(scope, data_dir, stop).found
}

/// Like [`walk`], also reporting unreadable folders. Symbolic links / junctions are not
/// followed (no loops, no double indexing); only file metadata is read (stat-only).
pub fn walk_full(scope: &Path, data_dir: &Path, stop: &dyn Fn() -> bool) -> Walked {
    let mut out = Walked::default();
    // `follow_root_links(false)`: a scope that is itself a link (a watcher event for a new
    // symlink inside a root) must not be walked into a folder outside the root.
    let it = walkdir::WalkDir::new(scope).follow_links(false).follow_root_links(false).into_iter().filter_entry(|e| {
        if e.path().starts_with(data_dir) {
            return false;
        }
        if e.depth() > 0 && e.file_type().is_dir() {
            return !skip_dir(e.path(), &e.file_name().to_string_lossy());
        }
        true
    });
    for (n, e) in it.enumerate() {
        if n % 256 == 0 && stop() {
            break;
        }
        let e = match e {
            Ok(e) => e,
            Err(err) => {
                // A folder we can't list: keep what we know about it.
                let gone = err.io_error().is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound);
                if let (Some(p), false) = (err.path(), gone) {
                    out.unreadable.push(p.to_path_buf());
                }
                continue;
            }
        };
        if !e.file_type().is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(md) = e.metadata() else { continue };
        if !accept_file(&name, Some(md.len())) {
            continue;
        }
        out.found.push(Found {
            path: e.path().to_string_lossy().into_owned(),
            ext: ext_of(e.path()),
            name,
            size: md.len() as i64,
            mtime: mtime_ms(&md),
            cloud: is_cloud_only(&md),
        });
    }
    out
}

/// FTS `name` column for a file's name row: folded name, its language terms, and the words of
/// the folder path (starting at the indexed folder's own name).
pub fn name_row_text(lang: &LangRegistry, root: &Path, path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let base = root.parent().unwrap_or(root);
    let folder = path
        .parent()
        .and_then(|p| p.strip_prefix(base).ok())
        .map(|p| p.to_string_lossy().replace(['/', '\\'], " "))
        .unwrap_or_default();
    format!("{} {} {}", crate::lang::fold(&name), lang.normalize(&stem), crate::lang::fold(&folder))
}

/// Remove a file's chunk rows (and their FTS rows), keeping the file and its name row.
pub fn clear_chunks(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE file_id = ?1)", [file_id])?;
    conn.execute("DELETE FROM chunks WHERE file_id = ?1", [file_id])?;
    Ok(())
}

/// Remove a file completely (FTS rows, chunks, name row, file row).
pub fn delete_file(conn: &Connection, file_id: i64) -> rusqlite::Result<()> {
    clear_chunks(conn, file_id)?;
    conn.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [-file_id])?;
    conn.execute("DELETE FROM files WHERE id = ?1", [file_id])?;
    Ok(())
}

/// Remove all files of a root (used when the root is removed).
pub fn delete_root_files(conn: &Connection, root_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM chunks_fts WHERE rowid IN
           (SELECT c.id FROM chunks c JOIN files f ON f.id = c.file_id WHERE f.root_id = ?1)",
        [root_id],
    )?;
    conn.execute("DELETE FROM chunks_fts WHERE rowid IN (SELECT -id FROM files WHERE root_id = ?1)", [root_id])?;
    conn.execute("DELETE FROM chunks WHERE file_id IN (SELECT id FROM files WHERE root_id = ?1)", [root_id])?;
    conn.execute("DELETE FROM files WHERE root_id = ?1", [root_id])?;
    Ok(())
}

pub fn insert_file(conn: &Connection, lang: &LangRegistry, root_id: i64, root: &Path, f: &Found) -> rusqlite::Result<i64> {
    insert_file_named(conn, root_id, f, &name_row_text(lang, root, Path::new(&f.path)))
}

/// [`insert_file`] with the name row computed beforehand (outside the write transaction).
fn insert_file_named(conn: &Connection, root_id: i64, f: &Found, name_row: &str) -> rusqlite::Result<i64> {
    conn.prepare_cached(
        "INSERT INTO files (root_id, path, name, ext, size, mtime, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![root_id, f.path, f.name, f.ext, f.size, f.mtime, if f.cloud { "cloud" } else { "pending" }])?;
    let id = conn.last_insert_rowid();
    conn.prepare_cached("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, '', '', ?2)")?
        .execute(params![-id, name_row])?;
    Ok(id)
}

/// New files are inserted in write transactions of this many files after the diff itself is
/// committed. The first sync of a 100k-file folder took the write lock for 2.2 s in one go on
/// a fast Mac (several times that on an HDD laptop: longer than the 5 s busy timeout of the
/// app's other writers, e.g. saving a chat message); now each lock lasts ~50 ms.
const INSERT_BATCH: usize = 2000;

/// A file was renamed or moved: point its row at the new path and keep its text and vectors
/// (nothing is read or embedded again). The name row is rebuilt; if the file name changed,
/// the chunks' FTS rows are rebuilt too (their `name` column holds the file name).
pub fn move_file(conn: &Connection, lang: &LangRegistry, id: i64, root_id: i64, root: &Path, f: &Found) -> rusqlite::Result<()> {
    let (old_name, status): (String, String) =
        conn.query_row("SELECT name, status FROM files WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let status = if status == "cloud" && !f.cloud { "pending".to_string() } else { status };
    conn.execute(
        "UPDATE files SET root_id = ?2, path = ?3, name = ?4, ext = ?5, status = ?6 WHERE id = ?1",
        params![id, root_id, f.path, f.name, f.ext, status],
    )?;
    conn.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [-id])?;
    conn.execute(
        "INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, '', '', ?2)",
        params![-id, name_row_text(lang, root, Path::new(&f.path))],
    )?;
    if old_name != f.name {
        let rows: Vec<(i64, String)> = conn
            .prepare_cached("SELECT id, text FROM chunks WHERE file_id = ?1")?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let name = crate::lang::fold(&f.name);
        for (cid, text) in rows {
            conn.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [cid])?;
            conn.execute(
                "INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, ?2, ?3, ?4)",
                params![cid, text, lang.normalize(&text), name],
            )?;
        }
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SyncStats {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// Renamed/moved files whose text and vectors were kept.
    pub moved: usize,
    /// The root folder is not reachable (unplugged drive, VPN off, deleted): nothing changed.
    pub offline: bool,
    /// A pause interrupted the walk before it could be committed.
    pub interrupted: bool,
}

/// Bring the DB in line with disk for everything at or below `scope` inside root `root_id`.
/// Diff by path + size + mtime: new → insert (pending, name searchable at once), changed →
/// chunks cleared and re-queued, vanished → deleted, renamed/moved → row re-pointed. If the
/// root folder itself is gone (unplugged drive) nothing is deleted and `offline` is set.
pub fn sync_scope(
    conn: &Connection,
    lang: &LangRegistry,
    root_id: i64,
    root: &Path,
    scope: &Path,
    data_dir: &Path,
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<SyncStats> {
    sync_scopes(conn, lang, root_id, root, &[scope.to_path_buf()], data_dir, stop)
}

/// [`sync_scope`] for several scopes of one root in one transaction, so a file moved from one
/// scope to another (two watcher events) is recognized as a move.
pub fn sync_scopes(
    conn: &Connection,
    lang: &LangRegistry,
    root_id: i64,
    root: &Path,
    scopes: &[PathBuf],
    data_dir: &Path,
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<SyncStats> {
    if !root.is_dir() {
        return Ok(SyncStats { offline: true, ..Default::default() });
    }
    // Once a stop was requested the walk is incomplete, even if the flag flips back before the
    // check below (a partial walk would delete everything it didn't reach).
    let stopped = std::cell::Cell::new(false);
    let stop = || {
        if !stopped.get() && stop() {
            stopped.set(true);
        }
        stopped.get()
    };
    let mut walked = Walked::default();
    let mut listings: HashMap<PathBuf, std::collections::HashSet<std::ffi::OsString>> = HashMap::new();
    // Rows are looked up under the scopes as reported and as spelled on disk.
    let mut db_scopes: Vec<PathBuf> = Vec::with_capacity(scopes.len());
    for scope in scopes {
        db_scopes.push(scope.clone());
        // A vanished or excluded scope counts as empty: its rows are removed.
        if scope.exists() && !excluded_under(root, scope) {
            let actual = on_disk_spelling(root, scope, &mut listings);
            if actual != *scope {
                if excluded_under(root, &actual) {
                    continue;
                }
                db_scopes.push(actual.clone());
            }
            match within_root(root, &actual) {
                Ok(true) => {
                    let w = walk_full(&actual, data_dir, &stop);
                    walked.found.extend(w.found);
                    walked.unreadable.extend(w.unreadable);
                }
                Ok(false) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => walked.unreadable.push(actual),
            }
        }
        if stop() {
            return Ok(SyncStats { interrupted: true, ..Default::default() });
        }
    }
    // The drive went away during the walk: missing files are not deletions.
    if !root.is_dir() {
        return Ok(SyncStats { offline: true, ..Default::default() });
    }
    let scopes_s: Vec<String> = db_scopes.iter().map(|s| s.to_string_lossy().into_owned()).collect();
    // Retried as a whole while the database is busy (the walk above is not repeated).
    crate::indexer::process::retry_busy(|| apply_scopes(conn, lang, root_id, root, &scopes_s, &walked))
}

/// On a case-insensitive file system (Windows, macOS) a path reported with an old spelling
/// ("Report.docx" after renaming it to "report.docx") still exists; walking it would index the
/// file a second time under the old spelling. Returns the scope with its last component as
/// stored on disk (unchanged when it matches exactly or can't be determined).
fn on_disk_spelling(root: &Path, scope: &Path, listings: &mut HashMap<PathBuf, std::collections::HashSet<std::ffi::OsString>>) -> PathBuf {
    let (Some(parent), Some(name)) = (scope.parent(), scope.file_name()) else { return scope.to_path_buf() };
    if scope == root || !scope.starts_with(root) {
        return scope.to_path_buf();
    }
    let names = listings.entry(parent.to_path_buf()).or_insert_with(|| {
        std::fs::read_dir(parent).map(|rd| rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect()).unwrap_or_default()
    });
    if names.is_empty() || names.contains(name) {
        return scope.to_path_buf();
    }
    let lower = name.to_string_lossy().to_lowercase();
    let mut same = names.iter().filter(|n| n.to_string_lossy().to_lowercase() == lower);
    match (same.next(), same.next()) {
        (Some(actual), None) => parent.join(actual),
        _ => scope.to_path_buf(),
    }
}

fn under(path: &str, dir: &str) -> bool {
    path == dir
        || path.strip_prefix(dir.trim_end_matches(['/', '\\'])).is_some_and(|r| r.starts_with(['/', '\\']))
}

/// Rows at or below a scope: `?2` = the scope, `[?3, ?4)` = everything starting with
/// "scope + separator" as a range on the unique `path` index (no scan of the root's files per
/// scope; a watcher batch can hold thousands of scopes). `+root_id` keeps SQLite from
/// choosing the `files_root` index instead.
pub(crate) const EXISTING_UNDER_SCOPE: &str = "SELECT id, path, size, mtime, status FROM files
     WHERE (path = ?2 OR (path >= ?3 AND path < ?4)) AND +root_id = ?1";

/// Smallest string greater than every string starting with `prefix` (which ends in an ASCII
/// separator; text compares bytewise).
fn prefix_end(prefix: &str) -> String {
    let mut s = prefix.to_string();
    let last = s.pop().expect("prefix ends with a separator");
    s.push((last as u8 + 1) as char);
    s
}

struct Existing {
    id: i64,
    size: i64,
    mtime: i64,
    status: String,
}

pub(crate) fn apply_scopes(conn: &Connection, lang: &LangRegistry, root_id: i64, root: &Path, scopes: &[String], walked: &Walked) -> anyhow::Result<SyncStats> {
    let mut stats = SyncStats::default();
    let tx = crate::indexer::process::write_tx(conn)?;
    let mut existing: HashMap<String, Existing> = HashMap::new();
    {
        let mut st = tx.prepare(EXISTING_UNDER_SCOPE)?;
        for scope_s in scopes {
            let prefix = format!("{}{}", scope_s.trim_end_matches(['/', '\\']), std::path::MAIN_SEPARATOR);
            let mut rows = st.query(params![root_id, scope_s, prefix, prefix_end(&prefix)])?;
            while let Some(r) = rows.next()? {
                existing.insert(r.get(1)?, Existing { id: r.get(0)?, size: r.get(2)?, mtime: r.get(3)?, status: r.get(4)? });
            }
        }
    }
    // Files below folders we couldn't read are left alone.
    let unreadable: Vec<String> = walked.unreadable.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if !unreadable.is_empty() {
        existing.retain(|path, _| !unreadable.iter().any(|u| under(path, u)));
    }
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut new_files: Vec<&Found> = Vec::new();
    for f in &walked.found {
        if !seen.insert(f.path.as_str()) {
            continue;
        }
        match existing.remove(&f.path) {
            Some(e) => {
                if e.size != f.size || e.mtime != f.mtime {
                    clear_chunks(&tx, e.id)?;
                    tx.execute(
                        "UPDATE files SET size = ?2, mtime = ?3, status = ?4, error = NULL WHERE id = ?1",
                        params![e.id, f.size, f.mtime, if f.cloud { "cloud" } else { "pending" }],
                    )?;
                    stats.changed += 1;
                } else if e.status == "cloud" && !f.cloud {
                    // Downloaded ("always keep on this device"): now its text can be read.
                    tx.execute("UPDATE files SET status = 'pending', error = NULL WHERE id = ?1", [e.id])?;
                    stats.changed += 1;
                }
                // Indexed earlier and now cloud-only ("free up space"): the text stays valid.
            }
            None => new_files.push(f),
        }
    }
    // Renames/moves: a vanished file and a new one with the same size, mtime and type, and the
    // same name or the same folder (renaming/moving keeps the modification time).
    let mut vanished: HashMap<(i64, i64), Vec<String>> = HashMap::new();
    for (path, e) in &existing {
        vanished.entry((e.size, e.mtime)).or_default().push(path.clone());
    }
    let mut to_insert: Vec<&Found> = Vec::new();
    for f in new_files {
        let other: Option<i64> = tx.query_row("SELECT id FROM files WHERE path = ?1", [&f.path], |r| r.get(0)).optional()?;
        if other.is_some() {
            continue; // belongs to another root row (roots don't nest)
        }
        let fp = Path::new(&f.path);
        let candidates: Vec<String> = vanished
            .get(&(f.size, f.mtime))
            .map(|v| {
                v.iter()
                    .filter(|old| {
                        let op = Path::new(old.as_str());
                        ext_of(op) == f.ext && (op.file_name() == fp.file_name() || op.parent() == fp.parent())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if candidates.len() == 1 {
            let old = &candidates[0];
            if let Some(e) = existing.remove(old) {
                if let Some(v) = vanished.get_mut(&(f.size, f.mtime)) {
                    v.retain(|p| p != old);
                }
                move_file(&tx, lang, e.id, root_id, root, f)?;
                stats.moved += 1;
                continue;
            }
        }
        to_insert.push(f);
    }
    for (_, e) in existing {
        delete_file(&tx, e.id)?;
        stats.removed += 1;
    }
    tx.commit()?;
    // New files are independent rows: inserting them in several short transactions can't
    // leave anything inconsistent (a crash in between just leaves the rest for the next walk).
    for batch in to_insert.chunks(INSERT_BATCH) {
        // Language analysis of the names is CPU work: done before taking the write lock.
        let names: Vec<String> = batch.iter().map(|f| name_row_text(lang, root, Path::new(&f.path))).collect();
        let tx = crate::indexer::process::write_tx(conn)?;
        for (f, name) in batch.iter().zip(&names) {
            insert_file_named(&tx, root_id, f, name)?;
        }
        tx.commit()?;
        stats.added += batch.len();
    }
    Ok(stats)
}

/// Mark a root reachable / unreachable. Returns true if the flag changed.
pub fn set_root_offline(conn: &Connection, root_id: i64, offline: bool) -> rusqlite::Result<bool> {
    Ok(conn.execute("UPDATE roots SET offline = ?2 WHERE id = ?1 AND offline != ?2", params![root_id, offline as i64])? > 0)
}

/// A complete reconcile walk of the root finished now.
pub fn set_root_synced(conn: &Connection, root_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE roots SET last_sync = ?2, offline = 0 WHERE id = ?1",
        params![root_id, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

/// Make an absolute, canonical path string (no `\\?\` prefix on Windows).
pub fn canonical(p: &Path) -> std::io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{rest}")));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_rules() {
        assert!(skip_dir(Path::new("/x/.git"), ".git"));
        assert!(skip_dir(Path::new("/x/node_modules"), "node_modules"));
        assert!(!skip_dir(Path::new("/x/Documents/Library"), "Library"));
        assert!(accept_file("report.docx", Some(10)));
        assert!(!accept_file("~$report.docx", Some(10)));
        assert!(!accept_file(".hidden.txt", Some(10)));
        assert!(!accept_file("big.txt", Some(51 * MIB)));
        assert!(accept_file("big.pdf", Some(150 * MIB)));
        assert!(!accept_file("photo.exe", Some(1)));
        assert!(accept_file("photo.JPG", Some(10)) && accept_file("scan.tiff", Some(10)));
        assert!(!accept_file("photo.heic", Some(10)), "HEIC needs libheif: not indexed");
        let root = Path::new("/r");
        assert!(excluded_under(root, Path::new("/r/a/node_modules/x.txt")));
        assert!(excluded_under(root, Path::new("/r/.git/x.txt")));
        assert!(!excluded_under(root, Path::new("/r/a/b.txt")));
        assert!(excluded_under(root, Path::new("/elsewhere/b.txt")));
        for secret in ["id_rsa", "id_ed25519.pub", "server.PEM", "my.key", "credentials-prod.json", ".npmrc", ".netrc", ".git-credentials", ".env.local"] {
            assert!(is_secret_file(secret), "{secret}");
            assert!(excluded_under(root, &Path::new("/r/a").join(secret)), "{secret}");
        }
        assert!(!is_secret_file("keynote.txt") && !is_secret_file("credentials.docx"));
    }
}
