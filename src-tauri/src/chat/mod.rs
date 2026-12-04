//! Chat: conversations, agent loop with a small tool set, edit proposals, memory + glossary,
//! history search. Commands mirror src/lib/api.ts section `chat/`.

pub mod agent;
pub mod edit;
pub mod history;
pub mod maths;
pub mod prompt;
pub mod store;
pub mod tools;
mod transform;
pub mod types;

use crate::error::{msg, CmdResult};
use crate::state::AppState;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::ipc::Channel;
use tokio_util::sync::CancellationToken;
pub use types::*;

/// Running agent tasks per conversation (run id + cancel token).
#[derive(Default)]
pub struct ChatRuntime {
    running: Mutex<HashMap<String, (String, CancellationToken)>>,
}

impl ChatRuntime {
    fn start(&self, conversation_id: &str) -> Option<(String, CancellationToken)> {
        let mut r = self.running.lock();
        if r.contains_key(conversation_id) {
            return None;
        }
        let run = (store::new_id(), CancellationToken::new());
        r.insert(conversation_id.to_string(), run.clone());
        Some(run)
    }
    fn finish(&self, conversation_id: &str, run_id: &str) {
        let mut r = self.running.lock();
        if r.get(conversation_id).map(|(id, _)| id == run_id).unwrap_or(false) {
            r.remove(conversation_id);
        }
    }
    pub fn cancel(&self, conversation_id: &str) {
        if let Some((_, t)) = self.running.lock().get(conversation_id) {
            t.cancel();
        }
    }
    pub fn cancel_all(&self) {
        for (_, t) in self.running.lock().values() {
            t.cancel();
        }
    }
    pub fn is_running(&self, conversation_id: &str) -> bool {
        self.running.lock().contains_key(conversation_id)
    }
}

type St<'a> = tauri::State<'a, Arc<AppState>>;

// The commands below are `async`: Tauri then runs them on its worker pool instead of the UI
// (main) thread, so waiting for the shared database lock (held during a search or a version
// snapshot) never freezes the window.

#[tauri::command(async)]
pub fn list_conversations(state: St<'_>, include_archived: Option<bool>) -> CmdResult<Vec<Conversation>> {
    Ok(store::list_conversations(&state.db.lock(), include_archived.unwrap_or(false))?)
}

#[tauri::command(async)]
pub fn create_conversation(state: St<'_>, title: Option<String>) -> CmdResult<Conversation> {
    Ok(store::create_conversation(&state.db.lock(), title.as_deref().unwrap_or("").trim())?)
}

#[tauri::command(async)]
pub fn rename_conversation(state: St<'_>, id: String, title: String) -> CmdResult<()> {
    store::rename_conversation(&state.db.lock(), &id, title.trim())?;
    Ok(())
}

#[tauri::command(async)]
pub fn delete_conversation(state: St<'_>, id: String) -> CmdResult<()> {
    state.chat.cancel(&id);
    store::delete_conversation(&state.db.lock(), &id)?;
    Ok(())
}

#[tauri::command(async)]
pub fn set_conversation_flags(state: St<'_>, id: String, pinned: bool, archived: bool) -> CmdResult<()> {
    store::set_flags(&state.db.lock(), &id, pinned, archived)?;
    Ok(())
}

#[tauri::command(async)]
pub fn get_messages(state: St<'_>, conversation_id: String) -> CmdResult<Vec<ChatMessage>> {
    Ok(store::get_messages(&state.db.lock(), &conversation_id)?)
}

/// Stores the user message, emits `userMessage`, starts the agent loop in the background and
/// returns immediately. Events stream through `channel`.
#[tauri::command]
pub async fn send_message(
    state: St<'_>,
    conversation_id: String,
    text: String,
    context: Vec<ContextItem>,
    open_docs: Vec<OpenDoc>,
    channel: Channel<ChatEvent>,
) -> CmdResult<()> {
    start_message(state.inner().clone(), conversation_id, text, context, open_docs, channel)?;
    Ok(())
}

/// Body of [`send_message`]: stores the user message and spawns the agent run. The returned
/// handle completes after the final `done` event (the app ignores it; tests await it).
pub fn start_message(
    state: Arc<AppState>,
    conversation_id: String,
    text: String,
    context: Vec<ContextItem>,
    open_docs: Vec<OpenDoc>,
    channel: Channel<ChatEvent>,
) -> CmdResult<tauri::async_runtime::JoinHandle<()>> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(msg("Message is empty."));
    }
    if store::get_conversation(&state.db.lock(), &conversation_id)?.is_none() {
        return Err(msg("Conversation not found."));
    }
    let Some((run_id, cancel)) = state.chat.start(&conversation_id) else {
        return Err(msg("The assistant is still answering in this conversation."));
    };
    let user_id = store::new_id();
    let assistant_id = store::new_id();
    let norm = state.lang.read().normalize(&text);
    let stored = (|| -> rusqlite::Result<String> {
        let db = state.db.lock();
        let payload = Payload { context: (!context.is_empty()).then(|| context.clone()), ..Default::default() };
        let created = store::insert_message(&db, &user_id, &conversation_id, "user", &text, &payload)?;
        store::index_message_fts(&db, &user_id, &conversation_id, &text, &norm)?;
        store::insert_message(&db, &assistant_id, &conversation_id, "assistant", "", &Payload::default())?;
        store::touch(&db, &conversation_id)?;
        Ok(created)
    })();
    let created_at = match stored {
        Ok(c) => c,
        Err(e) => {
            state.chat.finish(&conversation_id, &run_id);
            return Err(e.into());
        }
    };
    let _ = channel.send(ChatEvent::UserMessage {
        message: ChatMessage {
            id: user_id.clone(),
            conversation_id: conversation_id.clone(),
            role: "user".into(),
            content: text.clone(),
            created_at,
            context: (!context.is_empty()).then(|| context.clone()),
            tool_calls: None,
            proposals: None,
            reasoning: None,
        },
    });
    let input = agent::RunInput {
        conversation_id: conversation_id.clone(),
        user_message_id: user_id,
        assistant_id,
        text,
        context,
        docs: open_docs,
    };
    Ok(tauri::async_runtime::spawn(async move {
        agent::run(state, input, channel, cancel, run_id).await;
    }))
}

#[tauri::command(async)]
pub fn cancel_chat(state: St<'_>, conversation_id: String) -> CmdResult<()> {
    state.chat.cancel(&conversation_id);
    Ok(())
}

#[tauri::command(async)]
pub fn resolve_proposal(state: St<'_>, proposal_id: String, decisions: HashMap<String, String>) -> CmdResult<()> {
    if !store::resolve_proposal(&state.db.lock(), &proposal_id, &decisions)? {
        return Err(msg("Proposal not found."));
    }
    Ok(())
}

#[tauri::command]
pub async fn search_history(state: St<'_>, query: String) -> CmdResult<Vec<HistoryHit>> {
    Ok(history::search_history(&state, &query).await?)
}

#[tauri::command(async)]
pub fn list_memories(state: St<'_>) -> CmdResult<Vec<Memory>> {
    Ok(store::list_memories(&state.db.lock())?)
}

#[tauri::command(async)]
pub fn add_memory(state: St<'_>, text: String) -> CmdResult<Memory> {
    let t = text.trim();
    if t.is_empty() {
        return Err(msg("Memory text is empty."));
    }
    Ok(store::add_memory(&state.db.lock(), t, "user")?)
}

#[tauri::command(async)]
pub fn update_memory(state: St<'_>, id: i64, text: String) -> CmdResult<()> {
    store::update_memory(&state.db.lock(), id, text.trim())?;
    Ok(())
}

#[tauri::command(async)]
pub fn delete_memory(state: St<'_>, id: i64) -> CmdResult<()> {
    store::delete_memory(&state.db.lock(), id)?;
    Ok(())
}

#[tauri::command(async)]
pub fn list_glossary(state: St<'_>) -> CmdResult<Vec<GlossaryEntry>> {
    Ok(store::list_glossary(&state.db.lock())?)
}

#[tauri::command(async)]
pub fn upsert_glossary(state: St<'_>, term: String, definition: String, aliases: Option<String>) -> CmdResult<GlossaryEntry> {
    let term = term.trim();
    if term.is_empty() {
        return Err(msg("Term is empty."));
    }
    let aliases = aliases.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    Ok(store::upsert_glossary(&state.db.lock(), term, definition.trim(), aliases.as_deref())?)
}

#[tauri::command(async)]
pub fn delete_glossary(state: St<'_>, id: i64) -> CmdResult<()> {
    store::delete_glossary(&state.db.lock(), id)?;
    Ok(())
}
