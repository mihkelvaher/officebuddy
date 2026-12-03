//! Shared analysis for indexing, searching and the language settings preview.
mod en;
mod et;

use crate::{error::CmdResult, paths::DataPaths, state::AppState};
use serde::Serialize;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

pub trait LanguageModule: Send + Sync {
    fn code(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn quality(&self) -> &'static str {
        "basic"
    }
    /// Alternative search terms for a folded token. Stopwords add no alternatives.
    fn terms(&self, token: &str) -> Vec<String>;
}

fn builtins() -> [Box<dyn LanguageModule>; 2] {
    [Box::new(en::English::new()), Box::new(et::Estonian)]
}

/// A future Vabamorf module can load its dictionary from
/// `paths.modules().join("et")` (officebuddy_data/modules/et/) and return a
/// "full" Estonian implementation. The built-in stemmer works without data files.
fn load_external(_paths: &DataPaths) -> Option<Box<dyn LanguageModule>> {
    None
}

pub struct LangRegistry {
    modules: Vec<Box<dyn LanguageModule>>,
}

impl LangRegistry {
    pub fn new(enabled: &[String], paths: &DataPaths) -> Self {
        let modules = builtins()
            .into_iter()
            .filter(|m| enabled.iter().any(|code| code == m.code()))
            .map(|m| {
                if m.code() == "et" {
                    load_external(paths).unwrap_or(m)
                } else {
                    m
                }
            })
            .collect();
        Self { modules }
    }

    pub fn available() -> Vec<(&'static str, &'static str)> {
        builtins().iter().map(|m| (m.code(), m.name())).collect()
    }

    fn terms(&self, token: &str) -> Vec<String> {
        let mut terms = vec![token.to_owned()];
        for module in &self.modules {
            for term in module.terms(token) {
                if !term.is_empty() && !terms.contains(&term) {
                    terms.push(term);
                }
            }
        }
        terms
    }

    pub fn normalize(&self, text: &str) -> String {
        let mut result = String::new();
        for word in fold(text).unicode_words() {
            for term in self.terms(word) {
                if !result.is_empty() {
                    result.push(' ');
                }
                result.push_str(&term);
            }
        }
        result
    }

    pub fn query_terms(&self, query: &str) -> Vec<Vec<String>> {
        fold(query)
            .unicode_words()
            .map(|word| self.terms(word))
            .collect()
    }

    pub fn analyze(&self, text: &str) -> Vec<(String, Vec<String>)> {
        fold(text)
            .unicode_words()
            .map(|word| (word.to_owned(), self.terms(word)))
            .collect()
    }
}

pub fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfkc()
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200d}' | '\u{feff}' | '\u{ad}'))
        .collect::<String>()
        .to_lowercase()
}

pub fn tokenize(text: &str) -> Vec<String> {
    fold(text).unicode_words().map(str::to_owned).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageInfo {
    code: &'static str,
    name: &'static str,
    description: &'static str,
    enabled: bool,
    quality: &'static str,
    available: bool,
}

#[tauri::command]
pub fn list_languages(state: tauri::State<'_, Arc<AppState>>) -> CmdResult<Vec<LanguageInfo>> {
    let enabled = state.settings().languages;
    let registry = state.lang.read();
    Ok(builtins()
        .iter()
        .map(|builtin| {
            let m = registry
                .modules
                .iter()
                .find(|m| m.code() == builtin.code())
                .unwrap_or(builtin);
            LanguageInfo {
                code: m.code(),
                name: m.name(),
                description: m.description(),
                enabled: enabled.iter().any(|code| code == m.code()),
                quality: m.quality(),
                available: true,
            }
        })
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzedToken {
    token: String,
    terms: Vec<String>,
}

#[tauri::command]
pub fn analyze_text(
    text: String,
    state: tauri::State<'_, Arc<AppState>>,
) -> CmdResult<Vec<AnalyzedToken>> {
    Ok(state
        .lang
        .read()
        .analyze(&text)
        .into_iter()
        .map(|(token, terms)| AnalyzedToken { token, terms })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(codes: &[&str]) -> LangRegistry {
        LangRegistry::new(
            &codes.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &DataPaths {
                root: Default::default(),
            },
        )
    }

    #[test]
    fn word_forms_share_terms() {
        let et = registry(&["et"]).query_terms("majad majade majas");
        assert!(
            et[0]
                .iter()
                .any(|term| et.iter().all(|forms| forms.contains(term))),
            "{et:?}"
        );
        let en = registry(&["en"]).query_terms("running runs");
        assert_eq!(en, [vec!["running", "run"], vec!["runs", "run"]]);
    }

    #[test]
    fn exact_terms_survive_stopwords_and_disabled_modules() {
        let r = registry(&["en", "et", "et"]);
        assert!(et::Estonian.terms("ning").is_empty());
        assert!(en::English::new().terms("the").is_empty());
        assert_eq!(r.normalize("ja the"), "ja the");
        let analyzed = r.analyze("Runs maja");
        assert_eq!(analyzed[0].1.iter().filter(|t| *t == "run").count(), 1);
        assert!(analyzed.iter().all(|(word, terms)| &terms[0] == word));
        assert_eq!(registry(&[]).query_terms("Running"), [vec!["running"]]);
    }

    #[test]
    fn folds_compatibility_characters_and_keeps_unicode_words() {
        assert_eq!(
            tokenize("ＭＡ\u{200b}ＪＡ ko\u{ad}er O\u{308}Ö!"),
            ["maja", "koer", "öö"]
        );
        assert_eq!(fold("e\u{200c}\u{200d}\u{feff}t"), "et");
    }
}
