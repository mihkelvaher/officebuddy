use super::{MAX_SEGMENTS, Segment};
use encoding_rs::{Encoding, WINDOWS_1252, WINDOWS_1257};
use serde_json::json;
use std::{borrow::Cow, collections::VecDeque};

pub(super) fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((encoding, skip)) = Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[skip..]).0;
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Cow::Borrowed(utf8);
    }
    let (baltic, errors) = WINDOWS_1257.decode_without_bom_handling(bytes);
    if errors {
        WINDOWS_1252.decode_without_bom_handling(bytes).0
    } else {
        baltic
    }
}

pub fn has_prose(text: &str) -> bool {
    let mut letters = 0usize;
    let mut others = 0usize;
    let mut words = 0usize;
    for word in text.split_whitespace() {
        let before = letters;
        for c in word.chars() {
            if c.is_alphabetic() {
                letters += 1;
            } else {
                others += 1;
            }
        }
        words += usize::from(letters > before);
    }
    words >= 4 && letters.saturating_mul(4) >= others
}

pub fn chunk_text(text: &str, size: usize, overlap: usize) -> Vec<String> {
    chunks(text, size, overlap, false)
}

pub(super) fn segments(text: &str, keep_tabs: bool) -> Vec<Segment> {
    chunks(text, 1800, 200, keep_tabs)
        .into_iter()
        .enumerate()
        .map(|(i, text)| Segment {
            text,
            locator: Some(json!({"chunk": i + 1})),
        })
        .collect()
}

fn trim_space(c: char, keep_tabs: bool) -> bool {
    c.is_whitespace() && !(keep_tabs && c == '\t')
}

fn normalized(text: &str, keep_tabs: bool) -> impl Iterator<Item = char> + '_ {
    let horizontal = move |c: char| matches!(c, ' ' | '\u{a0}') || (c == '\t' && !keep_tabs);
    let mut chars = text
        .trim_matches(|c| trim_space(c, keep_tabs))
        .chars()
        .peekable();
    let mut newlines = 0;
    std::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
            if horizontal(c) {
                while chars.peek().is_some_and(|c| horizontal(*c)) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('\r' | '\n')) {
                    continue;
                }
                return Some(' ');
            }
            if matches!(c, '\r' | '\n') {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if newlines == 2 {
                    continue;
                }
                newlines += 1;
                return Some('\n');
            }
            newlines = 0;
            return Some(c);
        }
    })
}

fn chunks(text: &str, size: usize, overlap: usize, keep_tabs: bool) -> Vec<String> {
    if size == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut chars = normalized(text, keep_tabs).peekable();
    let mut window = VecDeque::new();
    while chunks.len() < MAX_SEGMENTS {
        window.extend(chars.by_ref().take(size - window.len()));
        if window.is_empty() {
            break;
        }
        let last = chars.peek().is_none();
        let mut end = window.len();
        if !last
            && let Some(space) = window.iter().rposition(|c| c.is_whitespace())
            && space > size / 2
        {
            end = space;
        }

        let mut chunk: String = window
            .range(..end)
            .skip_while(|c| trim_space(**c, keep_tabs))
            .collect();
        chunk.truncate(chunk.trim_end_matches(|c| trim_space(c, keep_tabs)).len());
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        if last {
            break;
        }

        let start = end
            .checked_sub(overlap)
            .filter(|&pos| pos > 0)
            .and_then(|pos| {
                window
                    .range(pos..end)
                    .position(|c| c.is_whitespace())
                    .map(|i| pos + i)
            })
            .unwrap_or(end);
        window.drain(..start);
    }
    chunks
}
