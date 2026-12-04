//! SQLite storage (single file in officebuddy_data). WAL mode, FTS5 for keyword search.

use parking_lot::Mutex;
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;

pub type Db = Arc<Mutex<Connection>>;

const SCHEMA_VERSION: i64 = 4;

pub fn open(path: &Path) -> anyhow::Result<Db> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
         PRAGMA temp_store=MEMORY; PRAGMA cache_size=-8000; PRAGMA busy_timeout=5000;",
    )?;
    migrate(&conn)?;
    Ok(Arc::new(Mutex::new(conn)))
}

/// Open an extra connection (for background workers) to the same file.
pub fn open_secondary(path: &Path) -> anyhow::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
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
        assert_eq!(v, 4);
        super::migrate(&c).unwrap(); // idempotent
    }
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v < 1 {
        conn.execute_batch(SCHEMA_V1)?;
    }
    if v < 2 {
        // messages_fts rows are keyed by `messages.fts_rowid`, so deletes don't scan the
        // UNINDEXED message_id / conversation_id columns.
        conn.execute_batch(SCHEMA_V2)?;
    }
    if v < 3 {
        // Index freshness: roots on unreachable drives keep their data and are marked offline;
        // `last_sync` = end of the last complete reconcile walk (shown in the UI).
        conn.execute_batch(SCHEMA_V3)?;
    }
    if v < 4 {
        // Image search: a chunk is either text or one picture (an image file, or a picture
        // inside a docx/pptx); picture chunks have empty text and a vector from the projector.
        conn.execute_batch(SCHEMA_V4)?;
    }
    conn.execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION}"))?;
    Ok(())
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
