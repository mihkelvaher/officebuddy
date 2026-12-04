//! Pure edit logic: pi-style exact-text edits with a normalized fallback, argument shims for
//! small models, and bulk find/replace hunk generation. No I/O here (unit-tested).

use regex::{Regex, RegexBuilder};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, PartialEq)]
pub struct EditPair {
    pub old_text: String,
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub struct EditArgs {
    pub path: String,
    pub edits: Vec<EditPair>,
}

/// A planned replacement of `content[start..end]` (byte offsets in the working copy).
#[derive(Debug, Clone, PartialEq)]
pub struct Replacement {
    pub start: usize,
    pub end: usize,
    /// Exact original text of the span (what the UI must find in its buffer).
    pub old: String,
    pub new: String,
}

// ───────────────────────────── argument shims ─────────────────────────────

fn str_field(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k)).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    })
}

const OLD_KEYS: &[&str] = &["old_text", "oldText", "old_string", "old"];
const NEW_KEYS: &[&str] = &["new_text", "newText", "new_string", "new"];

fn edit_pair(v: &Value, i: usize, many: bool) -> Result<EditPair, String> {
    let at = if many { format!("edits[{i}]") } else { "edit".to_string() };
    if !v.is_object() {
        return Err(format!("Edit tool input is invalid. {at} must be an object with old_text and new_text."));
    }
    let old_text = str_field(v, OLD_KEYS).ok_or_else(|| format!("Edit tool input is invalid. {at} is missing old_text."))?;
    let new_text = str_field(v, NEW_KEYS).ok_or_else(|| format!("Edit tool input is invalid. {at} is missing new_text."))?;
    Ok(EditPair { old_text, new_text })
}

/// Lenient parsing of edit_file arguments (pi `prepareEditArguments`):
/// - `edits` as a JSON string → parsed
/// - `edits` as a single object → wrapped
/// - top-level `old_text`/`new_text` (or camelCase) → folded into `edits`
/// - camelCase `oldText`/`newText` inside edits accepted
pub fn prepare_edit_args(args: &Value) -> Result<EditArgs, String> {
    let path = str_field(args, &["path", "file_path", "filePath", "file"])
        .filter(|s| !s.trim().is_empty())
        .ok_or("Edit tool input is invalid. path is required.")?;
    let mut edits_v = args.get("edits").cloned().unwrap_or(Value::Null);
    if let Value::String(s) = &edits_v {
        edits_v = serde_json::from_str(s).map_err(|e| format!("Edit tool input is invalid. edits must be an array of {{old_text, new_text}} objects ({e})."))?;
    }
    let mut items: Vec<Value> = match edits_v {
        Value::Array(a) => a,
        Value::Object(_) => vec![edits_v],
        Value::Null => vec![],
        _ => return Err("Edit tool input is invalid. edits must be an array of {old_text, new_text} objects.".into()),
    };
    if str_field(args, OLD_KEYS).is_some() {
        items.push(args.clone());
    }
    if items.is_empty() {
        return Err("Edit tool input is invalid. edits must contain at least one replacement.".into());
    }
    let many = items.len() > 1;
    let edits = items.iter().enumerate().map(|(i, v)| edit_pair(v, i, many)).collect::<Result<Vec<_>, _>>()?;
    Ok(EditArgs { path: path.trim().to_string(), edits })
}

// ───────────────────────────── normalized matching ─────────────────────────────

/// Normalized text with a map from each normalized char to the original byte span.
pub struct NormText {
    pub text: String,
    /// One entry per *char* of `text`: (orig_start, orig_end) byte offsets.
    pub map: Vec<(usize, usize)>,
}

fn map_char(c: char) -> Option<char> {
    Some(match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '`' | '´' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' | '«' | '»' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}' => return None,
        c => c,
    })
}

/// NFKC (per grapheme), smart quotes → ASCII, dashes → '-', special spaces → ' ',
/// zero-width chars dropped, every whitespace run collapsed to one space, trimmed.
pub fn normalize_for_match(s: &str) -> NormText {
    let mut text = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    let mut pending_ws: Option<(usize, usize)> = None;
    for (gi, g) in s.grapheme_indices(true) {
        let gend = gi + g.len();
        for c in g.nfkc() {
            let Some(c) = map_char(c) else { continue };
            if c.is_whitespace() {
                pending_ws = Some(match pending_ws {
                    Some((st, _)) => (st, gend),
                    None => (gi, gend),
                });
            } else {
                if let Some(span) = pending_ws.take() {
                    if !text.is_empty() {
                        text.push(' ');
                        map.push(span);
                    }
                }
                text.push(c);
                map.push((gi, gend));
            }
        }
    }
    NormText { text, map }
}

/// Byte offsets of non-overlapping occurrences.
fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return vec![];
    }
    hay.match_indices(needle).map(|(i, _)| i).collect()
}

enum Found {
    One(usize, usize),
    None,
    Many(usize),
}

fn locate(content: &str, norm: &NormText, old: &str) -> Found {
    let exact = find_all(content, old);
    match exact.len() {
        1 => return Found::One(exact[0], exact[0] + old.len()),
        n if n > 1 => return Found::Many(n),
        _ => {}
    }
    let needle = normalize_for_match(old).text;
    if needle.is_empty() {
        return Found::None;
    }
    let len_c = needle.chars().count();
    // byte offset in normalized text → char index → original span. A hit that starts or ends
    // inside the expansion of one original character (NFKC "ﬁ" → "fi") would replace the
    // whole character, changing text outside the match: not a match.
    let hits: Vec<(usize, usize)> = find_all(&norm.text, &needle)
        .into_iter()
        .map(|b| norm.text[..b].chars().count())
        .filter(|&ci| {
            let last = ci + len_c - 1;
            (ci == 0 || norm.map[ci - 1] != norm.map[ci]) && norm.map.get(last + 1).is_none_or(|next| *next != norm.map[last])
        })
        .map(|ci| (norm.map[ci].0, norm.map[ci + len_c - 1].1))
        .collect();
    match hits.len() {
        0 => Found::None,
        1 => Found::One(hits[0].0, hits[0].1),
        n => Found::Many(n),
    }
}

/// Plan edits against `content` (all matched against the same text, pi semantics).
/// Error messages mirror pi so the model can self-correct.
pub fn plan_edits(content: &str, path: &str, edits: &[EditPair]) -> Result<Vec<Replacement>, String> {
    if edits.is_empty() {
        return Err("Edit tool input is invalid. edits must contain at least one replacement.".into());
    }
    let many = edits.len() > 1;
    let norm = normalize_for_match(content);
    let mut reps: Vec<(usize, Replacement)> = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        if e.old_text.is_empty() {
            return Err(if many {
                format!("edits[{i}].old_text must not be empty in {path}. To add text, use write_text.")
            } else {
                format!("old_text must not be empty in {path}. To add text, use write_text.")
            });
        }
        match locate(content, &norm, &e.old_text) {
            Found::One(s, end) => reps.push((i, Replacement { start: s, end, old: content[s..end].to_string(), new: e.new_text.clone() })),
            Found::None => {
                return Err(if many {
                    format!("Could not find edits[{i}] in {path}. The old_text must match exactly including all whitespace and newlines. Use read_file to see the current text.")
                } else {
                    format!("Could not find the exact text in {path}. The old_text must match exactly including all whitespace and newlines. Use read_file to see the current text.")
                })
            }
            Found::Many(n) => {
                return Err(if many {
                    format!("Found {n} occurrences of edits[{i}] in {path}. Each old_text must be unique. Please provide more context to make it unique.")
                } else {
                    format!("Found {n} occurrences of the text in {path}. The text must be unique. Please provide more context to make it unique.")
                })
            }
        }
    }
    reps.sort_by_key(|(_, r)| r.start);
    for w in reps.windows(2) {
        if w[1].1.start < w[0].1.end {
            let (a, b) = (w[0].0.min(w[1].0), w[0].0.max(w[1].0));
            return Err(format!("edits[{a}] and edits[{b}] overlap in {path}. Merge them into one edit or target disjoint regions."));
        }
    }
    if reps.iter().all(|(_, r)| r.old == r.new) {
        return Err(format!(
            "No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
        ));
    }
    let reps: Vec<(usize, Replacement)> = reps.into_iter().filter(|(_, r)| r.old != r.new).collect();
    // The editor applies each accepted change on its own by finding its old text, which must
    // then occur exactly once (overlapping occurrences count), also after the other changes.
    for (k, (i, r)) in reps.iter().enumerate() {
        let others: Vec<Replacement> = reps.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, (_, r))| r.clone()).collect();
        let n = count_overlapping(content, &r.old);
        if n != 1 {
            return Err(if many {
                format!("Found {n} occurrences of edits[{i}] in {path}. Each old_text must be unique. Please provide more context to make it unique.")
            } else {
                format!("Found {n} occurrences of the text in {path}. The text must be unique. Please provide more context to make it unique.")
            });
        }
        if !others.is_empty() && count_overlapping(&apply_replacements(content, &others), &r.old) != 1 {
            return Err(format!(
                "edits[{i}].old_text would no longer be unique in {path} after the other edits (another new_text contains it). Give edits[{i}] more context or merge the edits."
            ));
        }
    }
    Ok(reps.into_iter().map(|(_, r)| r).collect())
}

/// Occurrences of `needle` in `hay`, overlapping ones included (as the editors count them).
pub fn count_overlapping(hay: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut n = 0;
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        n += 1;
        from += i + needle.chars().next().map_or(1, char::len_utf8);
    }
    n
}

/// Apply non-overlapping replacements (any order) to `content`.
pub fn apply_replacements(content: &str, reps: &[Replacement]) -> String {
    let mut sorted: Vec<&Replacement> = reps.iter().collect();
    sorted.sort_by_key(|r| r.start);
    let mut out = String::with_capacity(content.len());
    let mut cur = 0;
    for r in sorted {
        if r.start < cur {
            continue;
        }
        out.push_str(&content[cur..r.start]);
        out.push_str(&r.new);
        cur = r.end;
    }
    out.push_str(&content[cur..]);
    out
}

// ───────────────────────────── replace_in_files ─────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct ReplaceOpts {
    pub find: String,
    pub replace: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
}

pub fn build_regex(o: &ReplaceOpts) -> Result<Regex, String> {
    if o.find.is_empty() {
        return Err("find must not be empty.".into());
    }
    let mut pat = if o.regex { o.find.clone() } else { regex::escape(&o.find) };
    if o.whole_word {
        pat = format!(r"\b(?:{pat})\b");
    }
    if !o.match_case {
        pat = format!("(?i){pat}");
    }
    if o.replace.chars().count() > MAX_REPLACE_CHARS {
        return Err(format!("replace is too long (max {MAX_REPLACE_CHARS} characters). Use edit_file for large changes."));
    }
    RegexBuilder::new(&pat)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| format!("Invalid regular expression: {e}"))
}

/// Most matches one replace_in_files call may change (over all files).
pub const MAX_MATCHES: usize = 200;
/// Longest replacement text (and longest expanded replacement for one match).
pub const MAX_REPLACE_CHARS: usize = 2000;
/// Compiled regex size limit (bytes) so a pathological pattern can't eat memory.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

pub fn too_many_matches_msg() -> String {
    format!("Too many matches (more than {MAX_MATCHES}). Narrow the search: use a more specific find text, whole_word, match_case, or fewer paths.")
}

const CTX: usize = 40;

fn back_chars(s: &str, from: usize, n: usize, floor: usize) -> usize {
    let mut pos = from;
    for _ in 0..n {
        if pos <= floor {
            break;
        }
        pos = s[..pos].char_indices().next_back().map(|(i, _)| i).unwrap_or(0);
    }
    pos.max(floor)
}

fn fwd_chars(s: &str, from: usize, n: usize, ceil: usize) -> usize {
    let mut pos = from;
    for _ in 0..n {
        if pos >= ceil {
            break;
        }
        pos += s[pos..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    pos.min(ceil)
}

/// One hunk per occurrence (`old`, `new`), with ~40 chars of context so each `old` is unique.
/// Occurrences whose context windows touch are merged into one hunk (hunks never overlap).
/// Stops with an error once more than `max_matches` matches are found (counted per match,
/// not per merged hunk).
pub fn replace_hunks(text: &str, re: &Regex, o: &ReplaceOpts, max_matches: usize) -> Result<Vec<(String, String)>, String> {
    replace_hunks_counted(text, re, o, max_matches).map(|(h, _)| h)
}

/// [`replace_hunks`] that also returns the number of matches.
pub fn replace_hunks_counted(text: &str, re: &Regex, o: &ReplaceOpts, max_matches: usize) -> Result<(Vec<(String, String)>, usize), String> {
    let mut matches: Vec<(usize, usize, String)> = Vec::new();
    for caps in re.captures_iter(text) {
        let m = caps.get(0).unwrap();
        if m.start() == m.end() {
            continue;
        }
        let rep = if o.regex {
            let mut dst = String::new();
            caps.expand(&o.replace, &mut dst);
            dst
        } else {
            o.replace.clone()
        };
        if rep.len() > MAX_REPLACE_CHARS && rep.chars().count() > MAX_REPLACE_CHARS {
            return Err(format!("A replacement is too long (max {MAX_REPLACE_CHARS} characters). Use a simpler replace pattern."));
        }
        if rep != m.as_str() {
            if matches.len() >= max_matches {
                return Err(too_many_matches_msg());
            }
            matches.push((m.start(), m.end(), rep));
        }
    }
    // group matches whose windows overlap
    let mut groups: Vec<(usize, usize, Vec<usize>)> = Vec::new(); // (ws, we, match idxs)
    for (i, (s, e, _)) in matches.iter().enumerate() {
        let ws = back_chars(text, *s, CTX, 0);
        let we = fwd_chars(text, *e, CTX, text.len());
        if let Some(last) = groups.last_mut() {
            if ws <= last.1 {
                last.1 = last.1.max(we);
                last.2.push(i);
                continue;
            }
        }
        groups.push((ws, we, vec![i]));
    }
    // widen until unique (bounded by neighbouring groups)
    let n = groups.len();
    for gi in 0..n {
        let floor = if gi > 0 { groups[gi - 1].1 } else { 0 };
        let ceil = if gi + 1 < n { groups[gi + 1].0 } else { text.len() };
        for _ in 0..8 {
            let (ws, we) = (groups[gi].0, groups[gi].1);
            if count_overlapping(text, &text[ws..we]) <= 1 {
                break;
            }
            let nws = back_chars(text, ws, CTX, floor);
            let nwe = fwd_chars(text, we, CTX, ceil);
            if nws == ws && nwe == we {
                break;
            }
            groups[gi].0 = nws;
            groups[gi].1 = nwe;
        }
    }
    let n = matches.len();
    let hunks = groups
        .into_iter()
        .map(|(ws, we, idxs)| {
            let mut new = String::new();
            let mut cur = ws;
            for i in idxs {
                let (s, e, rep) = &matches[i];
                new.push_str(&text[cur..*s]);
                new.push_str(rep);
                cur = *e;
            }
            new.push_str(&text[cur..we]);
            (text[ws..we].to_string(), new)
        })
        .collect();
    Ok((hunks, n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ep(o: &str, n: &str) -> EditPair {
        EditPair { old_text: o.into(), new_text: n.into() }
    }

    #[test]
    fn unique_exact_match() {
        let c = "Tere, maailm!\nTeine rida.";
        let r = plan_edits(c, "a.txt", &[ep("maailm", "Eesti")]).unwrap();
        assert_eq!(apply_replacements(c, &r), "Tere, Eesti!\nTeine rida.");
        assert_eq!(r[0].old, "maailm");
    }

    #[test]
    fn multiple_occurrences_error() {
        let c = "aa bb aa";
        let e = plan_edits(c, "a.txt", &[ep("aa", "x")]).unwrap_err();
        assert!(e.starts_with("Found 2 occurrences of the text in a.txt"), "{e}");
        let e = plan_edits(c, "a.txt", &[ep("bb", "y"), ep("aa", "x")]).unwrap_err();
        assert!(e.starts_with("Found 2 occurrences of edits[1] in a.txt"), "{e}");
    }

    #[test]
    fn not_found_and_empty() {
        let e = plan_edits("abc", "f.md", &[ep("zzz", "x")]).unwrap_err();
        assert!(e.starts_with("Could not find the exact text in f.md"), "{e}");
        let e = plan_edits("abc", "f.md", &[ep("a", "b"), ep("zzz", "x")]).unwrap_err();
        assert!(e.starts_with("Could not find edits[1] in f.md"), "{e}");
        let e = plan_edits("abc", "f.md", &[ep("", "x")]).unwrap_err();
        assert_eq!(e, "old_text must not be empty in f.md. To add text, use write_text.");
        let e = plan_edits("abc", "f.md", &[]).unwrap_err();
        assert!(e.contains("at least one replacement"));
        let e = plan_edits("abc", "f.md", &[ep("abc", "abc")]).unwrap_err();
        assert!(e.starts_with("No changes made to f.md"));
    }

    #[test]
    fn normalized_fallback_maps_to_original_span() {
        let c = "Ta ütles: „Tere tulemast“ – ja\n  läks   ära.";
        // model typed ASCII quotes, a plain hyphen and single spaces / no newline
        let r = plan_edits(c, "a.txt", &[ep("\"Tere tulemast\" - ja läks ära", "X")]).unwrap();
        assert_eq!(r[0].old, "„Tere tulemast“ – ja\n  läks   ära");
        assert_eq!(apply_replacements(c, &r), "Ta ütles: X.");
        // NBSP + NFKC (ﬁ ligature) + decomposed õ
        let c2 = "100\u{00A0}eurot ja ﬁrma Po\u{0303}ltsamaa";
        let r = plan_edits(c2, "b.txt", &[ep("100 eurot ja firma Põltsamaa", "Y")]).unwrap();
        assert_eq!(apply_replacements(c2, &r), "Y");
        // normalized duplicate is still an error
        let e = plan_edits("a  b a b", "c.txt", &[ep("a\tb", "z")]).unwrap_err();
        assert!(e.starts_with("Found 2 occurrences"), "{e}");
    }

    #[test]
    fn normalized_match_never_splits_an_original_character() {
        // "irma" matches the NFKC form of "ﬁrma" from its second char: replacing the original
        // span would silently drop the "f" too
        assert!(plan_edits("ﬁrma", "a.txt", &[ep("irma", "IRMA")]).unwrap_err().starts_with("Could not find"));
        assert!(plan_edits("ﬁrma", "a.txt", &[ep("f", "x")]).unwrap_err().starts_with("Could not find"));
        assert_eq!(plan_edits("ﬁrma", "a.txt", &[ep("fir", "x")]).unwrap()[0].old, "ﬁr");
        let r = plan_edits("uus ﬁrma", "a.txt", &[ep("firma", "ettevõte")]).unwrap();
        assert_eq!(apply_replacements("uus ﬁrma", &r), "uus ettevõte");
    }

    #[test]
    fn overlap_detected() {
        let c = "one two three four";
        let e = plan_edits(c, "a.txt", &[ep("two three", "x"), ep("three four", "y")]).unwrap_err();
        assert_eq!(e, "edits[0] and edits[1] overlap in a.txt. Merge them into one edit or target disjoint regions.");
        let r = plan_edits(c, "a.txt", &[ep("four", "4"), ep("one", "1")]).unwrap();
        assert_eq!(apply_replacements(c, &r), "1 two three 4");
    }

    #[test]
    fn every_hunk_stays_applicable_on_its_own() {
        // overlapping occurrence: "aa" is found once by a left-to-right scan, twice by the editor
        let e = plan_edits("aaa", "a.txt", &[ep("aa", "b")]).unwrap_err();
        assert!(e.starts_with("Found 2 occurrences"), "{e}");
        // the first new_text repeats the second old_text: after accepting edit 0, edit 1's old
        // text is ambiguous and the editor could not apply it
        let c = "Tähtaeg: reede. Vastutaja: Mari.";
        let e = plan_edits(c, "a.txt", &[ep("Tähtaeg: reede", "Tähtaeg: reede, kinnitab Mari."), ep("Mari.", "Jaan.")]).unwrap_err();
        assert!(e.contains("edits[1].old_text would no longer be unique"), "{e}");
        let ok = plan_edits(c, "a.txt", &[ep("Tähtaeg: reede", "Tähtaeg: esmaspäev"), ep("Mari.", "Jaan.")]).unwrap();
        assert_eq!(apply_replacements(c, &ok), "Tähtaeg: esmaspäev. Vastutaja: Jaan.");
    }

    #[test]
    fn shims() {
        let a = prepare_edit_args(&json!({"path":"a","edits":[{"old_text":"x","new_text":"y"}]})).unwrap();
        assert_eq!(a.edits, vec![ep("x", "y")]);
        let a = prepare_edit_args(&json!({"path":"a","edits":"[{\"oldText\":\"x\",\"newText\":\"y\"}]"})).unwrap();
        assert_eq!(a.edits, vec![ep("x", "y")]);
        let a = prepare_edit_args(&json!({"path":"a","edits":{"oldText":"x","newText":"y"}})).unwrap();
        assert_eq!(a.edits, vec![ep("x", "y")]);
        let a = prepare_edit_args(&json!({"path":"a","old_text":"x","new_text":""})).unwrap();
        assert_eq!(a.edits, vec![ep("x", "")]);
        let a = prepare_edit_args(&json!({"file_path":"a","oldText":"x","newText":"y"})).unwrap();
        assert_eq!(a.path, "a");
        assert!(prepare_edit_args(&json!({"path":"a"})).unwrap_err().contains("at least one"));
        assert!(prepare_edit_args(&json!({"edits":[]})).unwrap_err().contains("path is required"));
        assert!(prepare_edit_args(&json!({"path":"a","edits":[{"old_text":"x"}]})).unwrap_err().contains("missing new_text"));
    }

    #[test]
    fn replace_hunks_basic_and_unique() {
        let text = format!("{}Firma A{}firma B{}", "x".repeat(100), "y".repeat(100), "z".repeat(100));
        let o = ReplaceOpts { find: "firma".into(), replace: "ettevõte".into(), ..Default::default() };
        let re = build_regex(&o).unwrap();
        let h = replace_hunks(&text, &re, &o, MAX_MATCHES).unwrap();
        assert_eq!(h.len(), 2);
        for (old, new) in &h {
            assert_eq!(text.matches(old.as_str()).count(), 1);
            assert!(new.contains("ettevõte"));
        }
        // applying all hunks gives the full replacement
        let mut t = text.clone();
        for (old, new) in &h {
            t = t.replacen(old.as_str(), new, 1);
        }
        assert_eq!(t, re.replace_all(&text, "ettevõte"));
    }

    #[test]
    fn replace_hunks_merge_close_and_options() {
        let text = "kass ja kass ja koer";
        let o = ReplaceOpts { find: "kass".into(), replace: "kiisu".into(), match_case: true, ..Default::default() };
        let re = build_regex(&o).unwrap();
        let h = replace_hunks(text, &re, &o, MAX_MATCHES).unwrap();
        assert_eq!(h, vec![(text.to_string(), "kiisu ja kiisu ja koer".to_string())]);
        let o = ReplaceOpts { find: "kass".into(), replace: "x".into(), whole_word: true, match_case: true, ..Default::default() };
        let re = build_regex(&o).unwrap();
        assert!(replace_hunks("kassid", &re, &o, MAX_MATCHES).unwrap().is_empty());
        let o = ReplaceOpts { find: r"(\d+) EUR".into(), replace: "$1 €".into(), regex: true, match_case: true, ..Default::default() };
        let re = build_regex(&o).unwrap();
        assert_eq!(replace_hunks("hind 12 EUR", &re, &o, MAX_MATCHES).unwrap()[0].1, "hind 12 €");
        // identical replacement produces no hunk
        let o = ReplaceOpts { find: "a".into(), replace: "a".into(), match_case: true, ..Default::default() };
        assert!(replace_hunks("aaa", &build_regex(&o).unwrap(), &o, MAX_MATCHES).unwrap().is_empty());
    }

    #[test]
    fn replace_hunks_are_unique_for_the_editor() {
        // periodic text: the 42-char window occurs once left to right, but ten times overlapping
        let text = "ab".repeat(30);
        let o = ReplaceOpts { find: "^ab".into(), replace: "X".into(), regex: true, match_case: true, ..Default::default() };
        let h = replace_hunks(&text, &build_regex(&o).unwrap(), &o, MAX_MATCHES).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(count_overlapping(&text, &h[0].0), 1, "{h:?}");
    }

    #[test]
    fn replace_limits() {
        // the cap counts matches, even when they would merge into one hunk
        let o = ReplaceOpts { find: "a".into(), replace: "b".into(), whole_word: true, ..Default::default() };
        let re = build_regex(&o).unwrap();
        assert_eq!(replace_hunks(&"a ".repeat(200), &re, &o, MAX_MATCHES).unwrap().len(), 1);
        assert!(replace_hunks(&"a ".repeat(201), &re, &o, MAX_MATCHES).unwrap_err().starts_with("Too many matches"));
        // long replacement text
        let o = ReplaceOpts { find: "a".into(), replace: "x".repeat(MAX_REPLACE_CHARS + 1), ..Default::default() };
        assert!(build_regex(&o).unwrap_err().contains("too long"));
        // expansion blow-up via $0
        let o = ReplaceOpts { find: "a+".into(), replace: "$0".repeat(100), regex: true, ..Default::default() };
        let re = build_regex(&o).unwrap();
        assert!(replace_hunks(&"a".repeat(1000), &re, &o, MAX_MATCHES).unwrap_err().contains("too long"));
        // huge compiled regex is refused
        let o = ReplaceOpts { find: r"\w{1000}{1000}".into(), replace: "x".into(), regex: true, ..Default::default() };
        assert!(build_regex(&o).unwrap_err().starts_with("Invalid regular expression"));
    }
}
