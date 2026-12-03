//! STUB — workstream A replaces this with lang/mod.rs. Signatures per docs/CONTRACT.md.
pub trait LanguageModule: Send + Sync {
    fn code(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn quality(&self) -> &'static str;
    fn terms(&self, token: &str) -> Vec<String>;
}
pub struct LangRegistry;
impl LangRegistry {
    pub fn new(_enabled: &[String], _paths: &crate::paths::DataPaths) -> Self { Self }
    pub fn available() -> Vec<(&'static str, &'static str)> { vec![] }
    pub fn normalize(&self, text: &str) -> String { fold(text) }
    pub fn query_terms(&self, query: &str) -> Vec<Vec<String>> { tokenize(query).into_iter().map(|t| vec![t]).collect() }
    pub fn analyze(&self, text: &str) -> Vec<(String, Vec<String>)> { tokenize(text).into_iter().map(|t| (t.clone(), vec![t])).collect() }
}
pub fn fold(text: &str) -> String { text.to_lowercase() }
pub fn tokenize(text: &str) -> Vec<String> { fold(text).split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).map(String::from).collect() }
