//! STUB — workstream A replaces this with extract/mod.rs. Signatures per docs/CONTRACT.md.
pub struct Segment { pub text: String, pub locator: Option<serde_json::Value> }
pub struct Extracted { pub title: Option<String>, pub segments: Vec<Segment> }
pub const SUPPORTED_EXTS: &[&str] = &["txt", "md"];
pub fn supported(ext: &str) -> bool { SUPPORTED_EXTS.contains(&ext) }
pub fn extract(path: &std::path::Path) -> anyhow::Result<Extracted> {
    let t = std::fs::read_to_string(path)?;
    Ok(Extracted { title: None, segments: chunk_text(&t, 1800, 200).into_iter().map(|text| Segment { text, locator: None }).collect() })
}
pub fn chunk_text(text: &str, _size: usize, _overlap: usize) -> Vec<String> { vec![text.to_string()] }
pub fn has_prose(_text: &str) -> bool { true }
