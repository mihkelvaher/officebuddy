//! Shared analysis for indexing, searching and the language settings preview.
mod en;
mod et;
mod external;
pub mod spell;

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
    /// Terms used when the token appears in a search query. Defaults to `terms`.
    /// Modules that add compound-word parts to the index return a narrower set here,
    /// so searching "koosolek" doesn't also match every document containing "olek".
    fn query_terms(&self, token: &str) -> Vec<String> {
        self.terms(token)
    }
    /// Whether `spell` works for this module (default: no spell checker).
    fn can_spell(&self) -> bool {
        false
    }
    /// Spelling of one word as written (case matters). `suggest` asks for corrections when
    /// the word is wrong. None = no spell checker or an error.
    fn spell(&self, _word: &str, _suggest: bool) -> Option<Spelling> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spelling {
    Correct,
    /// Misspelled, with suggestions best first (empty when not asked for or none found).
    Misspelled(Vec<String>),
}

fn builtins() -> [Box<dyn LanguageModule>; 2] {
    [Box::new(en::English::new()), Box::new(et::Estonian)]
}

/// A runtime-loaded module for the same language (e.g. the Vabamorf "full"
/// Estonian module in officebuddy_data/modules/et/) replaces the built-in one;
/// without one, or if it fails to load, the built-in module is kept.
fn load_external(paths: &DataPaths, builtin: Box<dyn LanguageModule>) -> Box<dyn LanguageModule> {
    external::load(paths, builtin).unwrap_or_else(|builtin| builtin)
}

pub struct LangRegistry {
    modules: Vec<Box<dyn LanguageModule>>,
}

impl LangRegistry {
    pub fn new(enabled: &[String], paths: &DataPaths) -> Self {
        let modules = builtins()
            .into_iter()
            .filter(|m| enabled.iter().any(|code| code == m.code()))
            .map(|m| load_external(paths, m))
            .collect();
        Self { modules }
    }

    /// The enabled module for `code` if it can check spelling.
    pub fn speller(&self, code: &str) -> Option<&dyn LanguageModule> {
        self.modules.iter().find(|m| m.code() == code && m.can_spell()).map(|m| m.as_ref())
    }

    pub fn available() -> Vec<(&'static str, &'static str)> {
        builtins().iter().map(|m| (m.code(), m.name())).collect()
    }

    fn terms(&self, token: &str) -> Vec<String> {
        self.collect_terms(token, false)
    }

    fn collect_terms(&self, token: &str, query: bool) -> Vec<String> {
        let mut terms = vec![token.to_owned()];
        for module in &self.modules {
            let module_terms = if query { module.query_terms(token) } else { module.terms(token) };
            for term in module_terms {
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
            .map(|word| self.collect_terms(word, true))
            .collect()
    }

    pub fn analyze(&self, text: &str) -> Vec<(String, Vec<String>)> {
        fold(text)
            .unicode_words()
            .map(|word| (word.to_owned(), self.collect_terms(word, true)))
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
        .into_iter()
        .map(|builtin| {
            // Enabled: what search uses right now. Disabled: what it would use if turned on
            // (an installed "full" module, e.g. Vabamorf, replaces the built-in one).
            let probed;
            let m: &dyn LanguageModule = match registry.modules.iter().find(|m| m.code() == builtin.code()) {
                Some(m) => m.as_ref(),
                None => {
                    probed = load_external(&state.paths, builtin);
                    probed.as_ref()
                }
            };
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

/// Install a language module (e.g. Vabamorf for Estonian) from a .zip or folder the user
/// picked. Takes effect after a restart; returns the language code.
#[tauri::command]
pub async fn install_language_module(
    path: String,
    state: tauri::State<'_, Arc<AppState>>,
) -> CmdResult<String> {
    let paths = state.paths.clone();
    let codes: Vec<&'static str> = builtins().iter().map(|m| m.code()).collect();
    tauri::async_runtime::spawn_blocking(move || external::install(&paths, std::path::Path::new(&path), &codes))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .map_err(Into::into)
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
