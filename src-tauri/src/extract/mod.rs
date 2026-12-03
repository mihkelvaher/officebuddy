//! Text and document locations for the index and file previews.
mod markup;
mod office_xml;
mod pdf;
mod rtf;
mod sheets;
#[cfg(test)]
mod tests;
mod text;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::Path;

pub use text::{chunk_text, has_prose};
pub const SUPPORTED_EXTS: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "xml", "html", "htm", "rtf", "log", "ini", "yaml", "yml",
    "docx", "odt", "xlsx", "xlsm", "xls", "ods", "pptx", "odp", "pdf",
];
const MAX_SEGMENTS: usize = 5000;
const MIB: u64 = 1024 * 1024;

#[derive(Debug)]
pub struct Segment {
    pub text: String,
    pub locator: Option<Value>,
}

#[derive(Debug)]
pub struct Extracted {
    pub title: Option<String>,
    pub segments: Vec<Segment>,
}

pub fn supported(ext: &str) -> bool {
    SUPPORTED_EXTS.contains(&ext)
}

pub fn extract(path: &Path) -> Result<Extracted> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(supported(&ext), "This type of file isn’t supported yet.");
    let metadata = path.metadata().context("This file couldn’t be opened.")?;
    ensure!(metadata.is_file(), "Please choose a file.");
    let limit = if ext == "pdf" { 200 } else { 50 };
    ensure!(
        metadata.len() <= limit * MIB,
        "This file is too large to read. The limit is {limit} MB."
    );
    let mut title = None;
    let segments = match ext.as_str() {
        "docx" | "odt" | "pptx" | "odp" => {
            let doc = office_xml::extract(std::fs::File::open(path)?, &ext)
                .context("The document couldn’t be read.")?;
            title = doc.title;
            doc.segments
        }
        "xlsx" | "xlsm" | "xls" | "ods" => {
            sheets::extract(path).context("The spreadsheet couldn’t be read.")?
        }
        "pdf" => pdf::extract(path)?,
        _ => {
            let bytes = std::fs::read(path).context("The file couldn’t be read.")?;
            let plain = if ext == "rtf" {
                std::borrow::Cow::Owned(rtf::strip(&bytes))
            } else {
                text::decode(&bytes)
            };
            let plain = match ext.as_str() {
                "html" | "htm" | "xml" => markup::strip(&plain, ext != "xml")
                    .context("The file couldn’t be read.")?
                    .into(),
                _ => plain,
            };
            text::segments(&plain, false)
        }
    };
    Ok(Extracted {
        title: title.or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned())),
        segments,
    })
}
