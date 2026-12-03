//! Turning a user's query into FTS5 MATCH expressions.
//!
//! Every query word becomes an OR-group of its alternative terms (the folded word itself plus
//! the stems/lemmas of the enabled language modules). Words are OR-ed together; how many of
//! them a file contains is measured separately as "coverage" (DigUp §3.3 step B).

use crate::lang::LangRegistry;

/// More words than this are ignored (keeps MATCH expressions and coverage queries bounded).
pub const MAX_WORDS: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// The folded word as typed.
    pub token: String,
    /// Alternatives to match: the token first, then stems/lemmas. Never empty.
    pub alts: Vec<String>,
    /// Match alternatives as prefixes (`"term"*`).
    pub prefix: bool,
}

pub fn build_words(lang: &LangRegistry, query: &str) -> Vec<Word> {
    words_from_analysis(lang.analyze(query))
}

/// `analyzed` = (folded token, terms) pairs as returned by `LangRegistry::analyze`.
pub fn words_from_analysis(analyzed: Vec<(String, Vec<String>)>) -> Vec<Word> {
    let n = analyzed.len();
    let mut words: Vec<Word> = Vec::new();
    for (i, (token, terms)) in analyzed.into_iter().enumerate() {
        if words.len() >= MAX_WORDS {
            break;
        }
        let token = token.trim().to_string();
        if token.is_empty() || words.iter().any(|w| w.token == token) {
            continue;
        }
        let mut alts: Vec<String> = Vec::new();
        for a in std::iter::once(token.clone()).chain(terms) {
            let a = a.trim().to_string();
            if a.chars().any(char::is_alphanumeric) && !alts.contains(&a) {
                alts.push(a);
            }
        }
        if alts.is_empty() {
            continue;
        }
        let len = token.chars().count();
        let is_last = i + 1 == n;
        // Last word: the user may still be typing it. Words of 3+ letters: also find
        // longer forms ("budget" → "budgets", "Grok" → "Grok4"). 1–2 letter words stay whole.
        let prefix = len >= 3 || (is_last && len >= 2);
        words.push(Word { token, alts, prefix });
    }
    words
}

/// One quoted FTS5 phrase. Double quotes inside are escaped by doubling them.
pub fn phrase(term: &str, prefix: bool) -> String {
    let mut s = String::with_capacity(term.len() + 3);
    s.push('"');
    s.push_str(&term.replace('"', "\"\""));
    s.push('"');
    // FTS5 prefix queries on a single character are very expensive; keep them whole.
    if prefix && term.chars().count() >= 2 {
        s.push('*');
    }
    s
}

/// `("a"* OR "b"*)` for one word.
pub fn word_expr(w: &Word) -> String {
    let parts: Vec<String> = w.alts.iter().map(|a| phrase(a, w.prefix)).collect();
    format!("({})", parts.join(" OR "))
}

/// MATCH expression for any of `words`, optionally restricted to columns
/// (`Some("{text norm}")`, `Some("name")`). Returns None when there is nothing to match.
pub fn match_expr(words: &[Word], columns: Option<&str>) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    let body = words.iter().map(word_expr).collect::<Vec<_>>().join(" OR ");
    Some(match columns {
        Some(c) => format!("{c} : ({body})"),
        None => body,
    })
}

/// Does a folded token of document text match this word?
pub fn token_matches(token: &str, w: &Word) -> bool {
    w.alts.iter().any(|a| {
        if w.prefix && a.chars().count() >= 2 {
            token.starts_with(a.as_str())
        } else {
            token == a
        }
    })
}

/// DigUp lookup mode: every word contains a digit and (a letter or ≥ 4 chars) — IDs, codes,
/// invoice numbers. Keyword evidence then dominates meaning.
pub fn is_lookup(words: &[Word]) -> bool {
    !words.is_empty()
        && words.iter().all(|w| {
            let t = &w.token;
            t.chars().any(|c| c.is_ascii_digit() || c.is_numeric())
                && (t.chars().any(char::is_alphabetic) || t.chars().count() >= 4)
        })
}

/// Lookup mode judged on what the user typed: every whitespace-separated token is ID-like.
/// Catches IDs the tokenizer splits apart ("INV-2026-0143" → inv, 2026, 0143).
pub fn is_lookup_text(text: &str) -> bool {
    let tokens: Vec<&str> = text
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|t| !t.is_empty())
        .collect();
    !tokens.is_empty()
        && tokens.iter().all(|t| {
            t.chars().any(char::is_numeric) && (t.chars().any(char::is_alphabetic) || t.chars().count() >= 4)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(pairs: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        pairs
            .iter()
            .map(|(t, ts)| (t.to_string(), ts.iter().map(|s| s.to_string()).collect()))
            .collect()
    }

    #[test]
    fn builds_words_with_prefix_rules() {
        let w = words_from_analysis(a(&[
            ("an", &["an"]),
            ("running", &["running", "run"]),
            ("x", &["x"]),
            ("ab", &["ab"]),
        ]));
        assert_eq!(w.len(), 4);
        assert!(!w[0].prefix, "2-letter word in the middle stays whole");
        assert!(w[1].prefix);
        assert_eq!(w[1].alts, vec!["running", "run"]);
        assert!(!w[2].prefix, "1-letter word never prefix");
        assert!(w[3].prefix, "last word of 2 letters is a prefix (typing)");
    }

    #[test]
    fn dedupes_and_skips_symbols() {
        let w = words_from_analysis(a(&[("tere", &["tere"]), ("tere", &["tere"]), ("--", &[])]));
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn escapes_quotes_and_special_chars() {
        assert_eq!(phrase("ab\"c", false), "\"ab\"\"c\"");
        assert_eq!(phrase("x", true), "\"x\"");
        assert_eq!(phrase("näide", true), "\"näide\"*");
        let w = Word { token: "a*b".into(), alts: vec!["a*b".into(), "or".into()], prefix: false };
        assert_eq!(word_expr(&w), "(\"a*b\" OR \"or\")");
        let e = match_expr(&[w.clone(), w], Some("{text norm}")).unwrap();
        assert_eq!(e, "{text norm} : ((\"a*b\" OR \"or\") OR (\"a*b\" OR \"or\"))");
        assert!(match_expr(&[], None).is_none());
    }

    #[test]
    fn fts_accepts_generated_expressions() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(text, norm, name, content='', contentless_delete=1, tokenize='unicode61 remove_diacritics 0');
             INSERT INTO t(rowid, text, norm, name) VALUES (1, 'Quarterly budget AND report', 'quarterly budget and report', 'a.txt');
             INSERT INTO t(rowid, text, norm, name) VALUES (-5, '', '', 'budget 2024.xlsx');",
        )
        .unwrap();
        for q in ["budg", "AND OR NOT", "\"quoted\" (paren) {brace} col:on", "a-b c*d ^x", "budget 2024", "Ünïcödé"] {
            let analyzed = crate::lang::tokenize(q).into_iter().map(|t| (t.clone(), vec![t])).collect();
            let words = words_from_analysis(analyzed);
            for cols in [None, Some("{text norm}"), Some("name")] {
                if let Some(e) = match_expr(&words, cols) {
                    let mut st = conn.prepare("SELECT rowid FROM t WHERE t MATCH ?1").unwrap();
                    let n = st.query_map([&e], |r| r.get::<_, i64>(0)).unwrap().count();
                    let _ = n;
                }
            }
        }
        let words = words_from_analysis(vec![("budg".into(), vec!["budg".into()])]);
        let e = match_expr(&words, Some("name")).unwrap();
        let ids: Vec<i64> = conn
            .prepare("SELECT rowid FROM t WHERE t MATCH ?1 AND rowid < 0")
            .unwrap()
            .query_map([&e], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(ids, vec![-5]);
    }

    #[test]
    fn lookup_mode() {
        let w = |t: &str| Word { token: t.into(), alts: vec![t.into()], prefix: false };
        assert!(is_lookup(&[w("inv2024"), w("12345")]));
        assert!(!is_lookup(&[w("invoice"), w("12345")]));
        assert!(!is_lookup(&[w("12")]));
        assert!(!is_lookup(&[]));
        assert!(is_lookup_text("INV-2026-0143"));
        assert!(is_lookup_text(" 12/2026 AB-7 "));
        assert!(!is_lookup_text("arve INV-2026-0143"));
        assert!(!is_lookup_text("12"));
        assert!(!is_lookup_text("  - "));
    }

    #[test]
    fn token_matching() {
        let w = Word { token: "budget".into(), alts: vec!["budget".into(), "budg".into()], prefix: true };
        assert!(token_matches("budgets", &w));
        assert!(!token_matches("bud", &w));
        let whole = Word { token: "ab".into(), alts: vec!["ab".into()], prefix: false };
        assert!(token_matches("ab", &whole));
        assert!(!token_matches("abc", &whole));
    }
}
