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

/// Name/type/size rules for a file (size `None` = unknown, not checked).
pub fn accept_file(name: &str, size: Option<u64>) -> bool {
    if name.starts_with('.') || name.starts_with("~$") || is_secret_file(name) {
        return false;
    }
    let ext = ext_of(Path::new(name));
    crate::extract::supported(&ext) && size.is_none_or(|s| s <= size_limit(&ext))
}

/// Is `path` (somewhere under `root`) excluded by a skipped folder or hidden component?
pub fn excluded_under(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let mut cur = root.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (i, c) in comps.iter().enumerate() {
        cur.push(c);
        let name = c.as_os_str().to_string_lossy();
        if i + 1 < comps.len() && skip_dir(&cur, &name) {
            return true;
        }
        if i + 1 == comps.len() && (name.starts_with('.') || is_secret_file(&name)) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct Found {
    pub path: String,
    pub name: String,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
}

pub fn mtime_ms(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Walk `scope` (a folder or a single file) applying the skip rules.
/// `stop` is polled so a long walk can be abandoned.
pub fn walk(scope: &Path, data_dir: &Path, stop: &dyn Fn() -> bool) -> Vec<Found> {
    let mut out = Vec::new();
    let it = walkdir::WalkDir::new(scope).follow_links(false).into_iter().filter_entry(|e| {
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
        let Ok(e) = e else { continue };
        if !e.file_type().is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(md) = e.metadata() else { continue };
        if !accept_file(&name, Some(md.len())) {
            continue;
        }
        out.push(Found {
            path: e.path().to_string_lossy().into_owned(),
            ext: ext_of(e.path()),
            name,
            size: md.len() as i64,
            mtime: mtime_ms(&md),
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
    conn.execute(
        "INSERT INTO files (root_id, path, name, ext, size, mtime, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')",
        params![root_id, f.path, f.name, f.ext, f.size, f.mtime],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, '', '', ?2)",
        params![-id, name_row_text(lang, root, Path::new(&f.path))],
    )?;
    Ok(id)
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SyncStats {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
}

/// Bring the DB in line with disk for everything at or below `scope` inside root `root_id`.
/// Diff by path + size + mtime: new → insert (pending, name searchable at once), changed →
/// chunks cleared and re-queued, vanished → deleted. If the root folder itself is gone
/// (unplugged drive) nothing is deleted.
pub fn sync_scope(
    conn: &Connection,
    lang: &LangRegistry,
    root_id: i64,
    root: &Path,
    scope: &Path,
    data_dir: &Path,
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<SyncStats> {
    let stats = SyncStats::default();
    if !root.is_dir() {
        return Ok(stats);
    }
    let found = if scope.exists() && !excluded_under(root, scope) { walk(scope, data_dir, stop) } else { vec![] };
    if stop() {
        return Ok(stats);
    }
    let scope_s = scope.to_string_lossy().into_owned();
    // Retried as a whole while the database is busy (the walk above is not repeated).
    crate::indexer::process::retry_busy(|| apply_scope(conn, lang, root_id, root, &scope_s, &found))
}

fn apply_scope(conn: &Connection, lang: &LangRegistry, root_id: i64, root: &Path, scope_s: &str, found: &[Found]) -> anyhow::Result<SyncStats> {
    let mut stats = SyncStats::default();
    let prefix = format!("{}{}", scope_s.trim_end_matches(['/', '\\']), std::path::MAIN_SEPARATOR);
    let tx = crate::indexer::process::write_tx(conn)?;
    let mut existing: HashMap<String, (i64, i64, i64)> = HashMap::new();
    {
        let mut st = tx.prepare(
            "SELECT id, path, size, mtime FROM files
             WHERE root_id = ?1 AND (path = ?2 OR substr(path, 1, ?3) = ?4)",
        )?;
        let mut rows = st.query(params![root_id, scope_s, prefix.chars().count() as i64, prefix])?;
        while let Some(r) = rows.next()? {
            existing.insert(r.get(1)?, (r.get(0)?, r.get(2)?, r.get(3)?));
        }
    }
    for f in found {
        match existing.remove(&f.path) {
            Some((id, size, mtime)) => {
                if size != f.size || mtime != f.mtime {
                    clear_chunks(&tx, id)?;
                    tx.execute(
                        "UPDATE files SET size = ?2, mtime = ?3, status = 'pending', error = NULL WHERE id = ?1",
                        params![id, f.size, f.mtime],
                    )?;
                    stats.changed += 1;
                }
            }
            None => {
                // The same path might belong to another root row (shouldn't, roots don't nest).
                let other: Option<i64> =
                    tx.query_row("SELECT id FROM files WHERE path = ?1", [&f.path], |r| r.get(0)).optional()?;
                if other.is_none() {
                    insert_file(&tx, lang, root_id, root, f)?;
                    stats.added += 1;
                }
            }
        }
    }
    for (_, (id, _, _)) in existing {
        delete_file(&tx, id)?;
        stats.removed += 1;
    }
    tx.commit()?;
    Ok(stats)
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
