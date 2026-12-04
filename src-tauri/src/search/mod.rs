//! Hybrid file search: FTS5 keyword (raw + language-normalized + file name) and brute-force
//! vector similarity, combined with DigUp's z-score/coverage fusion (see `fusion`).

pub mod fusion;
pub mod query;
pub mod snippet;
pub mod vectors;

use crate::{error::CmdResult, lang::LangRegistry, state::AppState};
use fusion::Signals;
use query::Word;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    pub text: String,
    pub limit: Option<usize>,
    pub folder: Option<String>,
    pub meaning: Option<bool>,
    pub exts: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub path: String,
    pub name: String,
    pub ext: String,
    pub score: f32,
    /// Text with matches wrapped in «».
    pub snippet: String,
    pub locator: Option<serde_json::Value>,
    /// "meaning" | "words" | "both" | "name"
    pub match_kind: String,
    pub strong: bool,
    /// "text" | "image": the hit points at a picture (an image file, or a picture inside the
    /// document; locator `{"image": true | "<entry>"}`).
    pub modality: String,
}

const DEFAULT_LIMIT: usize = 40;
const MAX_LIMIT: usize = 200;
/// bm25-ranked rows considered for ordering ties.
const RANK_ROWS: usize = 1000;
/// Rows read per word for coverage.
const WORD_ROWS: usize = 20_000;
/// At most this many meaning-only files are considered.
const MAX_MEANING_FILES: usize = 300;

#[tauri::command]
pub async fn search_files(
    state: tauri::State<'_, Arc<AppState>>,
    query: SearchQuery,
) -> CmdResult<Vec<SearchHit>> {
    Ok(search(&state, query).await?)
}

/// Full hybrid search (also used by the chat assistant's `search_files` tool).
pub async fn search(state: &AppState, q: SearchQuery) -> anyhow::Result<Vec<SearchHit>> {
    let text = q.text.trim().to_string();
    if text.is_empty() {
        return Ok(vec![]);
    }
    // Meaning: only when asked, a model is configured and some embeddings exist.
    let mut qvec = None;
    if q.meaning != Some(false) {
        if let Some(fp) = state.llm.embed_fingerprint() {
            let has_vectors = vectors::cached_nonempty(&fp) || {
                let conn = state.db.lock();
                conn.query_row("SELECT 1 FROM files WHERE status = 'embedded' LIMIT 1", [], |_| Ok(()))
                    .optional()
                    .ok()
                    .flatten()
                    .is_some()
            };
            if has_vectors {
                // Any failure (model missing, server down) → silently keyword-only.
                if let Ok(v) = state.llm.embed_query(&text).await {
                    qvec = Some((fp, v));
                }
            }
        }
    }
    // Everything below runs on a blocking thread with its own read connection: loading the
    // vector matrix (can take seconds for large indexes) and scoring never hold the main DB
    // mutex that commands and the chat use, and never block the async runtime.
    // Picture vectors are deleted when image search is switched off; until the cached matrix
    // reloads they are ignored here.
    let images = state.llm.image_search_enabled();
    let db_path = state.paths.db();
    let lang = state.lang.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<Vec<SearchHit>> {
        with_read_conn(&db_path, |conn| {
            let matrix = match &qvec {
                Some((fp, _)) => vectors::get(conn, fp).unwrap_or(None),
                None => None,
            };
            let meaning = match (&qvec, &matrix) {
                (Some((_, v)), Some(m)) if m.dims == v.len() => Some((v.as_slice(), m.as_ref())),
                _ => None,
            };
            let lang = lang.read();
            run_search_with(conn, &lang, &q, meaning, images)
        })
    })
    .await
    .map_err(|e| anyhow::anyhow!("search failed: {e}"))?
}

thread_local! {
    /// One read connection per blocking-pool thread (reopened if the DB path differs).
    static READ_CONN: std::cell::RefCell<Option<(std::path::PathBuf, Connection)>> = const { std::cell::RefCell::new(None) };
}

fn with_read_conn<T>(db: &Path, f: impl FnOnce(&Connection) -> anyhow::Result<T>) -> anyhow::Result<T> {
    READ_CONN.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|(p, _)| p != db) {
            *slot = Some((db.to_path_buf(), crate::db::open_secondary(db)?));
        }
        let (_, conn) = slot.as_ref().expect("connection just opened");
        f(conn)
    })
}

/// Keyword-only search on a given connection (no model needed).
pub fn keyword_search_conn(
    conn: &Connection,
    lang: &LangRegistry,
    q: &SearchQuery,
) -> anyhow::Result<Vec<SearchHit>> {
    run_search(conn, lang, q, None)
}

#[derive(Default, Debug)]
struct FileKw {
    body_words: u32,
    name_words: u32,
    /// Position of the file in bm25 order (lower = better).
    rank: usize,
    /// chunk id → bitmask of words found in it.
    chunks: HashMap<i64, u32>,
}

/// Parameter positions 1–3 are shared by all candidate queries. The prefix comparison is
/// literal so folder names containing SQL wildcard characters keep their usual meaning.
const SCOPED_FILES: &str = "SELECT id FROM files
    WHERE (?1 IS NULL OR path = ?1 OR substr(path, 1, length(?2)) = ?2)
      AND (?3 IS NULL OR ext IN (SELECT value FROM json_each(?3)))";

struct SearchScope<'a> {
    folder: Option<&'a str>,
    prefix: Option<String>,
    exts: Option<String>,
}

impl<'a> SearchScope<'a> {
    fn new(q: &'a SearchQuery) -> anyhow::Result<Self> {
        let folder = q.folder.as_deref().filter(|f| !f.trim().is_empty());
        let exts = q.exts.as_ref().filter(|exts| !exts.is_empty()).map(|exts| {
            serde_json::to_string(&exts.iter().map(|e| e.trim_start_matches('.').to_lowercase()).collect::<Vec<_>>())
        }).transpose()?;
        Ok(Self { folder, prefix: folder.map(folder_prefix), exts })
    }

    fn active(&self) -> bool {
        self.folder.is_some() || self.exts.is_some()
    }

    fn constraint(&self, file_id: &str) -> String {
        if self.active() {
            format!("AND {file_id} IN ({SCOPED_FILES})")
        } else {
            String::new()
        }
    }
}

fn collect_keyword(conn: &Connection, words: &[Word], scope: &SearchScope<'_>) -> anyhow::Result<HashMap<i64, FileKw>> {
    let mut files: HashMap<i64, FileKw> = HashMap::new();
    if words.is_empty() {
        return Ok(files);
    }
    // 1. bm25 order over all columns (name weighted 3×) — used for tie-breaking.
    if let Some(expr) = query::match_expr(words, None) {
        let ranking_scope = scope.constraint("(CASE WHEN rowid < 0 THEN -rowid ELSE (SELECT file_id FROM chunks WHERE id = chunks_fts.rowid) END)");
        let mut st = conn.prepare_cached(&format!(
            "SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?4 {ranking_scope}
             ORDER BY bm25(chunks_fts, 1.0, 1.0, 3.0) LIMIT ?5"
        ))?;
        let rowids: Vec<i64> = st
            .query_map(rusqlite::params![scope.folder, scope.prefix, scope.exts, expr, RANK_ROWS as i64], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut file_of = conn.prepare_cached("SELECT file_id FROM chunks WHERE id = ?1")?;
        let mut next = 0usize;
        for rowid in rowids {
            let fid = if rowid < 0 {
                Some(-rowid)
            } else {
                file_of.query_row([rowid], |r| r.get::<_, i64>(0)).optional()?
            };
            if let Some(fid) = fid {
                files.entry(fid).or_insert_with(|| {
                    next += 1;
                    FileKw { rank: next, ..Default::default() }
                });
            }
        }
    }
    // 2. Per word: which chunks (text/norm columns) and which file names contain it.
    let body_scope = scope.constraint("c.file_id");
    let name_scope = scope.constraint("(-rowid)");
    let mut body_st = conn.prepare_cached(&format!(
        "SELECT chunks_fts.rowid, c.file_id FROM chunks_fts JOIN chunks c ON c.id = chunks_fts.rowid
         WHERE chunks_fts MATCH ?4 {body_scope} LIMIT ?5"
    ))?;
    let mut name_st = conn.prepare_cached(&format!(
        "SELECT -rowid FROM chunks_fts WHERE chunks_fts MATCH ?4 AND rowid < 0 {name_scope} LIMIT ?5"
    ))?;
    for (i, w) in words.iter().enumerate() {
        let bit = 1u32 << i;
        let one = std::slice::from_ref(w);
        if let Some(expr) = query::match_expr(one, Some("{text norm}")) {
            let mut rows = body_st.query(rusqlite::params![scope.folder, scope.prefix, scope.exts, expr, WORD_ROWS as i64])?;
            while let Some(r) = rows.next()? {
                let (cid, fid): (i64, i64) = (r.get(0)?, r.get(1)?);
                let f = files.entry(fid).or_insert_with(|| FileKw { rank: usize::MAX, ..Default::default() });
                f.body_words |= bit;
                *f.chunks.entry(cid).or_default() |= bit;
            }
        }
        if let Some(expr) = query::match_expr(one, Some("name")) {
            let mut rows = name_st.query(rusqlite::params![scope.folder, scope.prefix, scope.exts, expr, WORD_ROWS as i64])?;
            while let Some(r) = rows.next()? {
                let fid: i64 = r.get(0)?;
                let f = files.entry(fid).or_insert_with(|| FileKw { rank: usize::MAX, ..Default::default() });
                f.name_words |= bit;
            }
        }
    }
    Ok(files)
}

struct FileRow {
    root: String,
    path: String,
    name: String,
    ext: String,
}

fn folder_prefix(folder: &str) -> String {
    let f = folder.trim_end_matches(['/', '\\']);
    format!("{f}{}", std::path::MAIN_SEPARATOR)
}

pub(crate) fn run_search(
    conn: &Connection,
    lang: &LangRegistry,
    q: &SearchQuery,
    meaning: Option<(&[f32], &vectors::Matrix)>,
) -> anyhow::Result<Vec<SearchHit>> {
    run_search_with(conn, lang, q, meaning, true)
}

/// [`run_search`]; `images` = false ignores picture vectors.
pub(crate) fn run_search_with(
    conn: &Connection,
    lang: &LangRegistry,
    q: &SearchQuery,
    meaning: Option<(&[f32], &vectors::Matrix)>,
    images: bool,
) -> anyhow::Result<Vec<SearchHit>> {
    let words = query::build_words(lang, &q.text);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let scope = SearchScope::new(q)?;
    let kw = collect_keyword(conn, &words, &scope)?;
    let lookup = query::is_lookup(&words) || query::is_lookup_text(&q.text);

    // Meaning: best chunk z per file.
    let mut best: HashMap<i64, (f32, i64)> = HashMap::new();
    if let Some((qv, m)) = meaning {
        let eligible = if scope.active() {
            Some(conn.prepare_cached(SCOPED_FILES)?
                .query_map(rusqlite::params![scope.folder, scope.prefix, scope.exts], |r| r.get::<_, i64>(0))?
                .collect::<Result<std::collections::HashSet<_>, _>>()?)
        } else {
            None
        };
        let z = fusion::z_scores_by_modality(&m.scores(qv), &m.images);
        for (i, &zi) in z.iter().enumerate() {
            if !images && m.images.get(i).copied().unwrap_or(false) {
                continue;
            }
            let fid = m.file_ids[i];
            if eligible.as_ref().is_some_and(|files| !files.contains(&fid)) {
                continue;
            }
            let e = best.entry(fid).or_insert((f32::MIN, m.chunk_ids[i]));
            if zi > e.0 {
                *e = (zi, m.chunk_ids[i]);
            }
        }
    }
    let meaning_ran = meaning.is_some();

    // Candidates: keyword files + files standing out in meaning.
    let mut gated: Vec<(i64, f32)> =
        best.iter().filter(|(_, (z, _))| *z >= fusion::Z_GATE).map(|(f, (z, _))| (*f, *z)).collect();
    gated.sort_by(|a, b| b.1.total_cmp(&a.1));
    gated.truncate(MAX_MEANING_FILES);
    let mut cand: Vec<i64> = kw.keys().copied().collect();
    for (f, _) in &gated {
        if !kw.contains_key(f) {
            cand.push(*f);
        }
    }

    let mut file_st = conn.prepare_cached("SELECT f.path, f.name, f.ext, r.path FROM files f JOIN roots r ON r.id = f.root_id WHERE f.id = ?1")?;
    let mut scored: Vec<(i64, Signals, f32, usize, FileRow)> = Vec::new();
    for fid in cand {
        let k = kw.get(&fid);
        let sig = Signals {
            coverage: k.map(|k| fusion::coverage(k.body_words | k.name_words, words.len())).unwrap_or(0.0),
            best_z: if meaning_ran { Some(best.get(&fid).map(|b| b.0).unwrap_or(0.0)) } else { None },
        };
        if !sig.qualifies() {
            continue;
        }
        let Some(row) = file_st
            .query_row([fid], |r| Ok(FileRow { path: r.get(0)?, name: r.get(1)?, ext: r.get(2)?, root: r.get(3)? }))
            .optional()?
        else {
            continue;
        };
        let rank = k.map(|k| k.rank).unwrap_or(usize::MAX);
        scored.push((fid, sig, sig.score(lookup), rank, row));
    }
    scored.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.3.cmp(&b.3)).then(a.0.cmp(&b.0)));

    let mut chunk_st = conn.prepare_cached("SELECT text, locator, modality FROM chunks WHERE id = ?1")?;
    let mut hits = Vec::new();
    for (fid, sig, score, _, row) in scored {
        if hits.len() >= limit {
            break;
        }
        if !crate::indexer::scan::within_root(Path::new(&row.root), Path::new(&row.path)).unwrap_or(false) {
            continue;
        }
        let k = kw.get(&fid);
        let body = k.is_some_and(|k| k.body_words != 0);
        let name = k.is_some_and(|k| k.name_words != 0);
        let meaning_hit = sig.meaning_hit();
        let match_kind = match (meaning_hit, body || name) {
            (true, true) => "both",
            (true, false) => "meaning",
            (false, _) if body => "words",
            _ => "name",
        };
        // Point at the best-meaning chunk if it stands out (or there's no keyword chunk),
        // else at the chunk containing the most query words.
        let kw_chunk = k.and_then(|k| {
            k.chunks.iter().max_by(|a, b| a.1.count_ones().cmp(&b.1.count_ones()).then(b.0.cmp(a.0))).map(|(c, _)| *c)
        });
        let chunk = if meaning_hit || kw_chunk.is_none() {
            best.get(&fid).map(|b| b.1).or(kw_chunk)
        } else {
            kw_chunk
        };
        let chunk_row = match chunk {
            Some(c) => chunk_st
                .query_row([c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)))
                .optional()?,
            None => None,
        };
        let (snippet, locator, modality) = match chunk_row {
            Some((text, loc, modality)) => (
                snippet::make_snippet(&text, &words, snippet::SNIPPET_CHARS),
                loc.and_then(|l| serde_json::from_str(&l).ok()),
                modality,
            ),
            None => (snippet::make_snippet(&row.path, &words, snippet::SNIPPET_CHARS), None, "text".into()),
        };
        hits.push(SearchHit {
            path: row.path,
            name: row.name,
            ext: row.ext,
            score,
            snippet,
            locator,
            match_kind: match_kind.into(),
            strong: false,
            modality,
        });
    }
    let flags = fusion::strong_flags(&hits.iter().map(|h| h.score).collect::<Vec<_>>());
    for (h, s) in hits.iter_mut().zip(flags) {
        h.strong = s;
    }
    Ok(hits)
}

#[cfg(test)]
mod tests;
