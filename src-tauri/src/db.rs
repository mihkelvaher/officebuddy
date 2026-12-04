//! SQLite storage (single file in officebuddy_data). WAL mode, FTS5 for keyword search.

use parking_lot::Mutex;
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;

pub type Db = Arc<Mutex<Connection>>;

const SCHEMA_VERSION: i64 = 5;

/// Per-connection settings, the same for the main connection and the background ones (the
/// indexer worker, search read connections). Before, secondary connections ran with SQLite's
/// default 2 MB cache and file-backed temp tables (bm25 ORDER BY, GROUP BY sorts hit the disk).
/// `journal_size_limit`: after a big write (first sync of 100k files) the WAL file is truncated
/// back to 64 MB at the next checkpoint instead of keeping its peak size on disk forever.
/// Not used: `mmap_size` (an I/O error on a mapped page crashes instead of returning an error)
/// and `PRAGMA optimize`/ANALYZE (with statistics SQLite stops using the partial `chunks_image`
/// index for the picture queue and scans every chunk: 2 ms → 140 ms at 300k chunks).
const CONN_PRAGMAS: &str = "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;
     PRAGMA temp_store=MEMORY; PRAGMA cache_size=-8000; PRAGMA journal_size_limit=67108864;";

pub fn open(path: &Path) -> anyhow::Result<Db> {
    let conn = Connection::open(path)?;
    conn.execute_batch(&format!("PRAGMA journal_mode=WAL; {CONN_PRAGMAS}"))?;
    migrate(&conn)?;
    Ok(Arc::new(Mutex::new(conn)))
}

/// Open an extra connection (for background workers) to the same file.
pub fn open_secondary(path: &Path) -> anyhow::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(CONN_PRAGMAS)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    #[test]
    fn secondary_connections_get_the_same_settings() {
        let dir = std::env::temp_dir().join(format!("ob-db-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sqlite");
        let main = super::open(&path).unwrap();
        let second = super::open_secondary(&path).unwrap();
        for c in [&*main.lock(), &second] {
            let get = |p: &str| c.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!(get("cache_size"), -8000);
            assert_eq!(get("temp_store"), 2, "MEMORY");
            assert_eq!(get("synchronous"), 1, "NORMAL");
            assert_eq!(get("journal_size_limit"), 64 * 1024 * 1024);
            assert_eq!(get("foreign_keys"), 1);
        }
        drop((main, second));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_v1_messages_fts_to_rowid_mapping() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(
            "PRAGMA user_version=1;
             INSERT INTO conversations VALUES ('c','t','x','x',0,0);
             INSERT INTO messages (id, conversation_id, ord, role, content, created_at) VALUES ('m1','c',1,'user','tere','x');
             INSERT INTO messages_fts (rowid, content, norm, conversation_id, message_id) VALUES (77,'tere','','c','m1');",
        )
        .unwrap();
        super::migrate(&c).unwrap();
        let r: i64 = c.query_row("SELECT fts_rowid FROM messages WHERE id='m1'", [], |r| r.get(0)).unwrap();
        assert_eq!(r, 77);
        super::migrate(&c).unwrap(); // idempotent
    }

    #[test]
    fn resumes_v1_after_the_fts_rowid_column_was_added() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(
            "PRAGMA user_version=1;
             INSERT INTO conversations VALUES ('c','t','x','x',0,0);
             INSERT INTO messages (id, conversation_id, ord, role, content, created_at) VALUES ('m','c',1,'user','old','x');
             INSERT INTO messages_fts (rowid, content, norm, conversation_id, message_id) VALUES (19,'old','','c','m');
             ALTER TABLE messages ADD COLUMN fts_rowid INTEGER;",
        ).unwrap();
        super::migrate(&c).unwrap();
        let recovered: i64 = c.query_row("SELECT fts_rowid FROM messages WHERE id='m'", [], |r| r.get(0)).unwrap();
        assert_eq!(recovered, 19);
    }

    #[test]
    fn migrates_v2_roots_to_freshness_columns() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(super::SCHEMA_V2).unwrap();
        c.execute_batch("PRAGMA user_version=2; INSERT INTO roots (path, added_at) VALUES ('/r', 'x');").unwrap();
        super::migrate(&c).unwrap();
        let (off, last): (i64, Option<String>) =
            c.query_row("SELECT offline, last_sync FROM roots", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((off, last), (0, None));
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, super::SCHEMA_VERSION);
    }

    #[test]
    fn migrates_v3_chunks_to_modality() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(super::SCHEMA_V2).unwrap();
        c.execute_batch(super::SCHEMA_V3).unwrap();
        c.execute_batch(
            "PRAGMA user_version=3; INSERT INTO roots (path, added_at) VALUES ('/r', 'x');
             INSERT INTO files (root_id, path, name, ext, size, mtime) VALUES (1, '/r/a.txt', 'a.txt', 'txt', 1, 1);
             INSERT INTO chunks (file_id, ord, text) VALUES (1, 0, 'tere');",
        )
        .unwrap();
        super::migrate(&c).unwrap();
        let m: String = c.query_row("SELECT modality FROM chunks", [], |r| r.get(0)).unwrap();
        assert_eq!(m, "text", "existing chunks are text");
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, super::SCHEMA_VERSION);
        super::migrate(&c).unwrap(); // idempotent
    }
    #[test]
    fn v4_presentation_locations_are_rebuilt_without_losing_searchable_text() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::migrate(&c).unwrap();
        c.execute_batch(
            "PRAGMA user_version=4;
             INSERT INTO roots (path, added_at) VALUES ('/r', 'x');
             INSERT INTO files (root_id, path, name, ext, size, mtime, status)
               VALUES (1, '/r/demo.pptx', 'demo.pptx', 'pptx', 1, 1, 'embedded');
             INSERT INTO chunks (file_id, ord, text, locator) VALUES (1, 0, 'old text', '{\"slide\":9}');"
        ).unwrap();
        super::migrate(&c).unwrap();
        let data: (String, String, Option<String>) = c.query_row(
            "SELECT f.status, c.text, c.locator FROM files f JOIN chunks c ON c.file_id=f.id",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        ).unwrap();
        assert_eq!(data, ("pending".into(), "old text".into(), None));
    }

    #[test]
    fn migration_survives_an_earlier_interrupted_run() {
        // Before migrations ran in one transaction, a crash (or a failing later step) could
        // leave the v3 columns added while user_version still said 2; every start then
        // failed with "duplicate column name".
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(super::SCHEMA_V2).unwrap();
        c.execute_batch("PRAGMA user_version=2; ALTER TABLE roots ADD COLUMN offline INTEGER NOT NULL DEFAULT 0;").unwrap();
        super::migrate(&c).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, super::SCHEMA_VERSION);
        c.prepare("SELECT offline, last_sync FROM roots").unwrap();
        c.prepare("SELECT modality FROM chunks").unwrap();
        // A database from a newer version keeps its version number.
        c.execute_batch("PRAGMA user_version=99").unwrap();
        super::migrate(&c).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 99);
    }

    #[test]
    fn failed_migration_step_rolls_back() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(super::SCHEMA_V1).unwrap();
        c.execute_batch(super::SCHEMA_V2).unwrap();
        // v4 can't be applied (a conflicting object named like its index): nothing of v3/v4
        // may stay behind half-done.
        c.execute_batch("PRAGMA user_version=2; CREATE TABLE chunks_image (x);").unwrap();
        assert!(super::migrate(&c).is_err());
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 2);
        assert!(c.prepare("SELECT offline FROM roots").is_err(), "v3 rolled back with v4");
        c.execute_batch("DROP TABLE chunks_image;").unwrap();
        super::migrate(&c).unwrap();
        c.prepare("SELECT offline, last_sync FROM roots").unwrap();
    }
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v >= SCHEMA_VERSION {
        // Up to date (or written by a newer version: never lower its user_version).
        return Ok(());
    }
    // One transaction: a crash or a failing step leaves the database at its old version
    // instead of half-migrated (a re-run of `ALTER TABLE … ADD COLUMN` would then fail forever).
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // Re-read under the write lock: another instance may have migrated meanwhile.
    let v: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v >= SCHEMA_VERSION {
        return Ok(());
    }
    if v < 1 {
        tx.execute_batch(SCHEMA_V1)?; // CREATE … IF NOT EXISTS: idempotent
    }
    if v < 2 {
        // messages_fts rows are keyed by `messages.fts_rowid`, so deletes don't scan the
        // UNINDEXED message_id / conversation_id columns.
        apply(&tx, SCHEMA_V2)?;
    }
    if v < 3 {
        // Index freshness: roots on unreachable drives keep their data and are marked offline;
        // `last_sync` = end of the last complete reconcile walk (shown in the UI).
        apply(&tx, SCHEMA_V3)?;
    }
    if v < 4 {
        // Image search: a chunk is either text or one picture (an image file, or a picture
        // inside a docx/pptx); picture chunks have empty text and a vector from the projector.
        apply(&tx, SCHEMA_V4)?;
    }
    if v < 5 {
        // Older indexes used slide part names as positions. Keep the searchable text while
        // the worker rebuilds those locations in display order, including after reconnect.
        tx.execute_batch(
            "UPDATE chunks SET locator = NULL WHERE modality = 'text'
               AND file_id IN (SELECT id FROM files WHERE ext = 'pptx');
             UPDATE files SET status = 'pending'
               WHERE ext = 'pptx' AND status IN ('text', 'embedded');"
        )?;
    }
    tx.execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION}"))?;
    tx.commit()?;
    Ok(())
}

/// Run a migration script statement by statement, skipping `ALTER TABLE t ADD COLUMN c` when
/// the column is already there (a database left half-migrated by an older version). Scripts
/// must not contain `;` inside comments or strings.
fn apply(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    for stmt in sql.split(';') {
        let words: Vec<&str> = stmt
            .lines()
            .filter(|l| !l.trim_start().starts_with("--"))
            .flat_map(str::split_whitespace)
            .take(6)
            .collect();
        if words.is_empty() {
            continue;
        }
        if let [a, t, table, add, c, column] = words.as_slice() {
            let is_add = a.eq_ignore_ascii_case("alter")
                && t.eq_ignore_ascii_case("table")
                && add.eq_ignore_ascii_case("add")
                && c.eq_ignore_ascii_case("column");
            if is_add && has_column(conn, table, column)? {
                continue;
            }
        }
        conn.execute_batch(stmt)?;
    }
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2 COLLATE NOCASE",
        [table, column],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

const SCHEMA_V2: &str = r#"
ALTER TABLE messages ADD COLUMN fts_rowid INTEGER;
UPDATE messages SET fts_rowid = (SELECT f.rowid FROM messages_fts f WHERE f.message_id = messages.id LIMIT 1);
"#;

const SCHEMA_V3: &str = r#"
ALTER TABLE roots ADD COLUMN offline INTEGER NOT NULL DEFAULT 0;
ALTER TABLE roots ADD COLUMN last_sync TEXT;
"#;

const SCHEMA_V4: &str = r#"
ALTER TABLE chunks ADD COLUMN modality TEXT NOT NULL DEFAULT 'text'; -- text|image
CREATE INDEX IF NOT EXISTS chunks_image ON chunks(embed_model) WHERE modality = 'image';
"#;

const SCHEMA_V1: &str = r#"
-- Folders the user chose to index ("indexed roots").
CREATE TABLE IF NOT EXISTS roots (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE,
  added_at TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1
);

-- One row per indexed file.
CREATE TABLE IF NOT EXISTS files (
  id INTEGER PRIMARY KEY,
  root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
  path TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  ext TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime INTEGER NOT NULL,
  content_hash TEXT,
  status TEXT NOT NULL DEFAULT 'pending', -- pending|text|embedded|skipped|error|cloud|locked (v3)
  error TEXT,
  indexed_at TEXT
);
CREATE INDEX IF NOT EXISTS files_root ON files(root_id);
CREATE INDEX IF NOT EXISTS files_status ON files(status, mtime);

-- Key/value metadata (index fingerprint etc).
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);

-- Text chunks of files. `locator` = page / sheet / slide / line hint (JSON).
CREATE TABLE IF NOT EXISTS chunks (
  id INTEGER PRIMARY KEY,
  file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  ord INTEGER NOT NULL,
  text TEXT NOT NULL,
  locator TEXT,
  embedding BLOB,          -- f16 little-endian, normalized; NULL until embedded
  embed_model TEXT
);
CREATE INDEX IF NOT EXISTS chunks_file ON chunks(file_id);

-- Keyword index. `norm` = language-module normalized text (stems/lemmas), `text` = raw.
CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
  text, norm, name, content='', contentless_delete=1, tokenize='unicode61 remove_diacritics 0'
);

-- Conversations & messages.
CREATE TABLE IF NOT EXISTS conversations (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  pinned INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  ord INTEGER NOT NULL,
  role TEXT NOT NULL,       -- user|assistant|tool|system
  content TEXT NOT NULL,    -- plain text shown to user
  payload TEXT,             -- JSON: tool calls, attachments, context chips, edit proposals
  created_at TEXT NOT NULL,
  embedding BLOB
);
CREATE INDEX IF NOT EXISTS messages_conv ON messages(conversation_id, ord);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
  content, norm, conversation_id UNINDEXED, message_id UNINDEXED, tokenize='unicode61 remove_diacritics 0'
);

-- Simple long-term memory: facts the assistant should remember about user/work.
CREATE TABLE IF NOT EXISTS memories (
  id INTEGER PRIMARY KEY,
  text TEXT NOT NULL,
  created_at TEXT NOT NULL,
  source TEXT              -- 'user' | 'assistant'
);

-- Glossary: domain terms the model doesn't know.
CREATE TABLE IF NOT EXISTS glossary (
  id INTEGER PRIMARY KEY,
  term TEXT NOT NULL UNIQUE COLLATE NOCASE,
  definition TEXT NOT NULL,
  aliases TEXT,            -- comma separated
  created_at TEXT NOT NULL
);

-- File versions (snapshots stored under officebuddy_data/versions).
CREATE TABLE IF NOT EXISTS versions (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL,
  snapshot TEXT NOT NULL,  -- relative path under versions/
  size INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  reason TEXT NOT NULL,    -- 'save' | 'ai-edit' | 'manual' | 'restore'
  label TEXT
);
CREATE INDEX IF NOT EXISTS versions_path ON versions(path, created_at);
"#;
