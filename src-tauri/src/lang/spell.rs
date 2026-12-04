//! Spell checking for the editors (Estonian, through the Vabamorf language module).
//!
//! The editors send the words of the paragraphs they show; we answer which ones are wrong.
//! Suggestions are only computed when asked for (they cost ~2–8 ms a word, a plain check
//! ~0.05 ms), i.e. when the user opens the menu on a marked word.
//!
//! - Words that are not worth checking (numbers, words with digits, ALL-CAPS abbreviations,
//!   URLs, e-mail addresses, CamelCase names, very long tokens) are reported as correct.
//! - Results are cached per language (bounded, least recently used generation is dropped).
//! - "Add to dictionary" words live in `officebuddy_data/spelling-dictionary.json`.
//!   "Ignore" is session-only and handled by the UI.

use super::{LangRegistry, Spelling};
use crate::{
    error::{msg, CmdResult},
    paths::DataPaths,
    state::AppState,
};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

/// Most words checked per call; the UI sends paragraphs in batches below this.
pub const MAX_WORDS_PER_CALL: usize = 2000;
/// Cache entries per generation (two generations are kept).
const CACHE_GENERATION: usize = 20_000;
const MAX_WORD_CHARS: usize = 50;
const DICTIONARY_FILE: &str = "spelling-dictionary.json";
/// Languages with spell checking. Only Estonian has a speller today.
const SPELL_LANGUAGES: &[&str] = &["et"];

/// Whether a word is worth sending to the speller at all.
pub fn should_check(word: &str) -> bool {
    let chars = word.chars().count();
    if !(2..=MAX_WORD_CHARS).contains(&chars) {
        return false;
    }
    if word.contains(|c: char| c.is_numeric() || matches!(c, '@' | '/' | '\\' | '_' | '.' | ':' | '#' | '&' | '=')) {
        return false;
    }
    if !word.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '\'' | '’' | '\u{2011}')) {
        return false;
    }
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 2 {
        return false;
    }
    // ALL-CAPS abbreviations ("EKI", "OÜ") and names like "iPhone" / "McDonald".
    if letters.iter().all(|c| c.is_uppercase()) {
        return false;
    }
    if letters.iter().skip(1).any(|c| c.is_uppercase()) {
        return false;
    }
    true
}

// ── user dictionary ─────────────────────────────────────────────

#[derive(Default, Serialize, Deserialize)]
struct DictFile {
    words: BTreeSet<String>,
}

struct UserDict {
    path: PathBuf,
    words: BTreeSet<String>,
}

impl UserDict {
    fn load(path: PathBuf) -> Self {
        let words = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<DictFile>(&b).ok())
            .map(|f| f.words)
            .unwrap_or_default();
        Self { path, words }
    }

    fn save(&self) -> anyhow::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let file = DictFile { words: self.words.clone() };
        std::fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        std::fs::rename(tmp, &self.path)?;
        Ok(())
    }

    /// "Tallinn" added → only "Tallinn"; "koroona" added → also "Koroona" (sentence start).
    #[cfg(test)]
    fn accepts(&self, word: &str) -> bool {
        dict_accepts(&self.words, word)
    }
}

fn dict_accepts(words: &BTreeSet<String>, word: &str) -> bool {
    words.contains(word) || lower_first(word).is_some_and(|w| words.contains(&w))
}

fn lower_first(word: &str) -> Option<String> {
    let mut chars = word.chars();
    let first = chars.next()?;
    if !first.is_uppercase() {
        return None;
    }
    Some(first.to_lowercase().chain(chars).collect())
}

fn clean_word(word: &str) -> CmdResult<String> {
    let w = word.trim();
    if w.is_empty() || w.chars().count() > MAX_WORD_CHARS || w.contains(char::is_whitespace) {
        return Err(msg("not a single word"));
    }
    Ok(w.to_owned())
}

// ── cache ───────────────────────────────────────────────────────

#[derive(Clone)]
struct Entry {
    ok: bool,
    /// None: not computed yet (only a plain check was done).
    suggestions: Option<Vec<String>>,
}

/// Two-generation cache: lookups promote entries to the current generation; when it fills
/// up, the old generation (words not seen since) is dropped. Approximates LRU cheaply.
#[derive(Default)]
struct Cache {
    hot: HashMap<(String, String), Entry>,
    cold: HashMap<(String, String), Entry>,
}

impl Cache {
    fn get(&mut self, key: &(String, String)) -> Option<Entry> {
        if let Some(e) = self.hot.get(key) {
            return Some(e.clone());
        }
        let e = self.cold.remove(key)?;
        self.put(key.clone(), e.clone());
        Some(e)
    }

    fn put(&mut self, key: (String, String), e: Entry) {
        if self.hot.len() >= CACHE_GENERATION && !self.hot.contains_key(&key) {
            self.cold = std::mem::take(&mut self.hot);
        }
        self.hot.insert(key, e);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.hot.len() + self.cold.len()
    }
}

struct SpellState {
    cache: Mutex<Cache>,
    dict: Mutex<Option<UserDict>>,
}

fn global() -> &'static SpellState {
    static S: OnceLock<SpellState> = OnceLock::new();
    S.get_or_init(|| SpellState { cache: Mutex::new(Cache::default()), dict: Mutex::new(None) })
}

fn with_dict<T>(paths: &DataPaths, f: impl FnOnce(&mut UserDict) -> T) -> T {
    let path = paths.root.join(DICTIONARY_FILE);
    let mut guard = global().dict.lock();
    if guard.as_ref().is_none_or(|d| d.path != path) {
        *guard = Some(UserDict::load(path));
    }
    f(guard.as_mut().expect("loaded above"))
}

// ── checking ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpellResult {
    pub word: String,
    pub ok: bool,
    /// Best first; filled only when the call asked for suggestions and the word is wrong.
    pub suggestions: Vec<String>,
}

/// Distinct words in first-seen order, at most `MAX_WORDS_PER_CALL`.
fn dedupe(words: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    words
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .take(MAX_WORDS_PER_CALL)
        .collect()
}

/// Checks `words` with `spell` (the module's speller), using the cache and user dictionary.
/// `None` from the speller (an error) counts as correct, so a failure never marks text red.
fn check_words(
    lang: &str,
    words: Vec<String>,
    suggest: bool,
    accepted: impl Fn(&str) -> bool,
    spell: impl Fn(&str, bool) -> Option<Spelling>,
) -> Vec<SpellResult> {
    let state = global();
    dedupe(words)
        .into_iter()
        .map(|word| {
            if !should_check(&word) || accepted(&word) {
                return SpellResult { word, ok: true, suggestions: vec![] };
            }
            let key = (lang.to_owned(), word.clone());
            let cached = state.cache.lock().get(&key);
            let entry = match cached {
                Some(e) if e.ok || !suggest || e.suggestions.is_some() => e,
                _ => {
                    let e = match spell(&word, suggest) {
                        Some(Spelling::Correct) => Entry { ok: true, suggestions: None },
                        Some(Spelling::Misspelled(s)) => Entry { ok: false, suggestions: suggest.then_some(s) },
                        None => return SpellResult { word, ok: true, suggestions: vec![] },
                    };
                    state.cache.lock().put(key, e.clone());
                    e
                }
            };
            SpellResult {
                word,
                ok: entry.ok,
                suggestions: if suggest { entry.suggestions.unwrap_or_default() } else { vec![] },
            }
        })
        .collect()
}

fn check_with_registry(
    registry: &LangRegistry,
    paths: &DataPaths,
    lang: &str,
    words: Vec<String>,
    suggest: bool,
) -> CmdResult<Vec<SpellResult>> {
    let speller = registry
        .speller(lang)
        .ok_or_else(|| msg(format!("spell checking is not available for {lang:?}")))?;
    let dict: BTreeSet<String> = with_dict(paths, |d| d.words.clone());
    Ok(check_words(lang, words, suggest, |w| dict_accepts(&dict, w), |w, s| speller.spell(w, s)))
}

// ── commands ────────────────────────────────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpellStatus {
    /// Spell checking can run now (Estonian module with a speller is loaded).
    pub available: bool,
    /// The user's on/off setting.
    pub enabled: bool,
    /// Languages that can be checked now (e.g. ["et"]).
    pub languages: Vec<String>,
    /// Why it is not available: "languageOff" (Estonian turned off in Languages) or
    /// "noModule" (the Estonian language module is not installed or has no speller).
    pub reason: Option<String>,
}

#[tauri::command]
pub async fn spell_status(state: tauri::State<'_, Arc<AppState>>) -> CmdResult<SpellStatus> {
    let settings = state.settings();
    let registry = state.lang.read();
    let languages: Vec<String> = SPELL_LANGUAGES
        .iter()
        .filter(|l| registry.speller(l).is_some())
        .map(|l| l.to_string())
        .collect();
    let reason = if !languages.is_empty() {
        None
    } else if !settings.languages.iter().any(|l| l == "et") {
        Some("languageOff".into())
    } else {
        Some("noModule".into())
    };
    Ok(SpellStatus { available: !languages.is_empty(), enabled: settings.spell_check, languages, reason })
}

/// Check up to `MAX_WORDS_PER_CALL` distinct words in `lang` ("et"). With `suggest`, wrong
/// words come with suggestions (slower: ask only for the word the user clicked).
#[tauri::command]
pub async fn spell_check(
    lang: String,
    words: Vec<String>,
    suggest: Option<bool>,
    state: tauri::State<'_, Arc<AppState>>,
) -> CmdResult<Vec<SpellResult>> {
    let registry: Arc<RwLock<LangRegistry>> = state.lang.clone();
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        check_with_registry(&registry.read(), &paths, &lang, words, suggest.unwrap_or(false))
    })
    .await
    .map_err(|e| msg(e.to_string()))?
}

#[tauri::command]
pub async fn spell_add_word(word: String, state: tauri::State<'_, Arc<AppState>>) -> CmdResult<()> {
    let word = clean_word(&word)?;
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_dict(&paths, |d| {
            if d.words.insert(word) {
                d.save()?;
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| msg(e.to_string()))?
}

#[tauri::command]
pub async fn spell_remove_word(word: String, state: tauri::State<'_, Arc<AppState>>) -> CmdResult<()> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_dict(&paths, |d| {
            if d.words.remove(word.trim()) {
                d.save()?;
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| msg(e.to_string()))?
}

#[tauri::command]
pub async fn spell_dictionary(state: tauri::State<'_, Arc<AppState>>) -> CmdResult<Vec<String>> {
    let paths = state.paths.clone();
    tauri::async_runtime::spawn_blocking(move || with_dict(&paths, |d| d.words.iter().cloned().collect()))
        .await
        .map_err(|e| msg(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, path::Path};

    #[test]
    fn skips_words_not_worth_checking() {
        for w in ["2024", "B12", "EKI", "OÜ", "iPhone", "McDonald", "a", "x", "www.ee", "mari@ee.ee", "a_b", "https://x", "1.5", "§3"] {
            assert!(!should_check(w), "{w}");
        }
        for w in ["maja", "Maja", "e-post", "Tallinn", "ülemiste", "Õunad", "tänu’"] {
            assert!(should_check(w), "{w}");
        }
        assert!(!should_check(&"a".repeat(60)));
    }

    #[test]
    fn dictionary_accepts_capitalized_forms_of_lowercase_words() {
        let mut d = UserDict { path: PathBuf::new(), words: BTreeSet::new() };
        d.words.insert("koroonaviirus".into());
        d.words.insert("Mihkel".into());
        assert!(d.accepts("koroonaviirus") && d.accepts("Koroonaviirus"));
        assert!(d.accepts("Mihkel") && !d.accepts("mihkel"));
        assert!(!d.accepts("koroona"));
    }

    #[test]
    fn dictionary_round_trips_through_its_file() {
        let root = std::env::temp_dir().join(format!("ob-spell-{}", uuid::Uuid::new_v4()));
        let paths = DataPaths { root: root.clone() };
        with_dict(&paths, |d| {
            d.words.insert("Põltsamaa-Kalju".into());
            d.save().unwrap();
        });
        let reloaded = UserDict::load(root.join(DICTIONARY_FILE));
        assert!(reloaded.words.contains("Põltsamaa-Kalju"));
        // a broken file is treated as empty, not an error
        std::fs::write(root.join(DICTIONARY_FILE), b"{broken").unwrap();
        assert!(UserDict::load(root.join(DICTIONARY_FILE)).words.is_empty());
        std::fs::remove_dir_all(root).unwrap();
        assert!(clean_word("two words").is_err() && clean_word("  sõna ").unwrap() == "sõna");
    }

    #[test]
    fn checks_dedupe_cache_and_skip() {
        let calls = Cell::new(0);
        let fake = |w: &str, suggest: bool| {
            calls.set(calls.get() + 1);
            Some(if w.starts_with("vale") {
                Spelling::Misspelled(if suggest { vec!["vala".into()] } else { vec![] })
            } else {
                Spelling::Correct
            })
        };
        let lang = format!("test-{}", uuid::Uuid::new_v4()); // own cache keys
        let words: Vec<String> = ["maja", "valesti1", "valeks", "maja", "EKI", "lisatud", "valeks"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let r = check_words(&lang, words.clone(), false, |w| w == "lisatud", fake);
        assert_eq!(r.iter().map(|r| r.word.as_str()).collect::<Vec<_>>(), ["maja", "valesti1", "valeks", "EKI", "lisatud"]);
        assert_eq!(r.iter().map(|r| r.ok).collect::<Vec<_>>(), [true, true, false, true, true]);
        assert_eq!(calls.get(), 2, "only maja and valeks reach the speller");
        // cached: no new speller calls
        check_words(&lang, words, false, |_| false, fake);
        assert_eq!(calls.get(), 3, "lisatud is new now, the rest is cached");
        // suggestions are computed on demand, then cached
        let r = check_words(&lang, vec!["valeks".into()], true, |_| false, fake);
        assert_eq!(r[0].suggestions, ["vala"]);
        assert_eq!(calls.get(), 4);
        let r = check_words(&lang, vec!["valeks".into()], true, |_| false, fake);
        assert_eq!(r[0].suggestions, ["vala"]);
        assert_eq!(calls.get(), 4);
        // speller errors never mark words
        let r = check_words(&lang, vec!["tundmatu".into()], false, |_| false, |_, _| None);
        assert!(r[0].ok);
        // cap
        let many: Vec<String> = (0..MAX_WORDS_PER_CALL + 50).map(|i| format!("sõna{}", "a".repeat(i % 40) + &i.to_string())).collect();
        assert!(check_words(&lang, many, false, |_| true, fake).len() <= MAX_WORDS_PER_CALL);
    }

    #[test]
    fn cache_drops_the_older_generation() {
        let mut c = Cache::default();
        let k = |i: usize| ("et".to_string(), i.to_string());
        for i in 0..CACHE_GENERATION {
            c.put(k(i), Entry { ok: true, suggestions: None });
        }
        assert!(c.get(&k(0)).is_some());
        c.put(k(CACHE_GENERATION), Entry { ok: true, suggestions: None });
        // k(0) moved to cold; touching it promotes it again
        assert!(c.get(&k(0)).is_some());
        assert!(c.len() <= 2 * CACHE_GENERATION);
    }

    /// Needs the built module: `modules/vabamorf/build.sh`, then
    /// `cargo test --lib lang::spell -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn vabamorf_spells_and_suggests() {
        let paths = DataPaths { root: Path::new(env!("CARGO_MANIFEST_DIR")).join("../officebuddy_data") };
        let registry = LangRegistry::new(&["et".into()], &paths);
        let speller = registry.speller("et").expect("build the module with modules/vabamorf/build.sh first");
        assert_eq!(speller.spell("koosolekul", false), Some(Spelling::Correct));
        assert_eq!(speller.spell("Tallinn", false), Some(Spelling::Correct));
        assert!(matches!(speller.spell("tallinn", false), Some(Spelling::Misspelled(_))));
        let Some(Spelling::Misspelled(s)) = speller.spell("krijutatud", true) else { panic!() };
        println!("krijutatud → {s:?}");
        assert!(s.contains(&"kirjutatud".to_string()));
        let tmp = DataPaths { root: std::env::temp_dir().join(format!("ob-spell-{}", uuid::Uuid::new_v4())) };
        let words = "Koosolekul arutati eelarvet ja krijutatud otsust EKI 2024 tanan"
            .split(' ')
            .map(String::from)
            .collect();
        let started = std::time::Instant::now();
        let r = check_with_registry(&registry, &tmp, "et", words, false).unwrap();
        println!("{:?} in {:?}", r.iter().filter(|r| !r.ok).map(|r| &r.word).collect::<Vec<_>>(), started.elapsed());
        let wrong: Vec<&str> = r.iter().filter(|r| !r.ok).map(|r| r.word.as_str()).collect();
        assert_eq!(wrong, ["krijutatud", "tanan"]);
        let r = check_with_registry(&registry, &tmp, "et", vec!["tanan".into()], true).unwrap();
        println!("tanan → {:?}", r[0].suggestions);
        assert!(r[0].suggestions.contains(&"tänan".to_string()));
        assert!(check_with_registry(&registry, &tmp, "en", vec!["x".into()], false).is_err());
    }
}
