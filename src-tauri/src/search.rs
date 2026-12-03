//! STUB — workstream B replaces this with search/mod.rs. Signatures per docs/CONTRACT.md.
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery { pub text: String, pub limit: Option<usize>, pub folder: Option<String>, pub meaning: Option<bool>, pub exts: Option<Vec<String>> }
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit { pub path: String, pub name: String, pub ext: String, pub score: f32, pub snippet: String, pub locator: Option<serde_json::Value>, pub match_kind: String, pub strong: bool }
pub async fn search(_state: &crate::state::AppState, _q: SearchQuery) -> anyhow::Result<Vec<SearchHit>> { Ok(vec![]) }
