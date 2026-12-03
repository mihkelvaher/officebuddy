//! pi-style agent loop: up to MAX_TURNS model turns per user message; tools run sequentially;
//! errors become tool results so the model can retry; the last turn has no tools.

use super::prompt::{self, HistTurn};
use super::store;
use super::tools::{self, ToolCtx};
use super::types::*;
use crate::llm::{ChatDelta, ChatRequest};
use crate::state::AppState;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::ipc::Channel;
use tokio_util::sync::CancellationToken;

pub const MAX_TURNS: usize = 8;

pub struct RunInput {
    pub conversation_id: String,
    pub user_message_id: String,
    pub assistant_id: String,
    pub text: String,
    pub context: Vec<ContextItem>,
    pub docs: Vec<OpenDoc>,
}

/// First ~6 words of the user's first message.
pub fn title_from(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut t = words.iter().take(6).cloned().collect::<Vec<_>>().join(" ");
    t = t.trim_end_matches(|c: char| matches!(c, ',' | ';' | ':' | '.' | '-')).to_string();
    t = prompt::truncate_chars(&t, 60);
    if words.len() > 6 && !t.ends_with('…') {
        t.push('…');
    }
    t
}

fn context_labels(ctx: &[ContextItem]) -> String {
    if ctx.is_empty() {
        return String::new();
    }
    format!("[Attached: {}]\n", ctx.iter().map(|c| if c.label.is_empty() { c.path.as_str() } else { c.label.as_str() }).collect::<Vec<_>>().join("; "))
}

/// Previous exchanges of this conversation (before `before_id`) as history turns.
pub fn history_turns(raw: &[store::RawMessage], before_id: &str) -> Vec<HistTurn> {
    let mut turns: Vec<HistTurn> = Vec::new();
    for m in raw {
        if m.id == before_id {
            break;
        }
        match m.role.as_str() {
            "user" => turns.push(HistTurn {
                user: format!("{}{}", context_labels(m.payload.context.as_deref().unwrap_or(&[])), m.content),
                ..Default::default()
            }),
            "assistant" => {
                if let Some(t) = turns.last_mut() {
                    if !t.assistant.is_empty() {
                        t.assistant.push_str("\n\n");
                    }
                    t.assistant.push_str(&m.content);
                    t.tool_notes.extend(m.payload.tool_calls.iter().flatten().map(prompt::tool_note));
                    t.outcome_notes.extend(prompt::proposal_notes(m.payload.proposals.as_deref().unwrap_or(&[])));
                }
            }
            _ => {}
        }
    }
    turns
}

fn send(ch: &Channel<ChatEvent>, e: ChatEvent) {
    let _ = ch.send(e);
}

fn persist(state: &AppState, id: &str, content: &str, payload: &mut Payload) {
    let db = state.db.lock();
    if let Err(e) = store::update_assistant(&db, id, content, payload) {
        log::warn!("chat: persisting assistant message failed: {e}");
    }
}

pub async fn run(state: Arc<AppState>, input: RunInput, channel: Channel<ChatEvent>, cancel: CancellationToken) {
    let aid = input.assistant_id.clone();
    send(&channel, ChatEvent::AssistantStart { message_id: aid.clone() });
    let settings = state.settings();
    let budget = (settings.chat_context as usize).max(2048) * 3;
    let max_tokens = (settings.chat_context / 4).clamp(512, 2048);

    // ── build context (short DB lock) ──
    let (memories, glossary, raw) = {
        let db = state.db.lock();
        (
            store::list_memories(&db).unwrap_or_default(),
            store::list_glossary(&db).unwrap_or_default(),
            store::raw_messages(&db, &input.conversation_id).unwrap_or_default(),
        )
    };
    let mut hay = input.text.clone();
    for c in &input.context {
        hay.push('\n');
        hay.push_str(c.text.as_deref().unwrap_or(""));
    }
    for d in &input.docs {
        hay.push('\n');
        hay.push_str(&prompt::truncate_chars(&d.text, 30_000));
    }
    let hay = crate::lang::fold(&hay);
    let system = prompt::system_message(
        prompt::memory_block(&memories),
        prompt::glossary_block(&glossary, &hay),
        prompt::open_files_block(&input.docs),
        &chrono::Local::now().format("%Y-%m-%d").to_string(),
    );
    let user = prompt::user_content(&input.text, &input.context, &input.docs);
    let hist_budget = budget.saturating_sub(system.len() + user.len() + max_tokens as usize * 3).max(1500);
    let turns = history_turns(&raw, &input.user_message_id);
    let mut messages = vec![json!({"role":"system","content":system})];
    messages.extend(prompt::trim_history(&turns, hist_budget));
    messages.push(json!({"role":"user","content":user}));

    let mut ctx = ToolCtx::new(state.clone(), input.conversation_id.clone(), aid.clone(), input.docs);
    let mut content_all = String::new();
    let mut reasoning_all = String::new();
    let mut infos: Vec<ToolCallInfo> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut error: Option<String> = None;

    for turn in 0..MAX_TURNS {
        if cancel.is_cancelled() {
            break;
        }
        prompt::compact_loop(&mut messages, budget.saturating_sub(max_tokens as usize * 3), 2);
        let tools = if turn + 1 == MAX_TURNS { vec![] } else { tools::tool_schemas(&ctx.docs) };
        let req = ChatRequest { messages: messages.clone(), tools, temperature: Some(settings.chat_temperature), max_tokens: Some(max_tokens) };
        let ch = channel.clone();
        let mid = aid.clone();
        let mut need_sep = !content_all.is_empty();
        let mut on_delta = move |d: ChatDelta| match d {
            ChatDelta::Content(t) => {
                if t.is_empty() {
                    return;
                }
                let text = if need_sep { format!("\n\n{t}") } else { t };
                need_sep = false;
                let _ = ch.send(ChatEvent::Delta { message_id: mid.clone(), text });
            }
            ChatDelta::Reasoning(t) => {
                let _ = ch.send(ChatEvent::ReasoningDelta { message_id: mid.clone(), text: t });
            }
        };
        let resp = match state.llm.chat(req, cancel.clone(), &mut on_delta).await {
            Ok(r) => r,
            Err(e) => {
                if !cancel.is_cancelled() {
                    error = Some(e.to_string());
                }
                break;
            }
        };
        if !resp.content.trim().is_empty() {
            if !content_all.is_empty() {
                content_all.push_str("\n\n");
            }
            content_all.push_str(resp.content.trim());
        }
        if let Some(r) = resp.reasoning.as_deref().filter(|r| !r.trim().is_empty()) {
            if !reasoning_all.is_empty() {
                reasoning_all.push_str("\n\n");
            }
            reasoning_all.push_str(r.trim());
        }
        if resp.tool_calls.is_empty() || cancel.is_cancelled() {
            break;
        }
        let calls: Vec<(String, String, String)> = resp
            .tool_calls
            .into_iter()
            .enumerate()
            .map(|(i, c)| (if c.id.is_empty() { format!("call_{turn}_{i}") } else { c.id }, c.name, c.arguments))
            .collect();
        messages.push(json!({
            "role": "assistant",
            "content": resp.content,
            "tool_calls": calls.iter().map(|(id, n, a)| json!({"id": id, "type": "function", "function": {"name": n, "arguments": a}})).collect::<Vec<_>>(),
        }));
        let truncated = resp.finish_reason == "length";
        for (id, name, raw_args) in calls {
            let parsed = tools::parse_args(&raw_args);
            let mut info = ToolCallInfo {
                id: id.clone(),
                name: name.clone(),
                args: parsed.clone().unwrap_or_else(|_| json!({"_raw": prompt::truncate_chars(&raw_args, 2000)})),
                result: None,
                is_error: None,
            };
            send(&channel, ChatEvent::ToolStart { message_id: aid.clone(), call: info.clone() });
            let out = if cancel.is_cancelled() {
                tools::ToolOutput { text: "Cancelled by the user.".into(), is_error: true }
            } else if truncated {
                tools::ToolOutput {
                    text: format!("Tool call \"{name}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments."),
                    is_error: true,
                }
            } else {
                match parsed {
                    Err(e) => tools::ToolOutput { text: e, is_error: true },
                    Ok(a) => {
                        let key = format!("{name}:{a}");
                        let n = seen.entry(key).or_insert(0);
                        *n += 1;
                        if *n > 2 {
                            tools::ToolOutput { text: "You already made this exact call twice. Use the earlier result, try something different, or answer the user.".into(), is_error: true }
                        } else {
                            ctx.execute(&name, &a).await
                        }
                    }
                }
            };
            info.result = Some(out.text.clone());
            info.is_error = Some(out.is_error);
            send(&channel, ChatEvent::ToolEnd { message_id: aid.clone(), call: info.clone() });
            messages.push(json!({"role": "tool", "tool_call_id": id, "name": name, "content": out.text}));
            infos.push(info);
            {
                let db = state.db.lock();
                let tp = Payload { tool_call_id: Some(id.clone()), name: Some(name.clone()), is_error: Some(out.is_error), ..Default::default() };
                let _ = store::insert_message(&db, &store::new_id(), &input.conversation_id, "tool", &out.text, &tp);
            }
            let new_props: Vec<EditProposal> = std::mem::take(&mut ctx.new_proposals);
            if !new_props.is_empty() {
                // persist first so resolve_proposal can find the proposal right away
                let mut p = Payload { tool_calls: Some(infos.clone()), proposals: Some(ctx.proposals.clone()), ..Default::default() };
                persist(&state, &aid, &content_all, &mut p);
                for p in new_props {
                    send(&channel, ChatEvent::Proposal { proposal: p });
                }
            }
            for s in std::mem::take(&mut ctx.suggestions) {
                send(&channel, s);
            }
        }
    }

    // ── finish ──
    let keep = !content_all.trim().is_empty() || !infos.is_empty();
    if keep {
        let mut p = Payload {
            tool_calls: (!infos.is_empty()).then(|| infos.clone()),
            proposals: (!ctx.proposals.is_empty()).then(|| ctx.proposals.clone()),
            reasoning: (!reasoning_all.is_empty()).then(|| reasoning_all.clone()),
            error: error.clone(),
            ..Default::default()
        };
        let norm = state.lang.read().normalize(&content_all);
        let title = {
            let db = state.db.lock();
            let _ = store::update_assistant(&db, &aid, &content_all, &mut p);
            let _ = store::index_message_fts(&db, &aid, &input.conversation_id, &content_all, &norm);
            let _ = store::touch(&db, &input.conversation_id);
            match store::get_conversation(&db, &input.conversation_id) {
                Ok(Some(c)) if c.title.trim().is_empty() => {
                    let first_user = store::raw_messages(&db, &input.conversation_id)
                        .ok()
                        .and_then(|r| r.into_iter().find(|m| m.role == "user").map(|m| m.content))
                        .unwrap_or_else(|| input.text.clone());
                    let t = title_from(&first_user);
                    (!t.is_empty() && store::rename_conversation(&db, &input.conversation_id, &t).is_ok()).then_some(t)
                }
                _ => None,
            }
        };
        if let Some(t) = title {
            send(&channel, ChatEvent::TitleChanged { conversation_id: input.conversation_id.clone(), title: t });
        }
    } else {
        let db = state.db.lock();
        let _ = store::delete_message(&db, &aid);
    }
    if let Some(e) = &error {
        send(&channel, ChatEvent::Error { message: e.clone() });
    }
    send(&channel, ChatEvent::Done { message_id: aid.clone() });

    // ── lazy embeddings for history search (errors ignored) ──
    if keep && state.llm.embed_fingerprint().is_some() && !cancel.is_cancelled() {
        let items = vec![(None, input.text.clone()), (None, content_all.clone())];
        if let Ok(vecs) = state.llm.embed_documents(&items).await {
            let db = state.db.lock();
            for (id, v) in [&input.user_message_id, &aid].into_iter().zip(vecs.iter()) {
                let _ = store::store_embedding(&db, id, v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(title_from("Palun tee kokkuvõte"), "Palun tee kokkuvõte");
        assert_eq!(title_from("Leia kõik lepingud, mis lõppevad sel aastal ja saada"), "Leia kõik lepingud, mis lõppevad sel…");
        assert_eq!(title_from("  "), "");
    }

    #[test]
    fn history_from_raw() {
        let m = |id: &str, role: &str, content: &str, payload: Payload| store::RawMessage {
            id: id.into(), role: role.into(), content: content.into(), payload, created_at: String::new(),
        };
        let raw = vec![
            m("u1", "user", "q1", Payload { context: Some(vec![ContextItem { kind: "file".into(), path: "/a".into(), text: None, label: "a.docx".into() }]), ..Default::default() }),
            m("a1", "assistant", "ans1", Payload {
                tool_calls: Some(vec![ToolCallInfo { id: "c".into(), name: "read_file".into(), args: json!({"path":"/a"}), result: Some("text".into()), is_error: None }]),
                ..Default::default()
            }),
            m("t1", "tool", "text", Payload::default()),
            m("u2", "user", "q2", Payload::default()),
        ];
        let t = history_turns(&raw, "u2");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].user, "[Attached: a.docx]\nq1");
        assert_eq!(t[0].assistant, "ans1");
        assert_eq!(t[0].tool_notes, vec!["read_file(path=\"/a\") → text"]);
    }
}
