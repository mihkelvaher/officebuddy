//! Rewrite individual units against one snapshot, then publish the whole proposal together.
use super::edit::{Replacement, apply_replacements};
use super::tools::{Planned, find_doc, not_editable_msg};
use super::types::{CellChange, OpenDoc};
use crate::llm::ChatRequest;
use crate::state::AppState;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::ops::Range;
use std::sync::LazyLock;
use tokio_util::sync::CancellationToken;

const MAX_UNITS: usize = 60;
const MAX_CHARS: usize = 20_000;
const SYSTEM: &str = "Rewrite the given text according to the instruction. Reply with only the rewritten text, nothing else.";

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Paragraph,
    Line,
    Column,
}

#[derive(Deserialize)]
struct Args {
    path: String,
    instruction: String,
    unit: Mode,
    column: Option<String>,
    sheet: Option<String>,
    max_units: Option<usize>,
}

#[derive(Debug)]
struct Unit {
    span: Range<usize>,
    cell: Option<String>,
}

fn text_units(text: &str, mode: Mode, complete: bool) -> impl Iterator<Item = Unit> + '_ {
    static PARAGRAPH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\r?\n(?:[^\S\r\n]*\r?\n)+").unwrap());
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n").unwrap());
    let separator = if mode == Mode::Paragraph {
        &PARAGRAPH
    } else {
        &LINE
    };
    let mut start = 0;
    separator
        .find_iter(text)
        .map(|m| m.range())
        .chain(complete.then_some(text.len()..text.len()))
        .filter_map(move |separator| {
            let block = &text[start..separator.start];
            let leading_breaks = block.len() - block.trim_start_matches(['\r', '\n']).len();
            let span = start + leading_breaks..start + block.trim_end_matches(['\r', '\n']).len();
            start = separator.end;
            if span.is_empty() {
                return None;
            }
            let unit = &text[span.clone()];
            // Keep short words and ordinary headings, skip empty lines and bare markup.
            (unit.chars().filter(|c| c.is_alphanumeric()).take(2).count() == 2)
                .then_some(Unit { span, cell: None })
        })
}

fn lines_with_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len();
        (start, line.trim_end_matches(['\r', '\n']))
    })
}

/// GridEditor exports a letter heading, then TSV rows with their actual worksheet row number.
fn column_units<'a>(
    text: &'a str,
    sheet: Option<&str>,
    column: Option<&str>,
) -> Result<(&'a str, impl Iterator<Item = Unit> + 'a), String> {
    let column = column
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphabetic()))
        .ok_or("Choose a column by letter, such as C.")?
        .to_ascii_uppercase();
    let mut sheets = lines_with_offsets(text)
        .filter_map(|(offset, line)| line.strip_prefix("## Sheet: ").map(|name| (offset, name)));
    let selected = match sheet {
        Some(name) => sheets
            .find(|(_, s)| s.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("Sheet “{name}” could not be found in the open file."))?,
        None => {
            let first = sheets
                .next()
                .ok_or("There are no sheets to read in the open file.")?;
            if sheets.next().is_some() {
                return Err("Choose a sheet by name.".into());
            }
            first
        }
    };
    let (offset, name) = selected;
    let mut rows = lines_with_offsets(&text[offset..]).skip(1);
    let (_, header) = rows.next().ok_or("The sheet has no columns to read.")?;
    let field = header
        .split('\t')
        .skip(1)
        .position(|label| label == column)
        .ok_or_else(|| format!("Column {column} could not be found on sheet “{name}”."))?;
    let units = rows
        .take_while(|(_, line)| !line.starts_with("## Sheet: "))
        .filter_map(move |(start, line)| {
            let (row, _) = line.split_once('\t')?;
            let row: u32 = row.parse().ok()?;
            if row <= 1 {
                return None;
            }
            let column_start = line.match_indices('\t').nth(field)?.0 + 1;
            let value = line[column_start..].split('\t').next()?;
            if value.trim().is_empty() {
                return None;
            }
            let start = offset + start + column_start;
            Some(Unit {
                span: start..start + value.len(),
                cell: Some(format!("{column}{row}")),
            })
        });
    Ok((name, units))
}

fn bounded(text: &str, candidates: impl Iterator<Item = Unit>, max: usize) -> (Vec<Unit>, bool) {
    let mut units = Vec::new();
    let mut chars_left = MAX_CHARS;
    for unit in candidates {
        let n = text[unit.span.clone()].chars().count();
        if units.len() >= max.min(MAX_UNITS) || n > chars_left {
            return (units, true);
        }
        chars_left -= n;
        units.push(unit);
    }
    (units, false)
}

fn clean_reply(reply: &str) -> &str {
    let mut s = reply.trim();
    if let Some(fenced) = s.strip_prefix("```").and_then(|s| s.strip_suffix("```")) {
        // A multiline fence may have a language label on the opening line.
        s = fenced
            .split_once('\n')
            .map_or(fenced, |(_, body)| body)
            .trim();
    }
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
            return inner.trim();
        }
    }
    s
}

async fn rewrite(
    state: &AppState,
    instruction: &str,
    old: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let request = ChatRequest {
        messages: vec![
            json!({"role":"system","content":SYSTEM}),
            json!({"role":"user","content":format!("Instruction: {instruction}\n\nText:\n{old}")}),
        ],
        temperature: Some(0.2),
        ..Default::default()
    };
    let reply = state
        .llm
        .chat(request, cancel.clone(), &mut |_| {})
        .await
        .map_err(|e| e.to_string())?;
    if cancel.is_cancelled() || reply.finish_reason == "cancelled" {
        return Err("Cancelled by the user.".into());
    }
    if reply.finish_reason != "stop"
        || !reply.tool_calls.is_empty()
        || reply.content.trim().is_empty()
    {
        return Err(
            "The assistant did not finish a rewrite. Try again with a shorter passage.".into(),
        );
    }
    let new = clean_reply(&reply.content);
    if new.is_empty() || reply.content.trim() == old.trim() || new == old.trim() {
        return Ok(None);
    }
    // Keep indentation and trailing spaces outside the rewritten content.
    Ok(Some(format!(
        "{}{}{}",
        &old[..old.len() - old.trim_start().len()],
        new,
        &old[old.trim_end().len()..]
    )))
}

pub(super) async fn run(
    state: &AppState,
    docs: &mut [OpenDoc],
    args: &Value,
    cancel: &CancellationToken,
) -> Result<(Option<Planned>, String), String> {
    let args: Args = serde_json::from_value(args.clone())
        .map_err(|_| "Provide a path, an instruction, and a unit (paragraph, line, or column).")?;
    let instruction = args.instruction.trim();
    if instruction.is_empty() {
        return Err("Provide an instruction for rewriting the text.".into());
    }
    let cells = args.unit == Mode::Column;
    let i = find_doc(docs, &args.path)
        .filter(|&i| {
            if cells {
                docs[i].cells_editable()
            } else {
                docs[i].text_editable()
            }
        })
        .ok_or_else(|| not_editable_msg(docs, &args.path, cells))?;
    let doc = &mut docs[i];
    let max = args.max_units.unwrap_or(MAX_UNITS);
    if max == 0 {
        return Err("Choose at least one item to rewrite.".into());
    }

    // The editor can clip a preview mid-unit. Never replace a partial paragraph, line, or cell.
    let prefix = doc.text.strip_suffix("\n[…truncated]");
    let text = prefix.unwrap_or(&doc.text);
    let (sheet, units, limited) = if cells {
        let complete_rows = if prefix.is_some() {
            text.rsplit_once('\n').map_or("", |(rows, _)| rows)
        } else {
            text
        };
        let (sheet, candidates) =
            column_units(complete_rows, args.sheet.as_deref(), args.column.as_deref())?;
        let (units, limited) = bounded(text, candidates, max);
        (Some(sheet), units, limited)
    } else {
        let candidates = text_units(text, args.unit, prefix.is_none());
        let (units, limited) = bounded(text, candidates, max);
        (None, units, limited)
    };
    let total = units.len();
    let mut hunks = Vec::new();
    let mut replacements = Vec::new();
    let mut repeated = 0;
    for unit in units {
        if cancel.is_cancelled() {
            return Err("Cancelled by the user.".into());
        }
        let old = &text[unit.span.clone()];
        let Some(new) = rewrite(state, instruction, old, cancel).await? else {
            continue;
        };
        let displayed = if let (Some(sheet), Some(cell)) = (sheet, unit.cell) {
            let displayed = new.replace(['\t', '\n'], " ");
            hunks.push((
                None,
                None,
                Some(CellChange {
                    sheet: sheet.into(),
                    cell,
                    value: new.into(),
                    formula: None,
                }),
            ));
            displayed
        } else {
            // The editor resolves each hunk by its exact old text.
            if doc.text.find(old) != Some(unit.span.start)
                || doc.text.rfind(old) != Some(unit.span.start)
            {
                repeated += 1;
                continue;
            }
            hunks.push((Some(old.into()), Some(new.clone()), None));
            new
        };
        replacements.push(Replacement {
            start: unit.span.start,
            end: unit.span.end,
            old: old.into(),
            new: displayed,
        });
    }
    if cancel.is_cancelled() {
        return Err("Cancelled by the user.".into());
    }
    let noun = match args.unit {
        Mode::Paragraph => "paragraph",
        Mode::Line => "line",
        Mode::Column => "cell",
    };
    let plural = if total == 1 { "" } else { "s" };
    let mut summary = format!("Rewrote {} of {total} {noun}{plural}.", hunks.len());
    if repeated > 0 {
        summary.push_str(&format!(
            " Skipped {repeated} because the same text appears elsewhere."
        ));
    }
    if limited {
        summary.push_str(" Stopped at the rewrite limit.");
    }
    if prefix.is_some() {
        summary.push_str(" Only the displayed part of the file was available.");
    }
    if hunks.is_empty() {
        return Ok((None, summary));
    }
    doc.text = apply_replacements(&doc.text, &replacements);
    let proposal = Planned {
        path: doc.path.clone(),
        kind: if cells { "cells" } else { "text" },
        summary: summary.clone(),
        hunks,
    };
    Ok((Some(proposal), summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str, mode: Mode) -> Vec<&str> {
        text_units(text, mode, true)
            .map(|u| &text[u.span])
            .collect()
    }

    #[test]
    fn markdown_lines_preserve_spaces_and_skip_bare_markup() {
        let md = "###\r\n# Notes\r\n\r\n  - First item  \r\n- Next item\r\n---";
        assert_eq!(
            units(md, Mode::Line),
            ["# Notes", "  - First item  ", "- Next item"]
        );
    }

    #[test]
    fn blank_lines_separate_paragraphs_and_keep_internal_breaks() {
        let docx = "\nFirst paragraph\r\nsoft break\r\n \t\r\n\r\n  Last paragraph.  \r\n";
        assert_eq!(
            units(docx, Mode::Paragraph),
            ["First paragraph\r\nsoft break", "  Last paragraph.  "]
        );
        assert!(units("\r\n\r\n", Mode::Paragraph).is_empty());
        let clipped = "Whole paragraph\n\nPartial paragraph\n";
        let complete: Vec<_> = text_units(clipped, Mode::Paragraph, false)
            .map(|u| &clipped[u.span])
            .collect();
        assert_eq!(complete, ["Whole paragraph"]);
    }

    #[test]
    fn column_uses_exported_coordinates_and_ignores_headers_and_omitted_rows() {
        let text = "## Sheet: One\n\tA\tB\n1\tName\tNote\n2\tX\tfirst\n\n## Sheet: Tähed\n\tA\tB\n1\tNimi\tMärkus\n2\tüks\t  õun \n4\tkaks\t\n9\tkolm\tx\n… (200 more rows not shown)\n\n## Sheet: Three\n\tA\tB\n2\tx\tlast";
        let (sheet, rows) = column_units(text, Some("Tähed"), Some("b")).unwrap();
        assert_eq!(sheet, "Tähed");
        let cells: Vec<_> = rows.map(|u| (u.cell.unwrap(), &text[u.span])).collect();
        assert_eq!(cells, [("B2".into(), "  õun "), ("B9".into(), "x")]);
        assert!(column_units(text, None, Some("A")).is_err());
        assert!(column_units(text, Some("Missing"), Some("A")).is_err());
        assert!(column_units(text, Some("One"), Some("C")).is_err());
        assert!(column_units(text, Some("One"), None).is_err());
    }

    #[test]
    fn limits_count_complete_units_and_unicode_characters() {
        let text = "ab\n".repeat(61);
        for (limit, expected) in [(1, 1), (100, 60)] {
            let (selected, limited) = bounded(&text, text_units(&text, Mode::Line, true), limit);
            assert_eq!(selected.len(), expected);
            assert!(limited);
        }
        let text = format!("{}\nextra", "õ".repeat(MAX_CHARS));
        let (selected, limited) = bounded(&text, text_units(&text, Mode::Line, true), MAX_UNITS);
        assert!(limited);
        assert_eq!(selected.len(), 1);
        assert_eq!(text[selected[0].span.clone()].chars().count(), MAX_CHARS);
    }

    #[test]
    fn clean_wrapped_replies() {
        assert_eq!(clean_reply(" ```markdown\n“Hello”\n``` "), "Hello");
        assert_eq!(clean_reply("```Hello```"), "Hello");
        assert_eq!(clean_reply(" 'Hello' "), "Hello");
        assert_eq!(clean_reply("Hello “world”"), "Hello “world”");
    }
}
