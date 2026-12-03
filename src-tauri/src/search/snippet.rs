//! Snippets with «» around matched words. The FTS table is contentless, so FTS5's own
//! snippet()/highlight() can't be used; we re-find the words in the raw chunk text.

use super::query::{token_matches, Word};
use unicode_segmentation::UnicodeSegmentation;

pub const SNIPPET_CHARS: usize = 200;
const LEAD_CHARS: usize = 60;

/// Byte ranges of words in `text` that match any query word.
fn matched_ranges(text: &str, words: &[Word]) -> Vec<(usize, usize)> {
    if words.is_empty() {
        return vec![];
    }
    text.unicode_word_indices()
        .filter(|(_, tok)| {
            let folded = crate::lang::fold(tok);
            words.iter().any(|w| token_matches(&folded, w))
        })
        .map(|(i, tok)| (i, i + tok.len()))
        .collect()
}

/// Byte offset `n` chars before/after `from` (clamped).
fn back_chars(text: &str, from: usize, n: usize) -> usize {
    text[..from].char_indices().rev().nth(n.saturating_sub(1)).map(|(i, _)| i).unwrap_or(0)
}
fn fwd_chars(text: &str, from: usize, n: usize) -> usize {
    text[from..].char_indices().nth(n).map(|(i, _)| from + i).unwrap_or(text.len())
}

/// ~`max_chars` of `text` around the first match, matches wrapped in «», whitespace collapsed.
pub fn make_snippet(text: &str, words: &[Word], max_chars: usize) -> String {
    let ranges = matched_ranges(text, words);
    let mut start = match ranges.first() {
        Some(&(s, _)) => back_chars(text, s, LEAD_CHARS),
        None => 0,
    };
    // Don't start in the middle of a word.
    if start > 0 {
        if let Some(sp) = text[start..].find(char::is_whitespace) {
            let first = ranges.first().map(|r| r.0).unwrap_or(text.len());
            if start + sp < first {
                start += sp;
            }
        }
    }
    let mut end = fwd_chars(text, start, max_chars);
    if end < text.len() {
        if let Some(sp) = text[start..end].rfind(char::is_whitespace) {
            if sp > (end - start) / 2 {
                end = start + sp;
            }
        }
    }
    let mut out = String::with_capacity(end - start + 16);
    if start > 0 {
        out.push('…');
    }
    let mut pos = start;
    for &(s, e) in ranges.iter().filter(|(s, e)| *s >= start && *e <= end) {
        out.push_str(&text[pos..s]);
        out.push('«');
        out.push_str(&text[s..e]);
        out.push('»');
        pos = e;
    }
    out.push_str(&text[pos..end]);
    let mut collapsed = collapse_ws(out.trim());
    if end < text.len() {
        collapsed.push('…');
    }
    collapsed
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !ws {
                out.push(' ');
            }
            ws = true;
        } else {
            out.push(c);
            ws = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(t: &str, prefix: bool) -> Word {
        Word { token: t.into(), alts: vec![t.into()], prefix }
    }

    #[test]
    fn highlights_matches() {
        let s = make_snippet("The Budget for 2024 and budgets\n\nlater.", &[w("budget", true)], 200);
        assert_eq!(s, "The «Budget» for 2024 and «budgets» later.");
    }

    #[test]
    fn whole_words_only_without_prefix() {
        let s = make_snippet("ab abc ab", &[w("ab", false)], 200);
        assert_eq!(s, "«ab» abc «ab»");
    }

    #[test]
    fn windows_around_first_match() {
        let filler = "lorem ipsum ".repeat(50);
        let text = format!("{filler}the target word here {filler}");
        let s = make_snippet(&text, &[w("target", false)], 200);
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.contains("«target»"));
        assert!(s.chars().count() <= 205, "{}", s.chars().count());
    }

    #[test]
    fn no_match_gives_prefix_of_text() {
        let s = make_snippet("Täpitähed ja muu tekst", &[w("zzz", false)], 9);
        assert!(s.starts_with("Täpitähed"));
        assert!(s.ends_with('…'));
    }

    #[test]
    fn unicode_safe() {
        let s = make_snippet("Õunad ja PIRNID — ühes korvis", &[w("pirnid", false), w("õun", true)], 200);
        assert_eq!(s, "«Õunad» ja «PIRNID» — ühes korvis");
    }
}
