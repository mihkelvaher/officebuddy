//! Text phase (extract → chunks + FTS) and embed phase (chunks → f16 vectors).

use crate::lang::LangRegistry;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// Write transaction that takes the write lock up front (BEGIN IMMEDIATE): a deferred
/// transaction that reads first and then writes can fail with SQLITE_BUSY immediately (no
/// busy_timeout wait) when another connection wrote in between.
pub fn write_tx(conn: &Connection) -> rusqlite::Result<Transaction<'_>> {
    Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
}

/// SQLITE_BUSY / SQLITE_LOCKED somewhere in the error chain.
pub fn is_busy(e: &anyhow::Error) -> bool {
    e.chain().any(|c| match c.downcast_ref::<rusqlite::Error>() {
        Some(rusqlite::Error::SqliteFailure(f, _)) => {
            matches!(f.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        }
        _ => false,
    })
}

/// Run `f`, retrying up to 3 times (0.2 s, 0.6 s, 1.8 s) while the database is busy.
pub fn retry_busy<T>(mut f: impl FnMut() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut wait = Duration::from_millis(200);
    for _ in 0..3 {
        match f() {
            Err(e) if is_busy(&e) => {
                log::info!("database busy, retrying in {wait:?}");
                std::thread::sleep(wait);
                wait *= 3;
            }
            r => return r,
        }
    }
    f()
}

/// `chunks.embed_model` marker for chunks that never get a vector (digits-only / no prose).
pub const NO_PROSE: &str = "-";
/// `chunks.embed_model` marker for chunks the model refused (kept out of the retry loop).
pub const EMBED_FAILED: &str = "!";
const MAX_CHUNKS: usize = 5000;
const SPLIT_ABOVE: usize = 2400;

#[derive(Debug, Clone)]
pub struct Pending {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub size: i64,
    pub mtime: i64,
    pub root_id: i64,
    /// The indexed folder this file belongs to.
    pub root: String,
}

pub struct PreparedChunk {
    pub text: String,
    pub locator: Option<String>,
    pub norm: String,
    pub prose: bool,
    /// A picture (modality 'image'): empty text, embedded through the image projector.
    pub image: bool,
}

impl PreparedChunk {
    /// A picture chunk: the image file itself (`entry` None, locator `{"image":true}`) or a
    /// picture inside a docx/pptx (locator `{"image":"word/media/image1.png"}`).
    pub fn picture(entry: Option<&str>) -> Self {
        let loc = match entry {
            Some(e) => serde_json::json!({ "image": e }),
            None => serde_json::json!({ "image": true }),
        };
        Self { text: String::new(), locator: Some(loc.to_string()), norm: String::new(), prose: false, image: true }
    }
}

/// Newest-modified pending file first.
pub fn next_pending(conn: &Connection) -> rusqlite::Result<Option<Pending>> {
    Ok(next_pending_batch(conn, 1)?.into_iter().next())
}

/// Up to `n` pending files of reachable, enabled roots, newest-modified first (so a file the
/// user just saved is read before an old backlog).
pub fn next_pending_batch(conn: &Connection, n: usize) -> rusqlite::Result<Vec<Pending>> {
    conn.prepare_cached(
        "SELECT f.id, f.path, f.name, f.size, f.mtime, f.root_id, r.path FROM files f JOIN roots r ON r.id = f.root_id
         WHERE f.status = 'pending' AND r.enabled = 1 AND r.offline = 0 ORDER BY f.mtime DESC LIMIT ?1",
    )?
    .query_map([n as i64], |r| {
        Ok(Pending {
            id: r.get(0)?,
            path: r.get(1)?,
            name: r.get(2)?,
            size: r.get(3)?,
            mtime: r.get(4)?,
            root_id: r.get(5)?,
            root: r.get(6)?,
        })
    })?
    .collect()
}

/// Set a file's status (e.g. 'cloud', 'locked') without touching its chunks.
pub fn set_status(conn: &Connection, id: i64, status: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE files SET status = ?2, error = NULL WHERE id = ?1", params![id, status])?;
    Ok(())
}

/// Files that were open/locked by another program get another try.
pub fn retry_locked(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("UPDATE files SET status = 'pending' WHERE status = 'locked'", [])
}

/// Is this error "another program has the file open exclusively" (Windows sharing / lock
/// violation)? Such files are retried later instead of being marked unreadable.
pub fn is_lock_error(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// [`is_lock_error`] anywhere in an error chain.
pub fn chain_is_lock_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<std::io::Error>().is_some_and(is_lock_error))
}

/// Segments → chunk texts. Extract already chunks long text; oversize segments are split again.
pub fn chunks_from_segments(segments: Vec<crate::extract::Segment>) -> Vec<(String, Option<serde_json::Value>)> {
    let mut out = Vec::new();
    for seg in segments {
        if seg.text.trim().is_empty() {
            continue;
        }
        let pieces = if seg.text.chars().count() > SPLIT_ABOVE {
            crate::extract::chunk_text(&seg.text, 1800, 200)
        } else {
            vec![seg.text]
        };
        for p in pieces {
            if p.trim().is_empty() {
                continue;
            }
            let loc = seg.locator.clone().or_else(|| Some(serde_json::json!({ "chunk": out.len() + 1 })));
            out.push((p, loc));
            if out.len() >= MAX_CHUNKS {
                return out;
            }
        }
    }
    out
}

/// CPU-heavy part, done outside any transaction. Image files get one picture chunk (when the
/// size is within the limits, else none: found by name only); docx/pptx files also get one
/// picture chunk per embedded picture worth searching (at most 10). Picture chunks are created
/// whether or not image search is on; they get vectors only while it is.
pub fn prepare(lang: &LangRegistry, path: &Path) -> anyhow::Result<Vec<PreparedChunk>> {
    let ext = crate::indexer::scan::ext_of(path);
    if crate::imaging::is_image_ext(&ext) {
        let size = std::fs::metadata(path)?.len();
        let ok = size <= crate::imaging::MAX_FILE_BYTES
            && crate::imaging::file_dimensions(path)
                .is_some_and(|(w, h)| crate::imaging::usable_size(w, h, crate::imaging::MIN_SIDE));
        return Ok(if ok { vec![PreparedChunk::picture(None)] } else { vec![] });
    }
    let extracted = crate::extract::extract(path)?;
    let mut chunks = prepare_chunks(lang, chunks_from_segments(extracted.segments));
    if crate::imaging::media_prefix(&ext).is_some() {
        // Best effort: a document whose pictures can't be listed still has its text.
        let pics = std::fs::File::open(path)
            .map_err(anyhow::Error::from)
            .and_then(|f| crate::imaging::document_pictures(std::io::BufReader::new(f), &ext))
            .unwrap_or_default();
        chunks.extend(pics.iter().map(|e| PreparedChunk::picture(Some(e))));
    }
    Ok(chunks)
}

pub fn prepare_chunks(lang: &LangRegistry, chunks: Vec<(String, Option<serde_json::Value>)>) -> Vec<PreparedChunk> {
    chunks
        .into_iter()
        .map(|(text, loc)| PreparedChunk {
            norm: lang.normalize(&text),
            prose: crate::extract::has_prose(&text),
            locator: loc.map(|l| l.to_string()),
            text,
            image: false,
        })
        .collect()
}

/// Store prepared chunks for a file. Returns false if the file changed or was removed meanwhile.
pub fn commit_text(conn: &Connection, p: &Pending, chunks: &[PreparedChunk]) -> anyhow::Result<bool> {
    let tx = write_tx(conn)?;
    let stored = commit_text_in(&tx, p, chunks)?;
    tx.commit()?;
    Ok(stored)
}

/// Outcome of the CPU part for one file of a batch.
pub enum Prepared {
    Chunks(Vec<PreparedChunk>),
    /// Extraction failed: the file is marked 'error' with this message.
    Failed(String),
}

/// Commit the text phase of several files in one IMMEDIATE transaction. Each file runs in its
/// own savepoint, so a failing file is rolled back and marked 'error' without affecting the
/// others. Returns per file whether its chunks were stored.
pub fn commit_text_batch(conn: &Connection, items: &[(Pending, Prepared)]) -> anyhow::Result<Vec<bool>> {
    let tx = write_tx(conn)?;
    let mut out = Vec::with_capacity(items.len());
    for (p, prep) in items {
        match prep {
            Prepared::Chunks(chunks) => {
                tx.execute_batch("SAVEPOINT file")?;
                match commit_text_in(&tx, p, chunks) {
                    Ok(stored) => {
                        tx.execute_batch("RELEASE file")?;
                        out.push(stored);
                    }
                    Err(e) if is_busy(&e) => return Err(e),
                    Err(e) => {
                        tx.execute_batch("ROLLBACK TO file; RELEASE file")?;
                        log::warn!("index {}: {e:#}", p.path);
                        mark_error(&tx, p.id, &format!("{e:#}"))?;
                        out.push(false);
                    }
                }
            }
            Prepared::Failed(msg) => {
                mark_error(&tx, p.id, msg)?;
                out.push(false);
            }
        }
    }
    tx.commit()?;
    Ok(out)
}

fn commit_text_in(tx: &Connection, p: &Pending, chunks: &[PreparedChunk]) -> anyhow::Result<bool> {
    let current: Option<(i64, i64, String)> = tx
        .query_row("SELECT size, mtime, status FROM files WHERE id = ?1", [p.id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    match current {
        Some((s, m, st)) if s == p.size && m == p.mtime && st == "pending" => {}
        _ => return Ok(false),
    }
    crate::indexer::scan::clear_chunks(&tx, p.id)?;
    let file_name = crate::lang::fold(&p.name);
    {
        let mut ins = tx.prepare_cached(
            "INSERT INTO chunks (file_id, ord, text, locator, embed_model, modality) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        let mut fts = tx.prepare_cached("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, ?2, ?3, ?4)")?;
        for (i, c) in chunks.iter().enumerate() {
            let marker: Option<&str> = if c.prose || c.image { None } else { Some(NO_PROSE) };
            ins.execute(params![p.id, i as i64, c.text, c.locator, marker, if c.image { "image" } else { "text" }])?;
            let cid = tx.last_insert_rowid();
            fts.execute(params![cid, c.text, c.norm, file_name])?;
        }
    }
    tx.execute(
        "UPDATE files SET status = 'text', error = NULL, indexed_at = ?2 WHERE id = ?1",
        params![p.id, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(true)
}

pub fn mark_error(conn: &Connection, id: i64, msg: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE files SET status = 'error', error = ?2, indexed_at = ?3 WHERE id = ?1",
        params![id, msg, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

pub struct EmbedBatch {
    pub file_id: i64,
    pub title: String,
    pub chunks: Vec<(i64, String)>,
}

/// Up to `max` not-yet-embedded prose chunks of the newest file that still has some.
/// Files with nothing left are marked 'embedded' on the way.
pub fn next_embed_batch(conn: &Connection, max: usize) -> rusqlite::Result<Option<EmbedBatch>> {
    loop {
        let Some((file_id, name)): Option<(i64, String)> = conn
            .query_row(
                "SELECT id, name FROM files WHERE status = 'text' ORDER BY mtime DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut st = conn.prepare_cached(
            "SELECT id, text FROM chunks WHERE file_id = ?1 AND embed_model IS NULL AND modality = 'text' ORDER BY ord LIMIT ?2",
        )?;
        let chunks: Vec<(i64, String)> =
            st.query_map(params![file_id, max as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        if chunks.is_empty() {
            conn.execute("UPDATE files SET status = 'embedded' WHERE id = ?1 AND status = 'text'", [file_id])?;
            continue;
        }
        let title = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(name);
        return Ok(Some(EmbedBatch { file_id, title, chunks }));
    }
}

/// Write vectors (f16 LE) for chunks; `None` = this chunk failed permanently.
pub fn store_embeddings(conn: &Connection, fingerprint: &str, items: &[(i64, Option<Vec<f32>>)]) -> rusqlite::Result<()> {
    let tx = write_tx(conn)?;
    {
        let mut st = tx.prepare_cached(
            "UPDATE chunks SET embedding = ?2, embed_model = ?3 WHERE id = ?1 AND embed_model IS NULL",
        )?;
        for (id, v) in items {
            match v {
                Some(v) => st.execute(params![id, crate::search::vectors::encode_f16(v), fingerprint])?,
                None => st.execute(params![id, Option::<Vec<u8>>::None, EMBED_FAILED])?,
            };
        }
    }
    tx.commit()?;
    crate::search::vectors::bump_generation();
    Ok(())
}

/// Embedding model changed: forget all vectors from other models.
pub fn reset_embeddings(conn: &Connection, fingerprint: &str) -> rusqlite::Result<usize> {
    let tx = write_tx(conn)?;
    let n = tx.execute(
        "UPDATE chunks SET embedding = NULL, embed_model = NULL
         WHERE embed_model IS NOT NULL AND embed_model NOT IN (?1, ?2)",
        params![fingerprint, NO_PROSE],
    )?;
    tx.execute("UPDATE files SET status = 'text' WHERE status = 'embedded'", [])?;
    tx.commit()?;
    crate::search::vectors::bump_generation();
    Ok(n)
}

/// A picture waiting for its vector.
#[derive(Debug, Clone)]
pub struct PendingPicture {
    pub root: String,
    pub chunk_id: i64,
    pub file_id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    /// Entry inside a docx/pptx; None = the image file itself.
    pub entry: Option<String>,
}

/// Up to `n` pictures without a vector, of read files in reachable roots, newest file first.
pub fn next_image_batch(conn: &Connection, n: usize) -> rusqlite::Result<Vec<PendingPicture>> {
    conn.prepare_cached(
        "SELECT c.id, f.id, f.path, f.size, f.mtime, c.locator, r.path FROM chunks c
           JOIN files f ON f.id = c.file_id JOIN roots r ON r.id = f.root_id
         WHERE c.modality = 'image' AND c.embed_model IS NULL AND f.status IN ('text', 'embedded')
           AND r.enabled = 1 AND r.offline = 0
         ORDER BY f.mtime DESC, c.ord LIMIT ?1",
    )?
    .query_map([n as i64], |r| {
        let loc: Option<String> = r.get(5)?;
        let entry = loc
            .and_then(|l| serde_json::from_str::<serde_json::Value>(&l).ok())
            .and_then(|v| v.get("image").and_then(|e| e.as_str()).map(String::from));
        Ok(PendingPicture { root: r.get(6)?, chunk_id: r.get(0)?, file_id: r.get(1)?, path: r.get(2)?, size: r.get(3)?, mtime: r.get(4)?, entry })
    })?
    .collect()
}

/// Pictures waiting for a vector (status display).
pub fn pending_image_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT count(*) FROM chunks c JOIN files f ON f.id = c.file_id JOIN roots r ON r.id = f.root_id
         WHERE c.modality = 'image' AND c.embed_model IS NULL AND f.status IN ('text', 'embedded')
           AND r.enabled = 1 AND r.offline = 0",
        [],
        |r| r.get(0),
    )
}

/// "Search images too" switched off: forget all picture vectors (they are made again in the
/// background when it is switched back on). Returns the number of pictures cleared.
pub fn clear_image_vectors(conn: &Connection) -> rusqlite::Result<usize> {
    let tx = write_tx(conn)?;
    let n = tx.execute(
        "UPDATE chunks SET embedding = NULL, embed_model = NULL WHERE modality = 'image' AND embed_model IS NOT NULL",
        [],
    )?;
    tx.commit()?;
    if n > 0 {
        crate::search::vectors::bump_generation();
    }
    Ok(n)
}

/// Recompute the `norm` column for chunks with id > `after` (language settings changed).
/// Returns the last chunk id processed, or None when done.
pub fn renormalize_batch(conn: &Connection, lang: &LangRegistry, after: i64, n: usize) -> rusqlite::Result<Option<i64>> {
    let rows: Vec<(i64, String, String)> = conn
        .prepare_cached(
            "SELECT c.id, c.text, f.name FROM chunks c JOIN files f ON f.id = c.file_id WHERE c.id > ?1 ORDER BY c.id LIMIT ?2",
        )?
        .query_map(params![after, n as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let Some(last) = rows.last().map(|r| r.0) else { return Ok(None) };
    let prepared: Vec<_> = rows.into_iter().map(|(id, t, name)| (id, lang.normalize(&t), t, crate::lang::fold(&name))).collect();
    let tx = write_tx(conn)?;
    for (id, norm, text, name) in &prepared {
        tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [id])?;
        tx.execute("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, ?2, ?3, ?4)", params![id, text, norm, name])?;
    }
    tx.commit()?;
    Ok(Some(last))
}

/// Rows per write transaction in [`renormalize_names`]: one transaction over every file held
/// the write lock for seconds at 100k files (other writers hit `busy_timeout`).
pub const NAME_BATCH: usize = 2000;

/// Rebuild file-name rows (language settings changed), in transactions of [`NAME_BATCH`] files.
pub fn renormalize_names(conn: &Connection, lang: &LangRegistry) -> rusqlite::Result<()> {
    renormalize_names_in(conn, lang, NAME_BATCH).map(|_| ())
}

/// [`renormalize_names`] with `batch` files per transaction. Returns the number of transactions.
pub fn renormalize_names_in(conn: &Connection, lang: &LangRegistry, batch: usize) -> rusqlite::Result<usize> {
    let mut after = i64::MIN;
    let mut txs = 0;
    loop {
        let rows: Vec<(i64, String, String)> = conn
            .prepare_cached(
                "SELECT f.id, f.path, r.path FROM files f JOIN roots r ON r.id = f.root_id WHERE f.id > ?1 ORDER BY f.id LIMIT ?2",
            )?
            .query_map(params![after, batch.max(1) as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let Some(last) = rows.last().map(|r| r.0) else { return Ok(txs) };
        after = last;
        let prepared: Vec<(i64, String)> = rows
            .into_iter()
            .map(|(id, path, root)| (id, crate::indexer::scan::name_row_text(lang, Path::new(&root), Path::new(&path))))
            .collect();
        let tx = write_tx(conn)?;
        for (id, name) in &prepared {
            tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [-id])?;
            tx.execute("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, '', '', ?2)", params![-id, name])?;
        }
        tx.commit()?;
        txs += 1;
    }
}
