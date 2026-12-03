//! Hybrid search over past conversations: FTS5 (raw + language-normalized) fused with cosine
//! similarity of lazily stored message embeddings. Grouped per conversation.

use super::prompt::truncate_chars;
use super::store;
use super::types::HistoryHit;
use crate::state::AppState;
use rusqlite::Connection;
use std::collections::HashMap;

const SEM_THRESHOLD: f32 = 0.3;

fn quote(t: &str) -> String {
    format!("\"{}\"*", t.replace('"', "\"\""))
}

/// FTS5 MATCH expression: alternatives OR-ed per word, words AND-ed (or OR-ed).
pub fn fts_query(groups: &[Vec<String>], and: bool) -> Option<String> {
    let parts: Vec<String> = groups
        .iter()
        .map(|alts| alts.iter().filter(|a| !a.trim().is_empty()).map(|a| quote(a)).collect::<Vec<_>>())
        .filter(|a| !a.is_empty())
        .map(|a| if a.len() == 1 { a[0].clone() } else { format!("({})", a.join(" OR ")) })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(if and { " AND " } else { " OR " }))
    }
}

struct Cand {
    conv: String,
    score: f32,
    snippet: String,
}

fn keyword(conn: &Connection, q: &str) -> rusqlite::Result<Vec<(String, String, String)>> {
    let mut st = conn.prepare(
        "SELECT message_id, conversation_id, snippet(messages_fts, 0, '«', '»', '…', 14)
         FROM messages_fts WHERE messages_fts MATCH ?1 ORDER BY bm25(messages_fts) LIMIT 100",
    )?;
    let rows = st.query_map([q], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}

/// Fuse keyword hits (ranked) and semantic hits (message id → cosine) into grouped results.
fn fuse(kw: Vec<(String, String, String)>, sem: Vec<(String, String, f32, String)>) -> HashMap<String, Cand> {
    let mut c: HashMap<String, Cand> = HashMap::new();
    let n = kw.len().max(1) as f32;
    for (i, (mid, conv, snip)) in kw.into_iter().enumerate() {
        c.insert(mid, Cand { conv, score: 1.0 - 0.5 * (i as f32 / n), snippet: snip });
    }
    for (mid, conv, cos, content) in sem {
        c.entry(mid)
            .and_modify(|x| x.score += cos)
            .or_insert(Cand { conv, score: cos, snippet: truncate_chars(&content.split_whitespace().collect::<Vec<_>>().join(" "), 160) });
    }
    c
}

pub async fn search_history(state: &AppState, query: &str) -> anyhow::Result<Vec<HistoryHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(vec![]);
    }
    let groups = state.lang.read().query_terms(query);
    let kw = {
        let db = state.db.lock();
        let mut kw = match fts_query(&groups, true) {
            Some(q) => keyword(&db, &q).unwrap_or_default(),
            None => vec![],
        };
        if kw.is_empty() && groups.len() > 1 {
            if let Some(q) = fts_query(&groups, false) {
                kw = keyword(&db, &q).unwrap_or_default();
            }
        }
        kw
    };
    let mut sem = Vec::new();
    if state.llm.embed_fingerprint().is_some() {
        if let Ok(qv) = state.llm.embed_query(query).await {
            let db = state.db.lock();
            let mut st = db.prepare(
                "SELECT id, conversation_id, content, embedding FROM messages WHERE embedding IS NOT NULL AND role IN ('user','assistant')",
            )?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Vec<u8>>(3)?)))?;
            for (id, conv, content, emb) in rows.flatten() {
                let v = store::decode_embedding(&emb);
                if v.len() != qv.len() {
                    continue;
                }
                let cos: f32 = v.iter().zip(&qv).map(|(a, b)| a * b).sum();
                if cos >= SEM_THRESHOLD {
                    sem.push((id, conv, cos, content));
                }
            }
        }
    }
    let cands = fuse(kw, sem);
    // best message per conversation
    let mut best: HashMap<String, (String, Cand)> = HashMap::new();
    for (mid, c) in cands {
        match best.get(&c.conv) {
            Some((_, b)) if b.score >= c.score => {}
            _ => {
                best.insert(c.conv.clone(), (mid, c));
            }
        }
    }
    let mut v: Vec<(String, Cand)> = best.into_values().collect();
    v.sort_by(|a, b| b.1.score.partial_cmp(&a.1.score).unwrap_or(std::cmp::Ordering::Equal));
    v.truncate(20);
    let db = state.db.lock();
    let mut out = Vec::new();
    for (mid, c) in v {
        let meta: Option<(String, String)> = db
            .query_row(
                "SELECT m.created_at, c.title FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.id = ?1",
                [&mid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((created_at, title)) = meta else { continue };
        out.push(HistoryHit { conversation_id: c.conv, message_id: mid, title, snippet: c.snippet, created_at, score: c.score });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_building() {
        let g = vec![vec!["leping".to_string(), "lepingu".to_string()], vec!["a\"b".to_string()]];
        assert_eq!(fts_query(&g, true).unwrap(), "(\"leping\"* OR \"lepingu\"*) AND \"a\"\"b\"*");
        assert_eq!(fts_query(&[vec![]], true), None);
    }

    #[test]
    fn fts_and_fusion() {
        let c = store::test_db();
        let conv = store::create_conversation(&c, "Lepingud").unwrap();
        store::insert_message(&c, "m1", &conv.id, "user", "Leia rendileping", &Default::default()).unwrap();
        store::index_message_fts(&c, "m1", &conv.id, "Leia rendileping", "leia rendileping").unwrap();
        store::index_message_fts(&c, "m2", &conv.id, "Muu jutt", "muu jutt").unwrap();
        let q = fts_query(&[vec!["rendi".into()]], true).unwrap();
        let kw = keyword(&c, &q).unwrap();
        assert_eq!(kw.len(), 1);
        assert!(kw[0].2.contains('«'));
        let f = fuse(kw, vec![("m1".into(), conv.id.clone(), 0.5, "x".into()), ("m3".into(), conv.id.clone(), 0.4, "y".into())]);
        assert!((f["m1"].score - 1.5).abs() < 1e-6);
        assert!((f["m3"].score - 0.4).abs() < 1e-6);
    }
}
