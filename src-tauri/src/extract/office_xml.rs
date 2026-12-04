use super::{Extracted, MAX_SEGMENTS, Segment, markup, text};
use anyhow::{Result, ensure};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde_json::json;
use std::cell::Cell;
use std::io::{BufRead, BufReader, Read, Seek};
use std::rc::Rc;
use zip::ZipArchive;

/// Caps for one document, against zip bombs: a crafted file under the 50 MB size limit can
/// inflate to many GB. Past either cap, reading stops and the text found so far is kept.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    /// Decompressed bytes read across all parts.
    pub bytes: u64,
    /// Extracted text (bytes of UTF-8) across all parts.
    pub text: usize,
}

impl Limits {
    pub const DEFAULT: Limits = Limits { bytes: 200 * super::MIB, text: 20 * super::MIB as usize };
}

/// Shared state of the caps while one document is read.
struct Budget {
    limits: Limits,
    read: Rc<Cell<u64>>,
    text: usize,
    truncated: bool,
}

impl Budget {
    fn new(limits: Limits) -> Self {
        Self { limits, read: Rc::new(Cell::new(0)), text: 0, truncated: false }
    }
    fn bytes_exhausted(&self) -> bool {
        self.read.get() >= self.limits.bytes
    }
    /// A part, reading at most the remaining decompressed bytes (then it looks like EOF).
    fn open<'a, R: Read + Seek>(&self, zip: &'a mut ZipArchive<R>, name: &str) -> Result<BufReader<Capped<zip::read::ZipFile<'a, R>>>> {
        Ok(BufReader::new(Capped { inner: zip.by_name(name)?, read: self.read.clone(), limit: self.limits.bytes }))
    }
}

struct Capped<R> {
    inner: R,
    read: Rc<Cell<u64>>,
    limit: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.limit.saturating_sub(self.read.get());
        if left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let max = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..max])?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}

pub(super) fn extract<R: Read + Seek>(source: R, ext: &str) -> Result<Extracted> {
    extract_with(source, ext, Limits::DEFAULT)
}

pub(super) fn extract_with<R: Read + Seek>(source: R, ext: &str, limits: Limits) -> Result<Extracted> {
    let mut zip = ZipArchive::new(source)?;
    let budget = &mut Budget::new(limits);
    let doc = extract_parts(&mut zip, ext, budget)?;
    if budget.truncated {
        log::warn!(
            "extract: {ext} document stopped early (read {} bytes, {} bytes of text); keeping what was read",
            budget.read.get(),
            budget.text
        );
    }
    Ok(doc)
}

fn extract_parts<R: Read + Seek>(zip: &mut ZipArchive<R>, ext: &str, budget: &mut Budget) -> Result<Extracted> {
    let mut title = None;
    let segments = match ext {
        "docx" => {
            if zip.index_for_name("docProps/core.xml").is_some() {
                let mut value = String::new();
                read_part(zip, "docProps/core.xml", Format::Title, &mut value, budget)?;
                if !value.trim().is_empty() {
                    title = Some(value.trim().to_owned());
                }
            }
            let mut body = String::new();
            for (_, part) in numbered_parts(zip, "word/header") {
                read_part(zip, &part, Format::Word, &mut body, budget)?;
                body.push('\n');
            }
            read_part(zip, "word/document.xml", Format::Word, &mut body, budget)?;
            for (_, part) in numbered_parts(zip, "word/footer") {
                body.push('\n');
                read_part(zip, &part, Format::Word, &mut body, budget)?;
            }
            text::segments(&body, true)
        }
        "pptx" => {
            let deck = "ppt/presentation.xml";
            let slides = if zip.index_for_name(deck).is_some() {
                let ordered = (|| {
                    let rels = crate::office::parse_relationships(deck, budget.open(zip, "ppt/_rels/presentation.xml.rels")?)?;
                    crate::office::parse_slide_order(budget.open(zip, deck)?, &rels, MAX_SEGMENTS)
                })();
                if budget.bytes_exhausted() {
                    budget.truncated = true;
                    Vec::new()
                } else {
                    ordered?
                }
            } else {
                numbered_parts(zip, "ppt/slides/slide").into_iter().map(|(_, p)| p.into()).collect()
            };
            let has_rels = zip
                .file_names()
                .any(|name| name.starts_with("ppt/slides/_rels/slide"));
            let mut segments = Vec::new();
            for (i, part) in slides.into_iter().take(MAX_SEGMENTS).enumerate() {
                if budget.truncated {
                    break;
                }
                let mut text = String::new();
                read_part(zip, &part, Format::Slide, &mut text, budget)?;
                let (dir, name) = part.rsplit_once('/').unwrap_or(("", &part));
                let rel = format!("{dir}/_rels/{name}.rels");
                let notes = if zip.index_for_name(&rel).is_some() {
                    match notes_part(budget.open(zip, &rel)?, &part) {
                        Ok(notes) => notes,
                        Err(_) if budget.bytes_exhausted() => {
                            budget.truncated = true;
                            None
                        }
                        Err(e) => return Err(e),
                    }
                } else if !has_rels && let Some(n) = name.strip_prefix("slide").and_then(|s| s.strip_suffix(".xml")) {
                    let conventional = format!("ppt/notesSlides/notesSlide{n}.xml");
                    zip.index_for_name(&conventional).map(|_| conventional)
                } else {
                    None
                };
                if let Some(notes) = notes {
                    text.push('\n');
                    read_part(zip, &notes, Format::Slide, &mut text, budget)?;
                }
                segments.push(Segment {
                    text: text.trim().to_owned(),
                    locator: Some(json!({"slide": i + 1})),
                });
            }
            segments
        }
        "odt" => {
            let mut body = String::new();
            read_part(zip, "content.xml", Format::Odt, &mut body, budget)?;
            text::segments(&body, true)
        }
        "odp" => read_part(zip, "content.xml", Format::Odp, &mut String::new(), budget)?,
        _ => unreachable!(),
    };
    Ok(Extracted { title, segments })
}

fn numbered_parts<R: Read + Seek>(zip: &ZipArchive<R>, prefix: &str) -> Vec<(u32, String)> {
    let mut parts: Vec<_> = zip
        .file_names()
        .filter_map(|s| {
            let n = s.strip_prefix(prefix)?.strip_suffix(".xml")?.parse().ok()?;
            Some((n, s.to_owned()))
        })
        .collect();
    parts.sort_unstable_by_key(|(n, _)| *n);
    parts
}

fn attr(element: &BytesStart<'_>, name: &[u8]) -> Result<Option<String>> {
    for a in element.attributes() {
        let a = a?;
        if a.key.local_name().as_ref() == name {
            return Ok(Some(
                quick_xml::escape::unescape(std::str::from_utf8(&a.value)?)?.into_owned(),
            ));
        }
    }
    Ok(None)
}

fn notes_part(source: impl BufRead, part: &str) -> Result<Option<String>> {
    let mut reader = Reader::from_reader(source);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf)? {
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == b"Relationship" => {
                if attr(&e, b"Type")?.is_some_and(|s| s.ends_with("/notesSlide"))
                    && attr(&e, b"TargetMode")?.as_deref() != Some("External")
                    && let Some(target) = attr(&e, b"Target")?
                {
                    return Ok(crate::office::resolve_slide_target(part, &target));
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
        buf.clear();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Word,
    Slide,
    Odt,
    Odp,
    Title,
}

/// Text of one part, appended to `out` (Odp: one segment per page). Stops quietly, keeping the
/// text so far, once the document's byte or text budget is used up; later parts are skipped.
fn read_part<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    format: Format,
    out: &mut String,
    budget: &mut Budget,
) -> Result<Vec<Segment>> {
    if budget.truncated {
        return Ok(Vec::new());
    }
    let start_len = out.len();
    let mut slides_text = 0usize;
    let mut reader = Reader::from_reader(budget.open(zip, name)?);
    reader.config_mut().expand_empty_elements = true;
    let odf = matches!(format, Format::Odt | Format::Odp);
    let mut buffer = Vec::new();
    let mut slides = Vec::new();
    let mut in_page = false;
    let mut text_depth = 0usize;
    let mut run_depth = 0usize;
    // Each (possibly nested) table row tracks whether it has seen a cell.
    let mut rows = Vec::new();
    loop {
        let event = match reader.read_event_into(&mut buffer) {
            Ok(e) => e,
            // the byte budget cut the part off in the middle of a tag
            Err(_) if budget.bytes_exhausted() => {
                budget.truncated = true;
                break;
            }
            Err(e) => return Err(e.into()),
        };
        if matches!(event, Event::Eof) && budget.bytes_exhausted() {
            budget.truncated = true;
            break;
        }
        match &event {
            Event::Start(e) => match e.local_name().as_ref() {
                b"page" if format == Format::Odp => {
                    in_page = true;
                    out.clear();
                }
                b"title" if format == Format::Title => text_depth += 1,
                b"t" if matches!(format, Format::Word | Format::Slide) => text_depth += 1,
                b"p" | b"h" if odf => text_depth += 1,
                // A tab in Word paragraph properties defines a tab stop. A tab
                // inside a run represents an actual tab in the text.
                b"r" if format == Format::Word => run_depth += 1,
                b"tab" if (format == Format::Word && run_depth > 0) || (odf && text_depth > 0) => {
                    out.push('\t')
                }
                b"br" | b"cr" if matches!(format, Format::Word | Format::Slide) => out.push('\n'),
                b"line-break" if odf && text_depth > 0 => out.push('\n'),
                b"s" if odf && text_depth > 0 => {
                    let count = attr(e, b"c")?
                        .map(|s| s.parse::<usize>())
                        .transpose()?
                        .unwrap_or(1);
                    // Repeated horizontal spaces normalize to a single space.
                    if count > 0 {
                        out.push(' ');
                    }
                }
                b"tr" | b"table-row" => rows.push(false),
                b"tc" | b"table-cell" | b"covered-table-cell" => {
                    if let Some(seen) = rows.last_mut() {
                        if *seen {
                            out.push('\t');
                        }
                        *seen = true;
                    }
                }
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                b"r" if format == Format::Word => run_depth -= 1,
                b"title" if format == Format::Title => text_depth -= 1,
                b"t" if matches!(format, Format::Word | Format::Slide) => text_depth -= 1,
                b"p" | b"h" if format != Format::Title => {
                    if odf {
                        text_depth -= 1;
                    }
                    out.push('\n');
                }
                b"tc" | b"table-cell" => {
                    if out.ends_with('\n') {
                        out.pop();
                    }
                }
                b"tr" | b"table-row" => {
                    rows.pop();
                    out.push('\n');
                }
                b"page" if format == Format::Odp => {
                    slides_text += out.len();
                    slides.push(Segment {
                        text: out.trim().to_owned(),
                        locator: Some(json!({"slide": slides.len() + 1})),
                    });
                    in_page = false;
                    out.clear();
                    if slides.len() == MAX_SEGMENTS {
                        break;
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ if text_depth > 0 && (format != Format::Odp || in_page) => {
                if let Some(t) = markup::content(&event)? {
                    out.push_str(&t);
                }
            }
            _ => {}
        }
        buffer.clear();
        let produced = slides_text + out.len().saturating_sub(start_len);
        if budget.text + produced > budget.limits.text {
            let keep = start_len + budget.limits.text.saturating_sub(budget.text + slides_text);
            let mut cut = keep.min(out.len());
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut.max(start_len.min(out.len())));
            budget.truncated = true;
            break;
        }
    }
    budget.text += slides_text + out.len().saturating_sub(start_len);
    if budget.truncated {
        // the rest of the part was not read: keep the open page's text
        if format == Format::Odp && in_page && !out.trim().is_empty() {
            slides.push(Segment { text: out.trim().to_owned(), locator: Some(json!({"slide": slides.len() + 1})) });
        }
        return Ok(slides);
    }
    ensure!(
        text_depth == 0 && !in_page,
        "The document ends unexpectedly."
    );
    Ok(slides)
}
