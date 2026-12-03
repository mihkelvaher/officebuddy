//! STUB — workstream C replaces this with llm/mod.rs. Signatures per docs/CONTRACT.md.
use crate::{paths::DataPaths, settings::Settings};
pub struct ChatRequest { pub messages: Vec<serde_json::Value>, pub tools: Vec<serde_json::Value>, pub temperature: Option<f32>, pub max_tokens: Option<u32> }
pub enum ChatDelta { Content(String), Reasoning(String) }
pub struct ToolCall { pub id: String, pub name: String, pub arguments: String }
pub struct ChatResponse { pub content: String, pub reasoning: Option<String>, pub tool_calls: Vec<ToolCall>, pub finish_reason: String }
#[derive(Debug, Clone, serde::Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus { pub installed: bool }
pub struct LlmManager;
impl LlmManager {
    pub const EMBED_DIMS: usize = 768;
    pub fn new(_paths: DataPaths, _settings: Settings) -> Self { Self }
    pub fn update_settings(&self, _s: &Settings) {}
    pub fn embed_fingerprint(&self) -> Option<String> { None }
    pub async fn embed_documents(&self, _items: &[(Option<String>, String)]) -> anyhow::Result<Vec<Vec<f32>>> { anyhow::bail!("no embedding model") }
    pub async fn embed_query(&self, _q: &str) -> anyhow::Result<Vec<f32>> { anyhow::bail!("no embedding model") }
    pub async fn chat(&self, _req: ChatRequest, _cancel: tokio_util::sync::CancellationToken, _on_delta: &mut (dyn FnMut(ChatDelta) + Send)) -> anyhow::Result<ChatResponse> { anyhow::bail!("no chat model") }
    pub fn status(&self) -> RuntimeStatus { RuntimeStatus::default() }
}
