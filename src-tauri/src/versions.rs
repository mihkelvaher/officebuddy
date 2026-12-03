//! STUB — workstream D2 replaces this with versions/mod.rs.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Version { pub id: i64, pub path: String, pub size: i64, pub created_at: String, pub reason: String, pub label: Option<String> }
pub fn snapshot(_state: &crate::state::AppState, _path: &std::path::Path, _reason: &str, _label: Option<&str>) -> anyhow::Result<Option<Version>> { Ok(None) }
