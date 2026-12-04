//! SQLite access for conversations, messages, FTS, memories and glossary.
//! All functions take a `&Connection`; callers hold the DB lock only for the call.

use super::types::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn preview(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 80 {
        format!("{}…", one.chars().take(79).collect::<String>())
    } else {
        one
    }
}

fn row_conv(r: &rusqlite::Row) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        title: r.get(1)?,
        created_at: r.get(2)?,
        updated_at: r.get(3)?,
        pinned: r.get::<_, i64>(4)? != 0,
        archived: r.get::<_, i64>(5)? != 0,
        preview: preview(&r.get::<_, Option<String>>(6)?.unwrap_or_default()),
    })
}

const CONV_SELECT: &str = "SELECT c.id, c.title, c.created_at, c.updated_at, c.pinned, c.archived,
  (SELECT m.content FROM messages m WHERE m.conversation_id = c.id AND m.role IN ('user','assistant') AND m.content <> ''
   ORDER BY m.ord DESC LIMIT 1)
  FROM conversations c";

pub fn list_conversations(conn: &Connection, include_archived: bool) -> rusqlite::Result<Vec<Conversation>> {
    let sql = format!(
        "{CONV_SELECT} {} ORDER BY c.pinned DESC, c.updated_at DESC",
        if include_archived { "" } else { "WHERE c.archived = 0" }
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map([], row_conv)?;
    rows.collect()
}

pub fn get_conversation(conn: &Connection, id: &str) -> rusqlite::Result<Option<Conversation>> {
    conn.query_row(&format!("{CONV_SELECT} WHERE c.id = ?1"), [id], row_conv).optional()
}

pub fn create_conversation(conn: &Connection, title: &str) -> rusqlite::Result<Conversation> {
    let id = new_id();
    let t = now();
    conn.execute(
        "INSERT INTO conversations (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![id, title, t],
    )?;
    Ok(Conversation { id, title: title.into(), created_at: t.clone(), updated_at: t, pinned: false, archived: false, preview: String::new() })
}

pub fn rename_conversation(conn: &Connection, id: &str, title: &str) -> rusqlite::Result<usize> {
    conn.execute("UPDATE conversations SET title = ?2 WHERE id = ?1", params![id, title])
}

pub fn set_flags(conn: &Connection, id: &str, pinned: bool, archived: bool) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE conversations SET pinned = ?2, archived = ?3 WHERE id = ?1",
        params![id, pinned as i64, archived as i64],
    )
}

pub fn delete_conversation(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM messages_fts WHERE rowid IN (SELECT fts_rowid FROM messages WHERE conversation_id = ?1 AND fts_rowid IS NOT NULL)",
        [id],
    )?;
    conn.execute("DELETE FROM messages WHERE conversation_id = ?1", [id])?;
    conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
    Ok(())
}

pub fn touch(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
    Ok(())
}

// ───────────────────────────── messages ─────────────────────────────

pub fn insert_message(conn: &Connection, id: &str, conv: &str, role: &str, content: &str, payload: &Payload) -> rusqlite::Result<String> {
    let created = now();
    let ord: i64 = conn.query_row(
        "SELECT COALESCE(MAX(ord), 0) + 1 FROM messages WHERE conversation_id = ?1",
        [conv],
        |r| r.get(0),
    )?;
    conn.execute(
        "INSERT INTO messages (id, conversation_id, ord, role, content, payload, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![id, conv, ord, role, content, serde_json::to_string(payload).unwrap_or_default(), created],
    )?;
    Ok(created)
}

fn delete_message_fts(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM messages_fts WHERE rowid = (SELECT fts_rowid FROM messages WHERE id = ?1)",
        [id],
    )?;
    conn.execute("UPDATE messages SET fts_rowid = NULL WHERE id = ?1 AND fts_rowid IS NOT NULL", [id])?;
    Ok(())
}

/// (Re)index a message for history search. Does nothing if the message (or its conversation)
/// no longer exists, e.g. the conversation was deleted while the assistant was answering.
pub fn index_message_fts(conn: &Connection, id: &str, conv: &str, content: &str, norm: &str) -> rusqlite::Result<()> {
    let exists = conn
        .query_row("SELECT 1 FROM messages WHERE id = ?1 AND conversation_id = ?2", params![id, conv], |_| Ok(()))
        .optional()?
        .is_some();
    if !exists {
        return Ok(());
    }
    delete_message_fts(conn, id)?;
    if !content.trim().is_empty() {
        conn.execute(
            "INSERT INTO messages_fts (content, norm, conversation_id, message_id) VALUES (?1,?2,?3,?4)",
            params![content, norm, conv, id],
        )?;
        conn.execute("UPDATE messages SET fts_rowid = ?2 WHERE id = ?1", params![id, conn.last_insert_rowid()])?;
    }
    Ok(())
}

pub fn delete_message(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    delete_message_fts(conn, id)?;
    conn.execute("DELETE FROM messages WHERE id = ?1", [id])?;
    Ok(())
}

pub fn read_payload(conn: &Connection, id: &str) -> rusqlite::Result<Option<Payload>> {
    let p: Option<Option<String>> = conn.query_row("SELECT payload FROM messages WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    Ok(p.map(|p| p.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()))
}

/// Keep hunk decisions the user already made (resolve_proposal may race with the agent).
pub fn merge_statuses(existing: &Payload, new: &mut Payload) {
    let mut st: HashMap<&str, &str> = HashMap::new();
    for p in existing.proposals.iter().flatten() {
        for h in &p.hunks {
            if h.status != "pending" {
                st.insert(h.id.as_str(), h.status.as_str());
            }
        }
    }
    for p in new.proposals.iter_mut().flatten() {
        for h in &mut p.hunks {
            if let Some(s) = st.get(h.id.as_str()) {
                h.status = s.to_string();
            }
        }
    }
}

/// Write an assistant message's content + payload, preserving recorded hunk decisions.
pub fn update_assistant(conn: &Connection, id: &str, content: &str, payload: &mut Payload) -> rusqlite::Result<()> {
    if let Some(existing) = read_payload(conn, id)? {
        merge_statuses(&existing, payload);
    }
    conn.execute(
        "UPDATE messages SET content = ?2, payload = ?3 WHERE id = ?1",
        params![id, content, serde_json::to_string(payload).unwrap_or_default()],
    )?;
    Ok(())
}

pub struct RawMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub payload: Payload,
    pub created_at: String,
}

pub fn raw_messages(conn: &Connection, conv: &str) -> rusqlite::Result<Vec<RawMessage>> {
    raw_messages_where(conn, conv, "")
}

/// [`raw_messages`] without the tool rows (full tool output, which the history prompt does not
/// use: it quotes the results stored in the assistant's payload).
pub fn history_messages(conn: &Connection, conv: &str) -> rusqlite::Result<Vec<RawMessage>> {
    raw_messages_where(conn, conv, " AND role <> 'tool'")
}

/// Text of the first user message of a conversation.
pub fn first_user_message(conn: &Connection, conv: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT content FROM messages WHERE conversation_id = ?1 AND role = 'user' ORDER BY ord LIMIT 1",
        [conv],
        |r| r.get(0),
    )
    .optional()
}

fn raw_messages_where(conn: &Connection, conv: &str, filter: &str) -> rusqlite::Result<Vec<RawMessage>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT id, role, content, payload, created_at FROM messages WHERE conversation_id = ?1{filter} ORDER BY ord"
    ))?;
    let rows = st.query_map([conv], |r| {
        Ok(RawMessage {
            id: r.get(0)?,
            role: r.get(1)?,
            content: r.get(2)?,
            payload: r.get::<_, Option<String>>(3)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            created_at: r.get(4)?,
        })
    })?;
    rows.collect()
}

/// User + assistant messages for the UI; tool rows are folded into the assistant's toolCalls.
pub fn get_messages(conn: &Connection, conv: &str) -> rusqlite::Result<Vec<ChatMessage>> {
    let raw = raw_messages(conn, conv)?;
    let mut results: HashMap<String, (String, bool)> = HashMap::new();
    for m in raw.iter().filter(|m| m.role == "tool") {
        if let Some(id) = &m.payload.tool_call_id {
            results.insert(id.clone(), (m.content.clone(), m.payload.is_error.unwrap_or(false)));
        }
    }
    Ok(raw
        .into_iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .map(|m| {
            let mut tool_calls = m.payload.tool_calls;
            for c in tool_calls.iter_mut().flatten() {
                if c.result.is_none() {
                    if let Some((r, e)) = results.get(&c.id) {
                        c.result = Some(r.clone());
                        c.is_error = Some(*e);
                    }
                }
            }
            ChatMessage {
                id: m.id,
                conversation_id: conv.to_string(),
                role: m.role,
                content: m.content,
                created_at: m.created_at,
                context: m.payload.context,
                tool_calls,
                proposals: m.payload.proposals,
                reasoning: m.payload.reasoning,
            }
        })
        .collect())
}

/// Find the message holding a proposal and record hunk decisions in it.
pub fn resolve_proposal(conn: &Connection, proposal_id: &str, decisions: &HashMap<String, String>) -> rusqlite::Result<bool> {
    let like = format!("%{}%", proposal_id.replace('%', "").replace('_', "\\_"));
    let found: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT id, payload FROM messages WHERE role = 'assistant' AND payload LIKE ?1 ESCAPE '\\' LIMIT 1",
            [like],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((mid, payload)) = found else { return Ok(false) };
    let mut p: Payload = payload.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let mut hit = false;
    for prop in p.proposals.iter_mut().flatten().filter(|pp| pp.id == proposal_id) {
        for h in &mut prop.hunks {
            if let Some(d) = decisions.get(&h.id) {
                if d == "accepted" || d == "rejected" || d == "pending" {
                    h.status = d.clone();
                    hit = true;
                }
            }
        }
    }
    if hit {
        conn.execute("UPDATE messages SET payload = ?2 WHERE id = ?1", params![mid, serde_json::to_string(&p).unwrap_or_default()])?;
    }
    Ok(hit)
}

pub fn count_role(conn: &Connection, conv: &str, role: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND role = ?2",
        params![conv, role],
        |r| r.get(0),
    )
}

pub fn store_embedding(conn: &Connection, id: &str, v: &[f32]) -> rusqlite::Result<()> {
    let mut b = Vec::with_capacity(v.len() * 2);
    for x in v {
        b.extend_from_slice(&half::f16::from_f32(*x).to_le_bytes());
    }
    conn.execute("UPDATE messages SET embedding = ?2 WHERE id = ?1", params![id, b])?;
    Ok(())
}

pub fn decode_embedding(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(2).map(|c| half::f16::from_le_bytes([c[0], c[1]]).to_f32()).collect()
}

pub fn enabled_roots(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut st = conn.prepare("SELECT path FROM roots WHERE enabled = 1")?;
    let rows = st.query_map([], |r| r.get(0))?;
    rows.collect()
}

// ───────────────────────────── memory & glossary ─────────────────────────────

fn row_mem(r: &rusqlite::Row) -> rusqlite::Result<Memory> {
    Ok(Memory { id: r.get(0)?, text: r.get(1)?, created_at: r.get(2)?, source: r.get::<_, Option<String>>(3)?.unwrap_or_else(|| "user".into()) })
}

pub fn list_memories(conn: &Connection) -> rusqlite::Result<Vec<Memory>> {
    let mut st = conn.prepare("SELECT id, text, created_at, source FROM memories ORDER BY id DESC")?;
    let rows = st.query_map([], row_mem)?;
    rows.collect()
}

pub fn add_memory(conn: &Connection, text: &str, source: &str) -> rusqlite::Result<Memory> {
    let t = now();
    conn.execute("INSERT INTO memories (text, created_at, source) VALUES (?1, ?2, ?3)", params![text, t, source])?;
    Ok(Memory { id: conn.last_insert_rowid(), text: text.into(), created_at: t, source: source.into() })
}

pub fn update_memory(conn: &Connection, id: i64, text: &str) -> rusqlite::Result<usize> {
    conn.execute("UPDATE memories SET text = ?2 WHERE id = ?1", params![id, text])
}

pub fn delete_memory(conn: &Connection, id: i64) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM memories WHERE id = ?1", [id])
}

fn row_gl(r: &rusqlite::Row) -> rusqlite::Result<GlossaryEntry> {
    Ok(GlossaryEntry { id: r.get(0)?, term: r.get(1)?, definition: r.get(2)?, aliases: r.get(3)?, created_at: r.get(4)? })
}

pub fn list_glossary(conn: &Connection) -> rusqlite::Result<Vec<GlossaryEntry>> {
    let mut st = conn.prepare("SELECT id, term, definition, aliases, created_at FROM glossary ORDER BY term COLLATE NOCASE")?;
    let rows = st.query_map([], row_gl)?;
    rows.collect()
}

pub fn upsert_glossary(conn: &Connection, term: &str, definition: &str, aliases: Option<&str>) -> rusqlite::Result<GlossaryEntry> {
    conn.execute(
        "INSERT INTO glossary (term, definition, aliases, created_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(term) DO UPDATE SET term = excluded.term, definition = excluded.definition, aliases = excluded.aliases",
        params![term, definition, aliases, now()],
    )?;
    conn.query_row("SELECT id, term, definition, aliases, created_at FROM glossary WHERE term = ?1", [term], row_gl)
}

pub fn delete_glossary(conn: &Connection, id: i64) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM glossary WHERE id = ?1", [id])
}

#[cfg(test)]
pub fn test_db() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE roots (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, added_at TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE conversations (id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages (id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE, ord INTEGER NOT NULL, role TEXT NOT NULL, content TEXT NOT NULL, payload TEXT, created_at TEXT NOT NULL, embedding BLOB, fts_rowid INTEGER);
         CREATE VIRTUAL TABLE messages_fts USING fts5(content, norm, conversation_id UNINDEXED, message_id UNINDEXED, tokenize='unicode61 remove_diacritics 0');
         CREATE TABLE memories (id INTEGER PRIMARY KEY, text TEXT NOT NULL, created_at TEXT NOT NULL, source TEXT);
         CREATE TABLE glossary (id INTEGER PRIMARY KEY, term TEXT NOT NULL UNIQUE COLLATE NOCASE, definition TEXT NOT NULL, aliases TEXT, created_at TEXT NOT NULL);",
    )
    .unwrap();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_roundtrip_and_fold() {
        let c = test_db();
        let conv = create_conversation(&c, "").unwrap();
        insert_message(&c, "u1", &conv.id, "user", "Tere", &Payload::default()).unwrap();
        let mut p = Payload {
            tool_calls: Some(vec![ToolCallInfo { id: "c1".into(), name: "read_file".into(), args: serde_json::json!({}), result: None, is_error: None }]),
            proposals: Some(vec![EditProposal {
                id: "p1".into(), conversation_id: conv.id.clone(), message_id: "a1".into(), path: "x".into(), kind: "text".into(), summary: String::new(),
                hunks: vec![EditHunk { id: "h1".into(), old_text: Some("a".into()), new_text: Some("b".into()), cell: None, insert: None, status: "pending".into() }],
            }]),
            ..Default::default()
        };
        insert_message(&c, "a1", &conv.id, "assistant", "", &p).unwrap();
        insert_message(&c, "t1", &conv.id, "tool", "RESULT", &Payload { tool_call_id: Some("c1".into()), ..Default::default() }).unwrap();
        // user decides before the agent writes its final payload
        let mut d = HashMap::new();
        d.insert("h1".to_string(), "accepted".to_string());
        assert!(resolve_proposal(&c, "p1", &d).unwrap());
        update_assistant(&c, "a1", "Valmis", &mut p).unwrap();
        let msgs = get_messages(&c, &conv.id).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].tool_calls.as_ref().unwrap()[0].result.as_deref(), Some("RESULT"));
        assert_eq!(msgs[1].proposals.as_ref().unwrap()[0].hunks[0].status, "accepted");
        let list = list_conversations(&c, false).unwrap();
        assert_eq!(list[0].preview, "Valmis");
        delete_conversation(&c, &conv.id).unwrap();
        assert!(list_conversations(&c, true).unwrap().is_empty());
    }

    #[test]
    fn message_fts_keyed_by_rowid() {
        let c = test_db();
        let fts = |c: &Connection| -> i64 { c.query_row("SELECT count(*) FROM messages_fts", [], |r| r.get(0)).unwrap() };
        let a = create_conversation(&c, "").unwrap();
        let b = create_conversation(&c, "").unwrap();
        insert_message(&c, "m1", &a.id, "user", "tere", &Payload::default()).unwrap();
        insert_message(&c, "m2", &b.id, "user", "head aega", &Payload::default()).unwrap();
        index_message_fts(&c, "m1", &a.id, "tere", "tere").unwrap();
        index_message_fts(&c, "m1", &a.id, "tere jälle", "tere jälle").unwrap(); // re-index replaces
        index_message_fts(&c, "m2", &b.id, "head aega", "head aeg").unwrap();
        assert_eq!(fts(&c), 2);
        let rid: i64 = c.query_row("SELECT fts_rowid FROM messages WHERE id='m1'", [], |r| r.get(0)).unwrap();
        let content: String = c.query_row("SELECT content FROM messages_fts WHERE rowid = ?1", [rid], |r| r.get(0)).unwrap();
        assert_eq!(content, "tere jälle");
        delete_conversation(&c, &a.id).unwrap();
        assert_eq!(fts(&c), 1);
        // conversation deleted during a run: indexing the vanished message is a no-op
        index_message_fts(&c, "m1", &a.id, "hilja", "hilja").unwrap();
        assert_eq!(fts(&c), 1);
        delete_message(&c, "m2").unwrap();
        assert_eq!(fts(&c), 0);
    }

    #[test]
    fn glossary_upsert() {
        let c = test_db();
        let a = upsert_glossary(&c, "KMKR", "käibemaksukohustuslase number", None).unwrap();
        let b = upsert_glossary(&c, "kmkr", "VAT number", Some("KMKR nr")).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(list_glossary(&c).unwrap().len(), 1);
        assert_eq!(b.definition, "VAT number");
    }
}
