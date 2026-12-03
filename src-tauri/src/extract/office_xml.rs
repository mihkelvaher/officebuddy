use super::{Extracted, MAX_SEGMENTS, Segment, markup, text};
use anyhow::{Result, ensure};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Seek};
use zip::ZipArchive;

pub(super) fn extract<R: Read + Seek>(source: R, ext: &str) -> Result<Extracted> {
    let mut zip = ZipArchive::new(source)?;
    let mut title = None;
    let segments = match ext {
        "docx" => {
            if zip.index_for_name("docProps/core.xml").is_some() {
                let mut value = String::new();
                read_part(&mut zip, "docProps/core.xml", Format::Title, &mut value)?;
                if !value.trim().is_empty() {
                    title = Some(value.trim().to_owned());
                }
            }
            let mut body = String::new();
            for (_, part) in numbered_parts(&zip, "word/header") {
                read_part(&mut zip, &part, Format::Word, &mut body)?;
                body.push('\n');
            }
            read_part(&mut zip, "word/document.xml", Format::Word, &mut body)?;
            for (_, part) in numbered_parts(&zip, "word/footer") {
                body.push('\n');
                read_part(&mut zip, &part, Format::Word, &mut body)?;
            }
            text::segments(&body, true)
        }
        "pptx" => {
            let slides = numbered_parts(&zip, "ppt/slides/slide");
            let has_rels = zip
                .file_names()
                .any(|name| name.starts_with("ppt/slides/_rels/slide"));
            let mut segments = Vec::new();
            for (n, part) in slides.into_iter().take(MAX_SEGMENTS) {
                let mut text = String::new();
                read_part(&mut zip, &part, Format::Slide, &mut text)?;
                let rel = format!("ppt/slides/_rels/slide{n}.xml.rels");
                let notes = if zip.index_for_name(&rel).is_some() {
                    notes_part(BufReader::new(zip.by_name(&rel)?))?
                } else if !has_rels {
                    let conventional = format!("ppt/notesSlides/notesSlide{n}.xml");
                    zip.index_for_name(&conventional).map(|_| conventional)
                } else {
                    None
                };
                if let Some(notes) = notes {
                    text.push('\n');
                    read_part(&mut zip, &notes, Format::Slide, &mut text)?;
                }
                segments.push(Segment {
                    text: text.trim().to_owned(),
                    locator: Some(json!({"slide": n})),
                });
            }
            segments
        }
        "odt" => {
            let mut body = String::new();
            read_part(&mut zip, "content.xml", Format::Odt, &mut body)?;
            text::segments(&body, true)
        }
        "odp" => read_part(&mut zip, "content.xml", Format::Odp, &mut String::new())?,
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

fn notes_part(source: impl BufRead) -> Result<Option<String>> {
    let mut reader = Reader::from_reader(source);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf)? {
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == b"Relationship" => {
                if attr(&e, b"Type")?.is_some_and(|s| s.ends_with("/notesSlide"))
                    && attr(&e, b"TargetMode")?.as_deref() != Some("External")
                    && let Some(target) = attr(&e, b"Target")?
                {
                    if let Some(path) = target.strip_prefix('/') {
                        return Ok(Some(path.to_owned()));
                    }
                    if let Some(path) = target.strip_prefix("../") {
                        return Ok(Some(format!("ppt/{path}")));
                    }
                    return Ok(Some(format!("ppt/slides/{target}")));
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

fn read_part<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    format: Format,
    out: &mut String,
) -> Result<Vec<Segment>> {
    let mut reader = Reader::from_reader(BufReader::new(zip.by_name(name)?));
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
        let event = reader.read_event_into(&mut buffer)?;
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
    }
    ensure!(
        text_depth == 0 && !in_page,
        "The document ends unexpectedly."
    );
    Ok(slides)
}
