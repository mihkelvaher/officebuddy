//! Spreadsheet editing and presentation previews.
mod csv;
pub mod docx;
mod slides {
    include!("slides.rs");
    pub mod pptx {
        include!("pptx.rs");
    }
}
pub use slides::*;
pub use pptx::*;

use crate::{
    error::CmdResult,
    fs_ops::{
        FILE_CHANGES, before_save, extension,
        io::{check_expected_mtime, mtime, save_file},
    },
    state::AppState,
};
use anyhow::{Context, Result, bail, ensure};
use calamine::{Data, ExcelDateTime, ExcelDateTimeType, Reader, SheetType, Sheets};
use chrono::{NaiveDate, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tauri::State;

const MAX_ROWS: usize = 20_000;
const MAX_COLS: usize = 200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Workbook {
    sheets: Vec<Sheet>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sheet {
    name: String,
    rows: Vec<Vec<Value>>,
    formulas: BTreeMap<String, String>,
}

impl Sheet {
    fn cell(&mut self, row: usize, col: usize) -> &mut Value {
        if row >= self.rows.len() {
            self.rows.resize_with(row + 1, Vec::new);
        }
        if col >= self.rows[row].len() {
            self.rows[row].resize(col + 1, Value::Null);
        }
        &mut self.rows[row][col]
    }

    fn set_formula(&mut self, row: usize, col: usize, formula: String) {
        if !formula.is_empty() {
            self.cell(row, col); // include formula cells even before Excel calculates a value
            self.formulas.insert(cell_name(row, col), formula);
        }
    }
}

fn cell_name(row: usize, col: usize) -> String {
    let mut col = col + 1;
    let mut letters = Vec::new();
    while col > 0 {
        col -= 1;
        letters.push((b'A' + (col % 26) as u8) as char);
        col /= 26;
    }
    let mut name: String = letters.into_iter().rev().collect();
    name.push_str(&(row + 1).to_string());
    name
}

fn coordinates(name: &str) -> Result<(usize, usize)> {
    let end = name.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (letters, digits) = name.split_at(end);
    ensure!(
        !letters.is_empty()
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !digits.starts_with('0'),
        "Please use a cell address such as B3."
    );
    let mut col = 0;
    for b in letters.bytes() {
        col = col * 26 + usize::from(b.to_ascii_uppercase() - b'A' + 1);
        ensure!(
            col <= MAX_COLS,
            "This cell is beyond the first 200 columns."
        );
    }
    let row: usize = digits.parse().unwrap_or(usize::MAX);
    ensure!(
        row <= MAX_ROWS,
        "This cell is beyond the first 20,000 rows."
    );
    Ok((row - 1, col - 1))
}

fn iso_date(date: ExcelDateTime) -> Result<String> {
    use ExcelDateTimeType::{DateTime, TimeDelta as Duration};
    // Calamine 0.30 exposes the calendar and duration flag only with its optional
    // dates feature. Its public constructor and equality include both fields.
    let serial = date.as_f64();
    ensure!(
        serial.is_finite(),
        "A date in this spreadsheet could not be read."
    );
    if [false, true]
        .into_iter()
        .any(|epoch| date == ExcelDateTime::new(serial, Duration, epoch))
    {
        return Ok(format!(
            "{}PT{}S",
            if serial < 0. { "-" } else { "" },
            (serial.abs() * 86_400_000.).round() / 1000.
        ));
    }
    let days = if date == ExcelDateTime::new(serial, DateTime, true) {
        serial + 1462.
    } else if serial < 60. {
        serial + 1.
    } else {
        serial
    };
    let epoch = NaiveDate::from_ymd_opt(1899, 12, 30)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    let instant = TimeDelta::try_milliseconds((days * 86_400_000.).round() as i64)
        .and_then(|duration| epoch.checked_add_signed(duration))
        .context("A date in this spreadsheet is out of range.")?;
    Ok(if instant.time() == chrono::NaiveTime::MIN {
        instant.date().to_string()
    } else {
        instant.format("%Y-%m-%dT%H:%M:%S%.f").to_string()
    })
}

fn cell_value(data: Data) -> Result<Value> {
    Ok(match data {
        Data::Int(n) => n.into(),
        Data::Float(n) => n.into(),
        Data::Bool(b) => b.into(),
        Data::Empty => Value::Null,
        Data::DateTime(date) => iso_date(date)?.into(),
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => s.into(),
        Data::Error(error) => error.to_string().into(),
    })
}

fn workbook(path: &Path) -> Result<Workbook> {
    if extension(path) == "csv" {
        return Ok(Workbook {
            sheets: vec![csv::read(path)?],
        });
    }
    let mut book =
        calamine::open_workbook_auto(path).context("Could not open this spreadsheet.")?;
    let names: Vec<_> = book
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet)
        .map(|s| s.name.clone())
        .collect();
    let mut sheets = Vec::new();
    for name in names {
        let mut sheet = Sheet {
            name: name.clone(),
            ..Default::default()
        };
        if let Sheets::Xlsx(xlsx) = &mut book {
            // A distant formatted cell can make worksheet_range allocate millions of blank cells.
            let mut reader = xlsx.worksheet_cells_reader(&name)?;
            while let Some(cell) = reader.next_cell()? {
                let (r, c) = cell.get_position();
                if r as usize >= MAX_ROWS {
                    break;
                }
                if (c as usize) < MAX_COLS && !matches!(cell.get_value(), calamine::DataRef::Empty)
                {
                    *sheet.cell(r as usize, c as usize) =
                        cell_value(cell.get_value().clone().into())?;
                }
            }
            drop(reader);
            let mut reader = xlsx.worksheet_cells_reader(&name)?;
            while let Some(cell) = reader.next_formula()? {
                let (r, c) = cell.get_position();
                if r as usize >= MAX_ROWS {
                    break;
                }
                if (c as usize) < MAX_COLS {
                    sheet.set_formula(r as usize, c as usize, cell.get_value().clone());
                }
            }
        } else {
            let values = book.worksheet_range(&name)?;
            let (top, left) = values.start().unwrap_or_default();
            for (r, row) in values
                .rows()
                .take(MAX_ROWS.saturating_sub(top as usize))
                .enumerate()
            {
                for (c, data) in row
                    .iter()
                    .take(MAX_COLS.saturating_sub(left as usize))
                    .enumerate()
                {
                    if !matches!(data, Data::Empty) {
                        *sheet.cell(top as usize + r, left as usize + c) =
                            cell_value(data.clone())?;
                    }
                }
            }
            drop(values);
            if let Ok(formulas) = book.worksheet_formula(&name) {
                let (top, left) = formulas.start().unwrap_or_default();
                for (r, row) in formulas
                    .rows()
                    .take(MAX_ROWS.saturating_sub(top as usize))
                    .enumerate()
                {
                    for (c, formula) in row
                        .iter()
                        .take(MAX_COLS.saturating_sub(left as usize))
                        .enumerate()
                    {
                        if !formula.is_empty() {
                            sheet.set_formula(top as usize + r, left as usize + c, formula.clone());
                        }
                    }
                }
            }
        }
        sheets.push(sheet);
    }
    Ok(Workbook { sheets })
}

#[tauri::command(async)]
pub fn read_workbook(path: String) -> CmdResult<Workbook> {
    Ok(workbook(Path::new(&path))?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CellChange {
    sheet: String,
    cell: String,
    value: Value,
    formula: Option<String>,
}

impl CellChange {
    fn formula(&self) -> Option<&str> {
        self.formula
            .as_deref()
            .map(|s| s.strip_prefix('=').unwrap_or(s))
            .filter(|s| !s.is_empty())
    }
}

fn save_cells(
    path: &Path,
    changes: &[CellChange],
    snapshot: impl FnOnce() -> Result<Option<std::path::PathBuf>>,
) -> Result<i64> {
    if changes.is_empty() {
        return Ok(mtime(&path.metadata()?));
    }
    if extension(path) == "csv" {
        return csv::save(path, changes, snapshot);
    }
    ensure!(
        matches!(extension(path).as_str(), "xlsx" | "xlsm"),
        "To edit this spreadsheet, save a copy as an Excel workbook or CSV file."
    );
    let mut book = umya_spreadsheet::reader::xlsx::lazy_read(path)
        .context("Could not open this spreadsheet for editing.")?;
    for change in changes {
        let (row, col) = coordinates(&change.cell)?;
        let sheet = book
            .get_sheet_by_name_mut(&change.sheet)
            .with_context(|| format!("Could not find the sheet named {}.", change.sheet))?;
        let cell = sheet.get_cell_mut((col as u32 + 1, row as u32 + 1));
        match &change.value {
            Value::Null => cell.set_blank(),
            Value::String(s) => cell.set_value_string(s),
            Value::Number(n) => {
                cell.set_value_number(n.as_f64().context("This number is out of range.")?)
            }
            Value::Bool(b) => cell.set_value_bool(*b),
            _ => bail!("Please enter text, a number, or a true or false value."),
        };
        if let Some(formula) = change.formula() {
            cell.set_formula(formula);
        }
    }
    // umya 2.x cannot set fullCalcOnLoad. An edit can invalidate a formula
    // on any sheet, including formulas that depend on other formulas.
    for sheet in book.get_sheet_collection_mut() {
        for cell in sheet.get_collection_to_hashmap_mut().values_mut() {
            if cell.is_formula() {
                cell.set_formula_result_default("");
            }
        }
    }
    let backup = snapshot()?;
    save_file(path, backup.as_deref(), |out| {
        umya_spreadsheet::writer::xlsx::write_writer(&book, out)
            .context("Could not save this spreadsheet.")
    })
}

/// Write cell changes (a version snapshot is taken first when versioning is on). Returns the new mtime.
pub fn write_cells_at(state: &AppState, path: &Path, changes: &[CellChange]) -> Result<i64> {
    write_cells_checked(state, path, changes, None)
}

/// [`write_cells_at`] that refuses with an error starting "CONFLICT:" when the file's mtime is
/// no longer `expected_mtime` (±1 s), i.e. another program changed it after it was opened.
pub fn write_cells_checked(
    state: &AppState,
    path: &Path,
    changes: &[CellChange],
    expected_mtime: Option<i64>,
) -> Result<i64> {
    let _guard = FILE_CHANGES.lock();
    check_expected_mtime(path, expected_mtime)?;
    save_cells(path, changes, || before_save(state, path))
}

#[tauri::command(async)]
pub fn write_cells(
    state: State<'_, Arc<AppState>>,
    path: String,
    changes: Vec<CellChange>,
    expected_mtime: Option<i64>,
) -> CmdResult<i64> {
    Ok(write_cells_checked(&state, Path::new(&path), &changes, expected_mtime)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbook_edits_keep_styles_types_formulas_and_sparse_addresses() {
        let path = std::env::temp_dir().join(format!("{}.xlsx", uuid::Uuid::new_v4()));
        let mut book = umya_spreadsheet::new_file();
        let sheet = book.get_sheet_mut(&0).unwrap();
        let name = sheet.get_name().to_owned();
        let amount = sheet.get_cell_mut("C4");
        amount.set_value_number(2);
        amount
            .get_style_mut()
            .get_number_format_mut()
            .set_format_code("#,##0.000");
        let other_sheet = book.new_sheet("Untouched").unwrap();
        other_sheet.get_cell_mut("G12").set_value_string("keep");
        other_sheet
            .get_cell_mut("B2")
            .set_formula("Sheet1!C4*2")
            .set_formula_result_default("4");
        umya_spreadsheet::writer::xlsx::write(&book, &path).unwrap();
        let change = |cell: &str, value: Value, formula: Option<&str>| CellChange {
            sheet: name.clone(),
            cell: cell.into(),
            value,
            formula: formula.map(str::to_owned),
        };
        save_cells(
            &path,
            &[
                change("C4", 3.into(), None),
                change("D4", "0004".into(), None),
                change("E4", 99.into(), Some("=C4*2")),
            ],
            || Ok(None),
        )
        .unwrap();
        let book = workbook(&path).unwrap();
        assert_eq!(book.sheets[0].rows[3][2].as_f64(), Some(3.0));
        assert_eq!(book.sheets[0].rows[3][3], Value::from("0004"));
        assert_eq!(book.sheets[0].formulas["E4"], "C4*2");
        assert_eq!(book.sheets[1].formulas["B2"], "Sheet1!C4*2");
        assert_eq!(book.sheets[1].rows[11][6], Value::from("keep"));
        let saved = umya_spreadsheet::reader::xlsx::read(&path).unwrap();
        for (sheet, cell) in [(0, "E4"), (1, "B2")] {
            assert_eq!(
                saved
                    .get_sheet(&sheet)
                    .unwrap()
                    .get_cell(cell)
                    .unwrap()
                    .get_value(),
                ""
            );
        }
        assert_eq!(
            saved
                .get_sheet(&0)
                .unwrap()
                .get_cell("C4")
                .unwrap()
                .get_style()
                .get_number_format()
                .unwrap()
                .get_format_code(),
            "#,##0.000"
        );
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn both_excel_calendars_and_duration() {
        for (n, epoch, expected) in [
            (1., false, "1900-01-01"),
            (0., true, "1904-01-01"),
            (61.5, false, "1900-03-01T12:00:00"),
        ] {
            assert_eq!(
                iso_date(ExcelDateTime::new(n, ExcelDateTimeType::DateTime, epoch)).unwrap(),
                expected
            );
        }
        assert_eq!(
            iso_date(ExcelDateTime::new(1.5, ExcelDateTimeType::TimeDelta, false)).unwrap(),
            "PT129600S"
        );
    }
}
