//! Text phase (extract → chunks + FTS) and embed phase (chunks → f16 vectors).

use crate::lang::LangRegistry;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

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
}

pub struct PreparedChunk {
    pub text: String,
    pub locator: Option<String>,
    pub norm: String,
    pub prose: bool,
}

/// Newest-modified pending file first.
pub fn next_pending(conn: &Connection) -> rusqlite::Result<Option<Pending>> {
    conn.query_row(
        "SELECT id, path, name, size, mtime FROM files WHERE status = 'pending' ORDER BY mtime DESC LIMIT 1",
        [],
        |r| Ok(Pending { id: r.get(0)?, path: r.get(1)?, name: r.get(2)?, size: r.get(3)?, mtime: r.get(4)? }),
    )
    .optional()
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

/// CPU-heavy part, done outside any transaction.
pub fn prepare(lang: &LangRegistry, path: &Path) -> anyhow::Result<Vec<PreparedChunk>> {
    let extracted = crate::extract::extract(path)?;
    Ok(prepare_chunks(lang, chunks_from_segments(extracted.segments)))
}

pub fn prepare_chunks(lang: &LangRegistry, chunks: Vec<(String, Option<serde_json::Value>)>) -> Vec<PreparedChunk> {
    chunks
        .into_iter()
        .map(|(text, loc)| PreparedChunk {
            norm: lang.normalize(&text),
            prose: crate::extract::has_prose(&text),
            locator: loc.map(|l| l.to_string()),
            text,
        })
        .collect()
}

/// Store prepared chunks for a file. Returns false if the file changed or was removed meanwhile.
pub fn commit_text(conn: &Connection, p: &Pending, chunks: &[PreparedChunk]) -> anyhow::Result<bool> {
    let tx = conn.unchecked_transaction()?;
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
            "INSERT INTO chunks (file_id, ord, text, locator, embed_model) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut fts = tx.prepare_cached("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, ?2, ?3, ?4)")?;
        for (i, c) in chunks.iter().enumerate() {
            let marker: Option<&str> = if c.prose { None } else { Some(NO_PROSE) };
            ins.execute(params![p.id, i as i64, c.text, c.locator, marker])?;
            let cid = tx.last_insert_rowid();
            fts.execute(params![cid, c.text, c.norm, file_name])?;
        }
    }
    tx.execute(
        "UPDATE files SET status = 'text', error = NULL, indexed_at = ?2 WHERE id = ?1",
        params![p.id, chrono::Utc::now().to_rfc3339()],
    )?;
    tx.commit()?;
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
            "SELECT id, text FROM chunks WHERE file_id = ?1 AND embed_model IS NULL ORDER BY ord LIMIT ?2",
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
    let tx = conn.unchecked_transaction()?;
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
    let tx = conn.unchecked_transaction()?;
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
    let tx = conn.unchecked_transaction()?;
    for (id, norm, text, name) in &prepared {
        tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [id])?;
        tx.execute("INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, ?2, ?3, ?4)", params![id, text, norm, name])?;
    }
    tx.commit()?;
    Ok(Some(last))
}

/// Rebuild file-name rows (language settings changed).
pub fn renormalize_names(conn: &Connection, lang: &LangRegistry) -> rusqlite::Result<()> {
    let rows: Vec<(i64, String, String)> = conn
        .prepare("SELECT f.id, f.path, r.path FROM files f JOIN roots r ON r.id = f.root_id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let tx = conn.unchecked_transaction()?;
    for (id, path, root) in rows {
        tx.execute("DELETE FROM chunks_fts WHERE rowid = ?1", [-id])?;
        tx.execute(
            "INSERT INTO chunks_fts (rowid, text, norm, name) VALUES (?1, '', '', ?2)",
            params![-id, crate::indexer::scan::name_row_text(lang, Path::new(&root), Path::new(&path))],
        )?;
    }
    tx.commit()
}
