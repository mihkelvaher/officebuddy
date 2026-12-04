use crate::error::CmdResult;
use anyhow::{Context, Result, bail};
use quick_xml::{
    Reader,
    encoding::Decoder,
    events::{BytesStart, Event},
};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::sync::Arc;
use zip::ZipArchive;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Slide {
    index: usize,
    title: String,
    text: String,
    notes: String,
}

fn events(
    reader: impl BufRead,
    mut visit: impl FnMut(Event<'_>, Decoder) -> Result<()>,
) -> Result<()> {
    let mut xml = Reader::from_reader(reader);
    xml.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    loop {
        let event = xml.read_event_into(&mut buf)?;
        if event == Event::Eof {
            return Ok(());
        }
        visit(event, xml.decoder())?;
        buf.clear();
    }
}

fn attr(node: &BytesStart<'_>, name: &[u8], decoder: Decoder) -> Result<Option<String>> {
    for entry in node.attributes() {
        let entry = entry?;
        if entry.key.as_ref() == name {
            return Ok(Some(entry.decode_and_unescape_value(decoder)?.into_owned()));
        }
    }
    Ok(None)
}

fn rel_id(node: &BytesStart<'_>, decoder: Decoder) -> Result<String> {
    for field in node.attributes() {
        let field = field?;
        if field.key.prefix().is_some() && field.key.local_name().as_ref() == b"id" {
            return Ok(field.decode_and_unescape_value(decoder)?.into_owned());
        }
    }
    bail!("A slide is missing its location in the presentation.")
}

pub(crate) struct Relationship {
    kind: String,
    target: Arc<str>,
}

pub(crate) fn resolve_slide_target(part: &str, target: &str) -> Option<String> {
    let mut parts: Vec<_> = if target.starts_with('/') {
        vec![]
    } else {
        part.split('/').collect()
    };
    if !target.starts_with('/') {
        parts.pop();
    }
    for component in target.split('/') {
        match component {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}

fn relationships<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    part: &str,
) -> Result<HashMap<String, Relationship>> {
    let (parent, name) = part.rsplit_once('/').unwrap_or(("", part));
    let entry = format!("{parent}/_rels/{name}.rels");
    if zip.index_for_name(&entry).is_none() {
        return Ok(HashMap::new());
    }
    parse_relationships(part, BufReader::new(zip.by_name(&entry)?))
}

pub(crate) fn parse_relationships(part: &str, input: impl BufRead) -> Result<HashMap<String, Relationship>> {
    let mut rels = HashMap::new();
    events(input, |event, decoder| {
        if let Event::Start(node) = event
            && node.local_name().as_ref() == b"Relationship"
            && attr(&node, b"TargetMode", decoder)?.as_deref() != Some("External")
            && let (Some(id), Some(kind), Some(target)) = (
                attr(&node, b"Id", decoder)?,
                attr(&node, b"Type", decoder)?,
                attr(&node, b"Target", decoder)?,
            )
            && let Some(target) = resolve_slide_target(part, &target)
        {
            rels.insert(id, Relationship { kind, target: target.into() });
        }
        Ok(())
    })?;
    Ok(rels)
}

fn slide_number(path: &str) -> Option<usize> {
    path.strip_prefix("ppt/slides/slide")?
        .strip_suffix(".xml")?
        .parse()
        .ok()
}

fn slide_order<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Vec<Arc<str>>> {
    let deck = "ppt/presentation.xml";
    if zip.index_for_name(deck).is_none() {
        let mut slides: Vec<_> = zip
            .file_names()
            .filter_map(|path| slide_number(path).map(|n| (n, Arc::from(path))))
            .collect();
        slides.sort_unstable();
        return Ok(slides.into_iter().map(|(_, path)| path).collect());
    }
    let rels = relationships(zip, deck)?;
    parse_slide_order(BufReader::new(zip.by_name(deck)?), &rels, usize::MAX)
}

pub(crate) fn parse_slide_order(
    input: impl BufRead,
    rels: &HashMap<String, Relationship>,
    limit: usize,
) -> Result<Vec<Arc<str>>> {
    let mut order = Vec::new();
    events(input, |event, decoder| {
        if let Event::Start(e) = event
            && e.local_name().as_ref() == b"sldId"
            && order.len() < limit
        {
            let id = rel_id(&e, decoder)?;
            let rel = rels
                .get(&id)
                .filter(|r| r.kind.ends_with("/slide"))
                .context("Could not find a slide in this presentation.")?;
            order.push(rel.target.clone());
        }
        Ok(())
    })?;
    Ok(order)
}

fn slide_text(input: impl BufRead, notes: bool) -> Result<(String, String)> {
    let mut title = None;
    let mut paragraphs = Vec::new();
    let mut shape_start = None;
    let mut placeholder = None;
    let mut paragraph = None::<String>;
    let mut in_text = false;
    events(input, |event, decoder| {
        match event {
            Event::Start(e) => match e.local_name().as_ref() {
                b"sp" => {
                    shape_start = Some(paragraphs.len());
                    placeholder = None;
                }
                b"ph" if shape_start.is_some() => placeholder = attr(&e, b"type", decoder)?,
                b"p" => paragraph = Some(String::new()),
                b"t" => in_text = true,
                b"br" => {
                    if let Some(p) = &mut paragraph {
                        p.push('\n');
                    }
                }
                _ => (),
            },
            Event::Text(e) if in_text => {
                if let Some(p) = &mut paragraph {
                    p.push_str(&e.xml_content()?);
                }
            }
            Event::CData(e) if in_text => {
                if let Some(p) = &mut paragraph {
                    p.push_str(&e.xml_content()?);
                }
            }
            Event::GeneralRef(e) if in_text => {
                if let Some(p) = &mut paragraph {
                    if let Some(ch) = e.resolve_char_ref()? {
                        p.push(ch);
                    } else if let Some(s) = quick_xml::escape::resolve_xml_entity(&e.decode()?) {
                        p.push_str(s);
                    }
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"t" => in_text = false,
                b"p" => {
                    if let Some(p) = paragraph.take()
                        && !p.trim().is_empty()
                    {
                        paragraphs.push(p);
                    }
                }
                b"sp" => {
                    if let Some(start) = shape_start.take() {
                        match placeholder.as_deref() {
                            Some("ctrTitle" | "title")
                                if title.is_none() && paragraphs.len() > start =>
                            {
                                title = Some(paragraphs[start..].join("\n"))
                            }
                            Some("sldImg" | "sldNum" | "dt" | "hdr" | "ftr") if notes => {
                                paragraphs.truncate(start)
                            }
                            _ => (),
                        }
                    }
                }
                _ => (),
            },
            _ => (),
        }
        Ok(())
    })?;
    Ok((title.unwrap_or_default(), paragraphs.join("\n")))
}

fn slides<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Vec<Slide>> {
    let ordered = slide_order(zip)?;
    let mut slides = Vec::with_capacity(ordered.len());
    for (i, path) in ordered.into_iter().enumerate() {
        let (title, text) = slide_text(BufReader::new(zip.by_name(&path)?), false)?;
        let rels = relationships(zip, &path)?;
        let mut notes_part = rels
            .into_values()
            .find(|r| r.kind.ends_with("/notesSlide"))
            .map(|r| r.target);
        if notes_part.is_none()
            && zip.index_for_name("ppt/presentation.xml").is_none()
            && let Some(n) = slide_number(&path)
        {
            let fallback = format!("ppt/notesSlides/notesSlide{n}.xml");
            if zip.index_for_name(&fallback).is_some() {
                notes_part = Some(fallback.into());
            }
        }
        let notes = match notes_part {
            Some(part) => slide_text(BufReader::new(zip.by_name(&part)?), true)?.1,
            None => String::new(),
        };
        slides.push(Slide {
            index: i + 1,
            title,
            text,
            notes,
        });
    }
    Ok(slides)
}

#[tauri::command(async)]
pub fn read_slides(path: String) -> CmdResult<Vec<Slide>> {
    let mut zip =
        ZipArchive::new(File::open(path)?).context("Could not open this presentation.")?;
    Ok(slides(&mut zip).context("Could not read the slides in this presentation.")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_actual_title_and_joins_runs_without_extra_spaces() {
        let xml = br#"<p:sld><p:sp><a:p><a:t>First body.</a:t></a:p></p:sp>
          <p:sp><p:ph type="ctrTitle"/><a:p><a:t>A &amp; </a:t><a:t>B&#33;</a:t></a:p></p:sp>
          <p:sp><p:ph type="title"/><a:p><a:t>Second</a:t></a:p></p:sp></p:sld>"#;
        assert_eq!(
            slide_text(xml.as_slice(), false).unwrap(),
            ("A & B!".into(), "First body.\nA & B!\nSecond".into())
        );
        assert_eq!(
            resolve_slide_target("ppt/slides/slide2.xml", "../notesSlides/notesSlide7.xml").as_deref(),
            Some("ppt/notesSlides/notesSlide7.xml")
        );
    }
}
