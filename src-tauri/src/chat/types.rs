//! Serializable shapes shared with the UI (see src/lib/api.ts, section chat/).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned: bool,
    pub archived: bool,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItem {
    /// "selection" | "file"
    pub kind: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDoc {
    pub path: String,
    /// "text" | "markdown" | "docx" | "spreadsheet" | "pdf" | "slides" | "image" | "other"
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub dirty: bool,
}

impl OpenDoc {
    /// Kinds whose text the assistant may edit with edit_file / replace_in_files.
    pub fn text_editable(&self) -> bool {
        self.editable && matches!(self.kind.as_str(), "text" | "markdown" | "docx")
    }
    pub fn cells_editable(&self) -> bool {
        self.editable && self.kind == "spreadsheet"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CellChange {
    pub sheet: String,
    pub cell: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditHunk {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<CellChange>,
    /// Insert `new_text` at the "start" or "end" of the file (no old_text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert: Option<String>,
    /// "pending" | "accepted" | "rejected"
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditProposal {
    pub id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub path: String,
    /// "text" | "cells" | "create" (a new file; its one hunk inserts the content)
    pub kind: String,
    pub summary: String,
    pub hunks: Vec<EditHunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Vec<ContextItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposals: Option<Vec<EditProposal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

/// Payload JSON stored in `messages.payload`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Vec<ContextItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposals: Option<Vec<EditProposal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Tool rows: which call this result belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ChatEvent {
    #[serde(rename_all = "camelCase")]
    UserMessage { message: ChatMessage },
    #[serde(rename_all = "camelCase")]
    AssistantStart { message_id: String },
    #[serde(rename_all = "camelCase")]
    Delta { message_id: String, text: String },
    /// Replace the streamed answer text of the message (a tool call the model wrote as text
    /// was taken out of it).
    #[serde(rename_all = "camelCase")]
    ContentReset { message_id: String, text: String },
    #[serde(rename_all = "camelCase")]
    ReasoningDelta { message_id: String, text: String },
    #[serde(rename_all = "camelCase")]
    ToolStart { message_id: String, call: ToolCallInfo },
    #[serde(rename_all = "camelCase")]
    ToolEnd { message_id: String, call: ToolCallInfo },
    #[serde(rename_all = "camelCase")]
    Proposal { proposal: EditProposal },
    #[serde(rename_all = "camelCase")]
    MemorySuggestion { kind: String, text: String, term: Option<String> },
    #[serde(rename_all = "camelCase")]
    TitleChanged { conversation_id: String, title: String },
    #[serde(rename_all = "camelCase")]
    Done { message_id: String },
    #[serde(rename_all = "camelCase")]
    Error { message: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryHit {
    pub conversation_id: String,
    pub message_id: String,
    pub title: String,
    pub snippet: String,
    pub created_at: String,
    pub score: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub id: i64,
    pub text: String,
    pub created_at: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlossaryEntry {
    pub id: i64,
    pub term: String,
    pub definition: String,
    pub aliases: Option<String>,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chat_event_shape() {
        let e = ChatEvent::Delta { message_id: "m".into(), text: "x".into() };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "delta");
        assert_eq!(v["messageId"], "m");
        let e = ChatEvent::MemorySuggestion { kind: "glossary".into(), text: "t".into(), term: None };
        assert_eq!(serde_json::to_value(&e).unwrap()["type"], "memorySuggestion");
    }
}
