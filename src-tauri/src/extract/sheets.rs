use super::{MAX_SEGMENTS, Segment};
use anyhow::{Result, ensure};
use calamine::{Data, DataRef, Reader, SheetType, Sheets};
use serde_json::json;
use std::{
    io::{Read, Seek},
    path::Path,
};

pub(super) fn extract(path: &Path) -> Result<Vec<Segment>> {
    workbook(calamine::open_workbook_auto(path)?)
}

pub(super) fn workbook<R: Read + Seek>(mut book: Sheets<R>) -> Result<Vec<Segment>> {
    let names: Vec<_> = book
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet)
        .map(|s| s.name.clone())
        .collect();
    let mut segments = Vec::new();
    for name in names {
        if segments.len() == MAX_SEGMENTS {
            break;
        }
        let mut batch = SheetRows {
            sheet: &name,
            segments: &mut segments,
            header: None,
            count: 0,
        };
        if let Sheets::Xlsx(xlsx) = &mut book {
            // A few populated cells far apart must not allocate a dense Excel-sized grid.
            let mut reader = match xlsx.worksheet_cells_reader(&name) {
                Ok(reader) => reader,
                Err(calamine::XlsxError::NotAWorksheet(_)) => continue,
                Err(e) => return Err(e.into()),
            };
            let mut row_number = None;
            let mut row = String::new();
            let mut last_col = 0;
            while let Some(cell) = reader.next_cell()? {
                if matches!(cell.get_value(), DataRef::Empty) {
                    continue;
                }
                let (r, c) = cell.get_position();
                ensure!(
                    r < 1_048_576 && c < 16_384,
                    "A cell is outside the spreadsheet."
                );
                if row_number != Some(r) {
                    if let Some(previous) = row_number.take() {
                        batch.push(previous, &row);
                        if batch.full() {
                            break;
                        }
                    }
                    row_number = Some(r);
                    row.clear();
                    last_col = 0;
                }
                row.extend(std::iter::repeat_n(
                    '\t',
                    c.saturating_sub(last_col) as usize,
                ));
                last_col = c;
                match cell.get_value() {
                    DataRef::String(s) => append_value(&mut row, s),
                    DataRef::SharedString(s) => append_value(&mut row, s),
                    value => append_value(&mut row, &Data::from(value.clone()).to_string()),
                }
            }
            if let Some(r) = row_number {
                batch.push(r, &row);
            }
        } else {
            let range = book.worksheet_range(&name)?;
            let Some((start_row, start_col)) = range.start() else {
                continue;
            };
            for (i, cells) in range.rows().enumerate() {
                let Some(last) = cells.iter().rposition(|v| !matches!(v, Data::Empty)) else {
                    continue;
                };
                let mut row = "\t".repeat(start_col as usize);
                for (col, value) in cells[..=last].iter().enumerate() {
                    if col > 0 {
                        row.push('\t');
                    }
                    append_value(&mut row, &value.to_string());
                }
                batch.push(start_row + i as u32, &row);
                if batch.full() {
                    break;
                }
            }
        }
    }
    Ok(segments)
}

fn append_value(row: &mut String, value: &str) {
    row.extend(value.chars().map(|c| {
        if matches!(c, '\t' | '\r' | '\n') {
            ' '
        } else {
            c
        }
    }));
}

struct SheetRows<'a> {
    sheet: &'a str,
    segments: &'a mut Vec<Segment>,
    header: Option<String>,
    count: usize,
}

impl SheetRows<'_> {
    fn full(&self) -> bool {
        self.count == 40 && self.segments.len() == MAX_SEGMENTS
    }

    fn push(&mut self, row: u32, text: &str) {
        if self.count == 0 || self.count == 40 {
            let mut body = String::new();
            if let Some(header) = &self.header {
                body.push_str(header);
                body.push('\n');
            } else {
                self.header = Some(text.to_owned());
            }
            body.push_str(text);
            self.segments.push(Segment {
                text: body,
                locator: Some(json!({"sheet": self.sheet, "row": row + 1})),
            });
            self.count = 1;
        } else {
            let body = &mut self.segments.last_mut().unwrap().text;
            body.push('\n');
            body.push_str(text);
            self.count += 1;
        }
    }
}
