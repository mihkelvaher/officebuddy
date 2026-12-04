use super::{CellChange, MAX_COLS, MAX_ROWS, Sheet, coordinates};
use crate::fs_ops::io::{FileRevision, read_text, save_file};
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

const SHEET: &str = "Sheet1";

fn delimiter(text: &str) -> u8 {
    let mut quoted = false;
    let mut counts = [0; 3];
    let candidates = [b',', b';', b'\t'];
    for byte in text.bytes() {
        if byte == b'"' {
            quoted = !quoted;
        }
        if quoted {
            continue;
        }
        if matches!(byte, b'\n' | b'\r') {
            break;
        }
        if let Some(pos) = candidates.iter().position(|b| *b == byte) {
            counts[pos] += 1;
        }
    }
    let mut best = 0;
    for i in 1..3 {
        if counts[i] > counts[best] {
            best = i;
        }
    }
    candidates[best]
}

struct Record<'a> {
    fields: Vec<&'a str>,
    ending: &'a str,
}

// Return borrowed fields (including their original quoting) and line ending.
// Quoted line breaks belong to a field; successive delimiters represent empty cells.
fn record<'a>(remaining: &mut &'a str, delim: u8, limit: usize) -> Result<Option<Record<'a>>> {
    if remaining.is_empty() {
        return Ok(None);
    }
    let input = *remaining;
    let bytes = input.as_bytes();
    let mut fields = Vec::new();
    let mut cursor = 0;
    loop {
        let start = cursor;
        if bytes.get(cursor) == Some(&b'"') {
            cursor += 1;
            loop {
                let Some(next) = input[cursor..].find('"') else {
                    bail!("A quoted cell in this CSV file has no closing quote.");
                };
                cursor += next + 1;
                if bytes.get(cursor) != Some(&b'"') {
                    break;
                }
                cursor += 1;
            }
        } else {
            while cursor < bytes.len()
                && !matches!(bytes[cursor], b'\r' | b'\n')
                && bytes[cursor] != delim
            {
                cursor += 1;
            }
        }
        if fields.len() < limit {
            fields.push(&input[start..cursor]);
        }
        if bytes.get(cursor) == Some(&delim) {
            cursor += 1;
            continue;
        }
        let end = cursor;
        match bytes.get(cursor) {
            Some(b'\r') => {
                cursor += 1;
                if bytes.get(cursor) == Some(&b'\n') {
                    cursor += 1;
                }
            }
            Some(b'\n') => cursor += 1,
            None => (),
            _ => bail!("A quoted cell in this CSV file has extra text after its closing quote."),
        }
        *remaining = &input[cursor..];
        return Ok(Some(Record {
            fields,
            ending: &input[end..cursor],
        }));
    }
}

fn value(raw: &str) -> Value {
    if raw.starts_with('"') {
        return raw[1..raw.len() - 1].replace("\"\"", "\"").into();
    }
    plain_value(raw)
}

fn plain_value(raw: &str) -> Value {
    if raw.is_empty() {
        return Value::Null;
    }
    if raw.eq_ignore_ascii_case("true") {
        return true.into();
    }
    if raw.eq_ignore_ascii_case("false") {
        return false.into();
    }
    // JSON's number syntax leaves identifiers with leading zeroes intact.
    if let Ok(n) = raw.parse::<serde_json::Number>() {
        return Value::Number(n);
    }
    raw.into()
}

pub(super) fn read(path: &Path) -> Result<Sheet> {
    let (text, _) = read_text(path)?;
    let delim = delimiter(&text);
    let mut remaining = text.as_str();
    let mut sheet = Sheet {
        name: SHEET.into(),
        ..Default::default()
    };
    for row in 0..MAX_ROWS {
        let Some(record) = record(&mut remaining, delim, MAX_COLS)? else {
            break;
        };
        for (col, raw) in record.fields.into_iter().enumerate() {
            let value = value(raw);
            if let Some(formula) = value.as_str().and_then(|s| s.strip_prefix('=')) {
                sheet.set_formula(row, col, formula.into());
            }
            *sheet.cell(row, col) = value;
        }
    }
    Ok(sheet)
}

fn encode(change: &CellChange, delim: u8) -> Result<String> {
    let (text, force_quotes) = if let Some(formula) = change.formula() {
        (format!("={formula}"), false)
    } else {
        match &change.value {
            Value::Null => return Ok(String::new()),
            Value::String(s) => (s.to_owned(), !matches!(plain_value(s), Value::String(_))),
            Value::Bool(_) | Value::Number(_) => (change.value.to_string(), false),
            _ => bail!("Please enter text, a number, or a true or false value."),
        }
    };
    Ok(
        if force_quotes
            || text
                .bytes()
                .any(|b| b == delim || matches!(b, b'"' | b'\r' | b'\n'))
        {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text
        },
    )
}

pub(super) fn save(
    path: &Path,
    changes: &[CellChange],
    revision: FileRevision,
    snapshot: impl FnOnce() -> Result<Option<std::path::PathBuf>>,
) -> Result<i64> {
    let (text, encoding) = read_text(path)?;
    let delim = delimiter(&text);
    let mut edits = BTreeMap::<usize, BTreeMap<usize, String>>::new();
    for change in changes {
        ensure!(
            change.sheet == SHEET,
            "Could not find that sheet in this CSV file."
        );
        let (row, col) = coordinates(&change.cell)?;
        edits
            .entry(row)
            .or_default()
            .insert(col, encode(change, delim)?);
    }
    let mut output = String::with_capacity(text.len());
    let mut remaining = text.as_str();
    let mut line_ending = "\n";
    let mut row = 0;
    while !edits.is_empty() {
        let before = remaining;
        let rec = record(&mut remaining, delim, usize::MAX)?;
        let (fields, ending) = rec.map(|r| (r.fields, r.ending)).unwrap_or_default();
        if !ending.is_empty() {
            line_ending = ending;
        }
        if let Some(row_edits) = edits.remove(&row) {
            let columns = fields.len().max(row_edits.last_key_value().unwrap().0 + 1);
            for col in 0..columns {
                if col > 0 {
                    output.push(delim as char);
                }
                output.push_str(
                    row_edits
                        .get(&col)
                        .map(String::as_str)
                        .or_else(|| fields.get(col).copied())
                        .unwrap_or(""),
                );
            }
            // A final empty cell in a new one-column row still needs a representation.
            if columns == 1
                && row_edits.get(&0).is_some_and(String::is_empty)
                && ending.is_empty()
                && edits.is_empty()
            {
                output.push_str(line_ending);
            }
            output.push_str(ending);
        } else {
            output.push_str(&before[..before.len() - remaining.len()]);
        }
        if ending.is_empty() && !edits.is_empty() {
            output.push_str(line_ending);
        }
        row += 1;
    }
    // Untouched rows, including everything outside the editor's visible range,
    // pass through byte-for-byte in the original encoding.
    output.push_str(remaining);
    revision.check(path)?;
    let backup = snapshot()?;
    save_file(path, backup.as_deref(), revision, |out| encoding.write(&output, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::{save_cells, workbook};
    #[test]
    fn write_cells_round_trip_preserves_quoted_fields_types_and_unseen_data() {
        let path = std::env::temp_dir().join(format!("{}.csv", uuid::Uuid::new_v4()));
        std::fs::write(
            &path,
            "Name;Amount;Code\r\n\"Before\r\nname\";3;00012\r\nunchanged;99;X\r\n",
        )
        .unwrap();
        let change = |cell: &str, value: Value| CellChange {
            sheet: SHEET.into(),
            cell: cell.into(),
            value,
            formula: None,
        };
        save_cells(
            &path,
            &[
                change("A2", "After; \"quoted\"\nname".into()),
                change("B2", 7.5.into()),
                change("D2", "42".into()),
                change("A5", true.into()),
            ],
            None,
            || Ok(None),
        )
        .unwrap();
        let sheet = workbook(&path).unwrap().sheets.remove(0);
        assert_eq!(
            sheet.rows[1],
            vec![
                Value::from("After; \"quoted\"\nname"),
                7.5.into(),
                "00012".into(),
                "42".into()
            ]
        );
        assert_eq!(sheet.rows[4], vec![Value::Bool(true)]);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\r\nunchanged;99;X\r\n")
        );
        std::fs::remove_file(path).unwrap();
    }
}
