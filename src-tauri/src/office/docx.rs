//! Zero-based paragraph indices follow opening WordprocessingML p tags beneath the main
//! document body, including empty paragraphs and table cells. Nested text-box paragraphs
//! have their own index. Each run contributes to its nearest enclosing paragraph only.
//! Headers, footers and other parts never contribute to these indices.
//! Text inside tracked deletions or a markup-compatibility branch is never edited here, and
//! editing a content control's placeholder text turns it into ordinary text, as Word does.
use crate::{
    error::CmdResult,
    fs_ops::{
        FILE_CHANGES, extension,
        io::{MAX_BINARY_READ, atomic_write, check_expected_mtime, mtime},
    },
    state::AppState,
    versions,
};
use anyhow::{Context, Result, ensure};
use quick_xml::{
    NsReader,
    events::{BytesStart, Event},
    name::ResolveResult,
};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    fs::File,
    io::{Read, Write},
    ops::Range,
    path::Path,
    sync::Arc,
};
use tauri::State;
use zip::{ZipArchive, ZipWriter};

const PART: &str = "word/document.xml";
const FIELD: &str = "DOCX_REBUILD: This change includes a Word field.";
const UNSUPPORTED: &str =
    "DOCX_REBUILD: This part of the document needs to be saved as a new document.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParagraphEdit {
    pub paragraph_index: usize,
    pub old_text: String,
    pub new_text: String,
}

fn compatibility(ns: ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(n)
        if n.as_ref() == b"http://schemas.openxmlformats.org/markup-compatibility/2006")
}

fn word(ns: ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(n) if matches!(n.as_ref(),
        b"http://schemas.openxmlformats.org/wordprocessingml/2006/main" |
        b"http://purl.oclc.org/ooxml/wordprocessingml/main"))
}

#[derive(Clone, Copy, Default)]
struct Tag {
    start: usize,
    open_end: usize,
    close_start: usize,
    end: usize,
}

impl Tag {
    fn name<'a>(&self, xml: &'a str) -> &'a str {
        xml[self.start + 1..self.open_end]
            .split([' ', '\n', '\r', '\t', '/', '>'])
            .next()
            .unwrap()
    }
    fn prefix<'a>(&self, xml: &'a str) -> &'a str {
        let name = self.name(xml);
        &name[..name.rfind(':').map_or(0, |i| i + 1)]
    }
    fn empty(&self) -> bool {
        self.open_end == self.end
    }
    fn insert_child(&self, xml: &str, child: String) -> (Range<usize>, String) {
        if self.empty() {
            (
                self.end - 2..self.end,
                format!(">{child}</{}>", self.name(xml)),
            )
        } else {
            (self.close_start..self.close_start, child)
        }
    }
}

struct Piece {
    tag: Tag,
    run: Tag,
    range: Range<usize>,
    field: bool,
    control: bool,
    // Inside a tracked deletion or an mc:AlternateContent branch of this paragraph.
    hidden: bool,
    // showingPlcHdr elements of the content controls around this text.
    placeholders: Vec<Range<usize>>,
}

#[derive(Default)]
struct Paragraph {
    tag: Tag,
    text: String,
    pieces: Vec<Piece>,
    fields: Vec<usize>,
    first_run: Option<Tag>,
    hidden: usize,
    placeholders: Vec<Range<usize>>,
}

#[derive(Clone, Copy)]
enum Frame {
    Document,
    Body,
    Paragraph(usize),
    Run(Tag),
    RunText {
        tag: Tag,
        run: Tag,
        control: Option<char>,
    },
    SimpleField,
    Hidden,
    Control,
    Placeholder,
    Other,
}

fn text_value(raw: &str) -> Result<Cow<'_, str>> {
    // Normalize literal line endings before resolving character references (XML 1.0).
    if !raw.contains('<') {
        if raw.contains('\r') {
            let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
            return Ok(Cow::Owned(
                quick_xml::escape::unescape(&normalized)?.into_owned(),
            ));
        }
        return Ok(quick_xml::escape::unescape(raw)?);
    }
    let mut out = String::new();
    let mut reader = quick_xml::Reader::from_str(raw);
    loop {
        match reader.read_event()? {
            Event::Text(t) => out.push_str(&t.xml10_content()?),
            Event::CData(t) => out.push_str(&t.xml10_content()?),
            Event::GeneralRef(r) => {
                out.push_str(&quick_xml::escape::unescape(&format!("&{};", r.decode()?))?)
            }
            Event::Comment(_) | Event::PI(_) => (),
            Event::Eof => return Ok(Cow::Owned(out)),
            _ => anyhow::bail!("{UNSUPPORTED}"),
        }
    }
}

fn paragraphs(xml: &str, edited: &HashSet<usize>) -> Result<Vec<Paragraph>> {
    let mut reader = NsReader::from_str(xml);
    let mut result = Vec::<Paragraph>::new();
    let mut frames = Vec::new();
    let mut active = Vec::new();
    let mut body = false;
    let mut fields = 0usize;
    let mut hidden = 0usize;
    // One entry per open w:sdt: the range of its showingPlcHdr element, if any.
    let mut controls = Vec::<Option<Range<usize>>>::new();
    let placeholders =
        |controls: &[Option<Range<usize>>]| controls.iter().flatten().cloned().collect::<Vec<_>>();
    loop {
        let start = reader.buffer_position() as usize;
        let (ns, event) = reader.read_resolved_event()?;
        let is_compatibility = compatibility(ns.clone());
        let is_word = word(ns);
        let empty = matches!(event, Event::Empty(_));
        let opening = matches!(event, Event::Start(_));
        let end = reader.buffer_position() as usize;
        let tag = Tag {
            start,
            open_end: end,
            close_start: end,
            end,
        };
        let frame = match event {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.local_name();
                match (is_word, name.as_ref()) {
                    (true, b"document") if frames.is_empty() => Frame::Document,
                    (true, b"body") if matches!(frames.last(), Some(Frame::Document)) => {
                        body = true;
                        Frame::Body
                    }
                    (true, b"p") if body => {
                        let i = result.len();
                        result.push(Paragraph {
                            tag,
                            hidden,
                            placeholders: placeholders(&controls),
                            ..Default::default()
                        });
                        active.push(i);
                        if fields > 0 {
                            result[i].fields.push(0);
                        }
                        Frame::Paragraph(i)
                    }
                    (true, b"r") if !active.is_empty() => Frame::Run(tag),
                    (true, b"del" | b"moveFrom") if opening => {
                        hidden += 1;
                        Frame::Hidden
                    }
                    (false, b"AlternateContent") if opening && is_compatibility => {
                        hidden += 1;
                        Frame::Hidden
                    }
                    (true, b"sdt") if opening => {
                        controls.push(None);
                        Frame::Control
                    }
                    (true, b"showingPlcHdr")
                        if matches!(frames.len().checked_sub(2).map(|i| frames[i]), Some(Frame::Control))
                            && matches!(frames.last(), Some(Frame::Other)) =>
                    {
                        if let Some(control) = controls.last_mut() {
                            control.get_or_insert(start..end);
                        }
                        Frame::Placeholder
                    }
                    (true, b"fldChar" | b"fldSimple") if body => {
                        if let Some(&i) = active.last() {
                            let p = &mut result[i];
                            p.fields.push(p.text.len());
                        }
                        if name.as_ref() == b"fldSimple" {
                            fields += 1;
                            Frame::SimpleField
                        } else {
                            for a in e.attributes() {
                                let a = a?;
                                let (ns, key) = reader.resolve_attribute(a.key);
                                if word(ns) && key.as_ref() == b"fldCharType" {
                                    match a.value.as_ref() {
                                        b"begin" => fields += 1,
                                        b"end" => fields = fields.saturating_sub(1),
                                        _ => (),
                                    }
                                }
                            }
                            Frame::Other
                        }
                    }
                    (true, b"t" | b"tab" | b"br")
                        if !active.is_empty() && matches!(frames.last(), Some(Frame::Run(_))) =>
                    {
                        let Some(Frame::Run(run)) = frames.last() else {
                            unreachable!()
                        };
                        let control = match name.as_ref() {
                            b"tab" => Some('\t'),
                            b"br" => Some('\n'),
                            _ => None,
                        };
                        Frame::RunText {
                            tag,
                            run: *run,
                            control,
                        }
                    }
                    _ => Frame::Other,
                }
            }
            Event::End(_) => frames.pop().context("Could not read the document.")?,
            Event::Eof => {
                ensure!(frames.is_empty(), "Could not read the document.");
                return Ok(result);
            }
            _ => continue,
        };
        if opening {
            frames.push(frame);
            continue;
        }
        let finish = |tag: &mut Tag| {
            if !empty {
                tag.close_start = start;
                tag.end = end;
            }
        };
        match frame {
            Frame::RunText {
                mut tag,
                run,
                control,
            } => {
                finish(&mut tag);
                let index = *active.last().unwrap();
                let p = &mut result[index];
                let offset = p.text.len();
                if let Some(ch) = control {
                    p.text.push(ch);
                } else {
                    p.text
                        .push_str(&text_value(&xml[tag.open_end..tag.close_start])?);
                }
                if edited.contains(&index) {
                    p.pieces.push(Piece {
                        tag,
                        run,
                        range: offset..p.text.len(),
                        field: fields > 0,
                        control: control.is_some(),
                        hidden: hidden > p.hidden,
                        placeholders: placeholders(&controls),
                    });
                }
            }
            Frame::Paragraph(i) => {
                finish(&mut result[i].tag);
                active.pop();
            }
            Frame::Run(mut run) if fields == 0 => {
                finish(&mut run);
                let p = &mut result[*active.last().unwrap()];
                // New text never goes into a deleted run or a placeholder of its own.
                if hidden == p.hidden && placeholders(&controls) == p.placeholders {
                    p.first_run.get_or_insert(run);
                }
            }
            Frame::SimpleField => {
                fields = fields.saturating_sub(1);
                if let Some(&i) = active.last() {
                    let p = &mut result[i];
                    p.fields.push(p.text.len());
                }
            }
            Frame::Body => body = false,
            Frame::Hidden => hidden -= 1,
            Frame::Control => {
                controls.pop();
            }
            Frame::Placeholder => {
                if let Some(Some(range)) = controls.last_mut() {
                    range.end = end;
                }
            }
            _ => (),
        }
    }
}

// Byte offsets on scalar boundaries, also for characters with a shared first UTF-8 byte.
fn difference(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (prefix..old.len() - suffix, prefix..new.len() - suffix)
}

// Preserve attributes of an edited text element. Only xml:space needs adjustment.
fn opening(xml: &str, tag: Tag, text: &str) -> Result<String> {
    let original = &xml[tag.start + 1..tag.open_end - if tag.empty() { 2 } else { 1 }];
    if !text.starts_with(char::is_whitespace) && !text.ends_with(char::is_whitespace) {
        return Ok(format!("<{original}>"));
    }
    let name = tag.name(xml);
    let start = BytesStart::from_content(original, name.len());
    if start.try_get_attribute("xml:space")?.is_none() {
        return Ok(format!("<{original} xml:space=\"preserve\">"));
    }
    let mut attrs = String::new();
    for a in start.attributes() {
        let a = a?;
        if a.key.as_ref() == b"xml:space" {
            if a.value.as_ref() == b"preserve" {
                return Ok(format!("<{original}>"));
            }
        } else {
            attrs.push_str(&format!(
                " {}=\"{}\"",
                std::str::from_utf8(a.key.as_ref())?,
                std::str::from_utf8(&a.value)?.replace('"', "&quot;")
            ));
        }
    }
    Ok(format!("<{name}{attrs} xml:space=\"preserve\">"))
}

fn run_content(xml: &str, prefix: &str, text: &str, template: Option<Tag>) -> Result<String> {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let n = rest.find(['\t', '\n']).unwrap_or(rest.len());
        let part = &rest[..n];
        if !part.is_empty() || (text.is_empty() && template.is_some()) {
            let name = format!("{prefix}t");
            let name = template.map_or(name.as_str(), |tag| tag.name(xml));
            if let Some(tag) = template {
                out.push_str(&opening(xml, tag, part)?);
            } else if part.starts_with(char::is_whitespace) || part.ends_with(char::is_whitespace) {
                out.push_str(&format!("<{name} xml:space=\"preserve\">"));
            } else {
                out.push_str(&format!("<{name}>"));
            }
            out.push_str(&quick_xml::escape::partial_escape(part).replace('\r', "&#13;"));
            out.push_str(&format!("</{name}>"));
        }
        if n == rest.len() {
            return Ok(out);
        }
        let control = if rest.as_bytes()[n] == b'\t' {
            "tab"
        } else {
            "br"
        };
        out.push_str(&format!("<{prefix}{control}/>"));
        rest = &rest[n + 1..];
    }
}

type Patch = (Range<usize>, String);

fn patch_paragraph(
    xml: &str,
    p: &Paragraph,
    new: &str,
    patches: &mut Vec<Patch>,
    placeholders: &mut BTreeSet<(usize, usize)>,
) -> Result<()> {
    if p.text == new {
        return Ok(());
    }
    ensure!(new.chars().all(|c| matches!(c, '\t' | '\r' | '\n' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')), "Word cannot save one of the characters in this text.");
    let (change, middle) = difference(&p.text, new);
    let replacement = &new[middle];
    ensure!(
        !p.fields
            .iter()
            .any(|&at| change.start < at && at < change.end),
        "{FIELD}"
    );
    // Right-biased at a run boundary. At paragraph end inherit the final run.
    let anchor = p
        .pieces
        .iter()
        .position(|v| v.range.end > change.start)
        .or_else(|| p.pieces.iter().rposition(|v| !v.range.is_empty()))
        .or_else(|| (!p.pieces.is_empty()).then_some(0));
    let mut shown = |ranges: &[Range<usize>]| {
        placeholders.extend(ranges.iter().map(|r| (r.start, r.end)));
    };
    let Some(anchor) = anchor else {
        ensure!(p.fields.is_empty(), "{FIELD}");
        shown(&p.placeholders);
        let container = p.first_run.unwrap_or(p.tag);
        let prefix = container.prefix(xml);
        let content = run_content(xml, prefix, replacement, None)?;
        let child = if p.first_run.is_some() {
            content
        } else {
            format!("<{prefix}r>{content}</{prefix}r>")
        };
        patches.push(container.insert_child(xml, child));
        return Ok(());
    };
    for (i, piece) in p.pieces.iter().enumerate() {
        let from = change.start.clamp(piece.range.start, piece.range.end);
        let to = change.end.clamp(piece.range.start, piece.range.end);
        if i != anchor && from == to {
            continue;
        }
        ensure!(!piece.field, "{FIELD}");
        ensure!(!piece.hidden, "{UNSUPPORTED}");
        shown(&piece.placeholders);
        let tag = piece.tag;
        let inserted = if i == anchor { replacement } else { "" };
        let prefix = piece.run.prefix(xml);
        if piece.control && from == to {
            let pos = if from == piece.range.start {
                tag.start
            } else {
                tag.end
            };
            patches.push((pos..pos, run_content(xml, prefix, inserted, None)?));
            continue;
        }
        // Comments or other children inside a text node, and page/column breaks, have
        // semantics beyond plain text. Leave them to the confirmed rebuild path.
        ensure!(
            !xml[tag.open_end..tag.close_start].contains('<'),
            "{UNSUPPORTED}"
        );
        if piece.control {
            let start = &xml[tag.start + 1..tag.open_end - if tag.empty() { 2 } else { 1 }];
            ensure!(
                BytesStart::from_content(start, tag.name(xml).len())
                    .attributes()
                    .next()
                    .is_none(),
                "{UNSUPPORTED}"
            );
        }
        let updated = format!(
            "{}{inserted}{}",
            &p.text[piece.range.start..from],
            &p.text[to..piece.range.end]
        );
        patches.push((
            tag.start..tag.end,
            run_content(xml, prefix, &updated, (!piece.control).then_some(tag))?,
        ));
    }
    Ok(())
}

fn edit_xml(xml: &str, edits: &[ParagraphEdit]) -> Result<String> {
    let edited = edits
        .iter()
        .map(|edit| edit.paragraph_index)
        .collect::<HashSet<_>>();
    ensure!(
        edited.len() == edits.len(),
        "Two changes refer to the same paragraph."
    );
    let paragraphs = paragraphs(xml, &edited)?;
    let mut patches = vec![];
    let mut placeholders = BTreeSet::new();
    for edit in edits {
        let p = paragraphs
            .get(edit.paragraph_index)
            .context("CONFLICT: paragraph changed")?;
        ensure!(p.text == edit.old_text, "CONFLICT: paragraph changed");
    }
    for edit in edits {
        patch_paragraph(
            xml,
            &paragraphs[edit.paragraph_index],
            &edit.new_text,
            &mut patches,
            &mut placeholders,
        )?;
    }
    patches.extend(placeholders.into_iter().map(|(a, b)| (a..b, String::new())));
    patches.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(xml.len());
    let mut end = 0;
    for (range, value) in patches {
        ensure!(range.start >= end, "{UNSUPPORTED}");
        out.push_str(&xml[end..range.start]);
        out.push_str(&value);
        end = range.end;
    }
    out.push_str(&xml[end..]);
    Ok(out)
}

fn document(archive: &mut ZipArchive<File>) -> Result<String> {
    let mut part = archive
        .by_name(PART)
        .context("Could not find the text of this Word document.")?;
    ensure!(
        part.size() <= MAX_BINARY_READ,
        "This document is too large to edit here."
    );
    let mut xml = String::new();
    part.read_to_string(&mut xml)
        .context("Could not read the text of this Word document.")?;
    Ok(xml)
}

#[tauri::command(async)]
pub fn read_docx_paragraphs(path: String) -> CmdResult<Vec<String>> {
    let mut archive =
        ZipArchive::new(File::open(path)?).context("Could not open this Word document.")?;
    Ok(paragraphs(&document(&mut archive)?, &HashSet::new())?
        .into_iter()
        .map(|p| p.text)
        .collect())
}

fn save(
    path: &Path,
    edits: &[ParagraphEdit],
    expected: Option<i64>,
    snapshot: impl FnOnce() -> Result<()>,
) -> Result<i64> {
    ensure!(
        extension(path) == "docx",
        "Please choose a Word document (.docx)."
    );
    check_expected_mtime(path, expected)?;
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    // The editor and this writer both use filesystem milliseconds. A second edit
    // inside the shared check's one-second tolerance can shift paragraph indices.
    ensure!(
        expected.is_none_or(|value| value == mtime(&metadata)),
        "CONFLICT: The document changed after it was opened."
    );
    let original_time = metadata.modified()?;
    if edits.is_empty() {
        return Ok(mtime(&file.metadata()?));
    }
    let mut archive = ZipArchive::new(file).context("Could not open this Word document.")?;
    let xml = document(&mut archive)?;
    let changed = edit_xml(&xml, edits)?;
    if changed == xml {
        return Ok(mtime(&path.metadata()?));
    }
    drop(xml);
    atomic_write(path, move |out| {
        let mut writer = ZipWriter::new(out);
        writer.set_raw_comment(archive.comment().into());
        writer.set_raw_zip64_comment(archive.zip64_comment().map(Into::into));
        for i in 0..archive.len() {
            let entry = archive.by_index_raw(i)?;
            if entry.name() == PART {
                writer.start_file(PART, entry.options())?;
                writer.write_all(changed.as_bytes())?;
            } else {
                writer.raw_copy_file(entry)?;
            }
        }
        writer.finish()?;
        drop(archive);
        let check = || -> Result<()> {
            ensure!(
                path.metadata()?.modified()? == original_time,
                "CONFLICT: The document changed during the save."
            );
            Ok(())
        };
        check()?;
        snapshot()?;
        check()
    })
}

#[tauri::command(async)]
pub fn write_docx_text(
    state: State<'_, Arc<AppState>>,
    path: String,
    edits: Vec<ParagraphEdit>,
    expected_mtime: Option<i64>,
) -> CmdResult<i64> {
    let path = Path::new(&path);
    let _guard = FILE_CHANGES.lock();
    Ok(save(path, &edits, expected_mtime, || {
        if state.settings.read().versioning {
            versions::snapshot(&state, path, "save", None)?;
        }
        Ok(())
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, fs, path::PathBuf};
    use zip::write::SimpleFileOptions;

    const BODY: &str = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>õun&#38;OLD</w:t></w:r><w:bookmarkStart w:id="1" w:name="keep"/><w:r><w:rPr><w:i/></w:rPr><w:t>TEXT lõpp</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p><w:tbl><w:tr><w:tc><w:p><w:hyperlink r:id="link"><w:r><w:t>veeb</w:t></w:r></w:hyperlink></w:p><w:p/></w:tc></w:tr></w:tbl><w:p><w:r><w:t>x</w:t><w:tab/><w:t>y</w:t><w:br/><w:t>z</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="header"/></w:sectPr>"#;

    fn xml(body: &str) -> String {
        format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
        )
    }

    fn edit(i: usize, old: &str, new: &str) -> ParagraphEdit {
        ParagraphEdit {
            paragraph_index: i,
            old_text: old.into(),
            new_text: new.into(),
        }
    }

    struct Doc(PathBuf);
    impl Drop for Doc {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn doc() -> Doc {
        let path = std::env::temp_dir().join(format!("{}.docx", uuid::Uuid::new_v4()));
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for (name, data) in [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="doc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (PART, &xml(BODY)),
            (
                "word/_rels/document.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="link" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org" TargetMode="External"/><Relationship Id="header" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#,
            ),
            (
                "word/header1.xml",
                r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>veeb</w:t></w:r></w:p></w:hdr>"#,
            ),
        ] {
            writer
                .start_file(
                    name,
                    SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(data.as_bytes()).unwrap();
        }
        writer.set_comment("Kontor");
        writer.finish().unwrap();
        Doc(path)
    }

    fn untouched(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
        assert_eq!(archive.comment(), b"Kontor");
        let mut parts = BTreeMap::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index_raw(i).unwrap();
            if entry.name() != PART {
                let mut bytes = vec![];
                entry.read_to_end(&mut bytes).unwrap();
                parts.insert(entry.name().to_owned(), bytes);
            }
        }
        parts
    }

    #[test]
    fn run_styles_bookmarks_hyperlinks_and_other_compressed_parts_survive_save() {
        let Doc(ref path) = doc();
        let read = || read_docx_paragraphs(path.to_str().unwrap().into()).unwrap();
        assert_eq!(read(), ["õun&OLDTEXT lõpp", "veeb", "", "x\ty\nz"]);
        let parts = untouched(path);
        let original = fs::read(path).unwrap();
        let mut snapshots = 0;
        let written = save(
            path,
            &[
                edit(1, "veeb", "õäöü"),
                edit(0, "õun&OLDTEXT lõpp", "õun&A<B lõpp"),
                edit(2, "", " tühi "),
                edit(3, "x\ty\nz", "xõ\n\t z"),
            ],
            Some(mtime(&path.metadata().unwrap())),
            || {
                assert_eq!(fs::read(path)?, original);
                snapshots += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(snapshots, 1);
        assert_eq!(written, mtime(&path.metadata().unwrap()));
        assert_eq!(untouched(path), parts);
        assert_eq!(read(), ["õun&A<B lõpp", "õäöü", " tühi ", "xõ\n\t z"]);
        let actual = document(&mut ZipArchive::new(File::open(path).unwrap()).unwrap()).unwrap();
        assert!(actual.contains("<w:rPr><w:b/></w:rPr><w:t>õun&amp;A&lt;B</w:t>"));
        assert!(actual.contains(r#"<w:bookmarkStart w:id="1" w:name="keep"/><w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve"> lõpp</w:t></w:r><w:bookmarkEnd w:id="1"/>"#));
        assert!(
            actual.contains(r#"<w:hyperlink r:id="link"><w:r><w:t>õäöü</w:t></w:r></w:hyperlink>"#)
        );
        assert!(actual.contains(r#"<w:p><w:r><w:t xml:space="preserve"> tühi </w:t></w:r></w:p>"#));
    }

    #[test]
    fn field_changes_are_rejected_but_neighboring_text_is_editable() {
        let body = r#"<w:p><w:r><w:t>before</w:t><w:fldChar w:fldCharType="begin"/><w:instrText>PAGE</w:instrText><w:fldChar w:fldCharType="separate"/><w:t>1</w:t></w:r></w:p><w:p><w:r><w:t>2</w:t><w:fldChar w:fldCharType="end"/><w:t>after</w:t></w:r></w:p>"#;
        for edit in [
            edit(0, "before1", "replaced"),
            edit(1, "2after", "3after"),
            edit(1, "2after", "changed"),
        ] {
            assert_eq!(
                edit_xml(&xml(body), &[edit]).unwrap_err().to_string(),
                FIELD
            );
        }
        assert_eq!(
            edit_xml(&xml(body), &[edit(1, "2after", "2later")]).unwrap(),
            xml(&body.replace("after", "later"))
        );
        let boundary = xml(
            r#"<w:p><w:r><w:t>a</w:t><w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="end"/><w:t>b</w:t></w:r></w:p>"#,
        );
        assert_eq!(
            edit_xml(&boundary, &[edit(0, "ab", "x")])
                .unwrap_err()
                .to_string(),
            FIELD
        );
    }

    #[test]
    fn rejected_batches_noops_and_failed_snapshot_leave_original_bytes_untouched() {
        let Doc(ref path) = doc();
        let original = fs::read(path).unwrap();
        let mt = mtime(&path.metadata().unwrap());
        for (edits, expected, message) in [
            (
                vec![edit(2, "", "ok"), edit(1, "stale", "x")],
                None,
                "CONFLICT: paragraph changed",
            ),
            (vec![edit(5, "", "x")], None, "CONFLICT: paragraph changed"),
            (
                vec![edit(2, "", "x"), edit(2, "", "y")],
                None,
                "Two changes",
            ),
            (vec![edit(1, "veeb", "x")], Some(mt - 1), "CONFLICT:"),
        ] {
            assert!(
                save(path, &edits, expected, || panic!("unexpected snapshot"))
                    .unwrap_err()
                    .to_string()
                    .starts_with(message)
            );
            assert_eq!(fs::read(path).unwrap(), original);
        }
        assert_eq!(
            save(path, &[edit(1, "veeb", "veeb")], Some(mt), || panic!()).unwrap(),
            mt
        );
        assert!(
            save(path, &[edit(1, "veeb", "uus")], Some(mt), || anyhow::bail!(
                "snapshot failed"
            ))
            .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn nested_and_empty_paragraphs_unicode_and_alternate_prefixes() {
        let xml = xml(r#"<w:p><w:r><w:t>ää</w:t><w:drawing><w:txbxContent><w:p><w:r><w:t>inner</w:t></w:r></w:p></w:txbxContent></w:drawing><w:t>😀</w:t></w:r></w:p><w:p><w:r><w:rPr><w:i/></w:rPr></w:r></w:p>"#).replace("w:", "x:").replace("xmlns:w=", "xmlns:x=");
        let changed = edit_xml(&xml, &[edit(0, "ää😀", "äö😁"), edit(2, "", "\nü\t")]).unwrap();
        assert_eq!(
            paragraphs(&changed, &HashSet::new())
                .unwrap()
                .into_iter()
                .map(|p| p.text)
                .collect::<Vec<_>>(),
            ["äö😁", "inner", "\nü\t"]
        );
        assert!(changed.contains("<x:rPr><x:i/></x:rPr><x:br/><x:t>ü</x:t><x:tab/>"));
    }

    fn texts(xml: &str) -> Vec<String> {
        paragraphs(xml, &HashSet::new())
            .unwrap()
            .into_iter()
            .map(|p| p.text)
            .collect()
    }

    const MC: &str = r#" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#;

    #[test]
    fn new_text_never_lands_in_a_tracked_deletion() {
        // Only deleted text: the new run goes next to the deletion, not into it.
        let deleted = xml(
            r#"<w:p><w:del w:id="1" w:author="a"><w:r><w:rPr><w:b/></w:rPr><w:delText>gone</w:delText></w:r></w:del></w:p>"#,
        );
        let changed = edit_xml(&deleted, &[edit(0, "", "new")]).unwrap();
        assert!(
            changed.contains(r#"</w:del><w:r><w:t>new</w:t></w:r></w:p>"#),
            "{changed}"
        );
        assert_eq!(texts(&changed), ["new"]);
        // A deleted tab at the end of a paragraph would anchor the insertion.
        let tab = xml(
            r#"<w:p><w:r><w:t>a</w:t></w:r><w:moveFrom w:id="2" w:author="a"><w:r><w:tab/></w:r></w:moveFrom></w:p>"#,
        );
        assert!(
            edit_xml(&tab, &[edit(0, "a\t", "a\tb")])
                .unwrap_err()
                .to_string()
                .starts_with("DOCX_REBUILD:")
        );
        assert!(edit_xml(&tab, &[edit(0, "a\t", "b\t")]).unwrap().contains("<w:t>b</w:t>"));
    }

    #[test]
    fn alternate_content_branches_are_not_edited_but_their_text_boxes_are() {
        let body = format!(
            r#"<w:p><mc:AlternateContent{MC}><mc:Choice Requires="w14"><w:r><w:t>X</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>Y</w:t></w:r></mc:Fallback></mc:AlternateContent><w:r><w:t> item</w:t></w:r></w:p><w:p><w:r><mc:AlternateContent{MC}><mc:Choice Requires="wps"><w:drawing><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></w:drawing></mc:Choice></mc:AlternateContent></w:r></w:p><w:p><mc:AlternateContent{MC}><mc:Choice Requires="w14"><w:r/></mc:Choice></mc:AlternateContent></w:p>"#
        );
        let doc = xml(&body);
        assert_eq!(texts(&doc), ["XY item", "", "box", ""]);
        for (i, old, new) in [(0, "XY item", "Z item"), (0, "XY item", "X item"), (3, "", "new")] {
            let result = edit_xml(&doc, &[edit(i, old, new)]);
            if i == 3 {
                // Not inside the Choice branch's run.
                let changed = result.unwrap();
                assert!(changed.contains("</mc:AlternateContent><w:r><w:t>new</w:t></w:r></w:p>"), "{changed}");
            } else {
                assert!(result.unwrap_err().to_string().starts_with("DOCX_REBUILD:"));
            }
        }
        let changed = edit_xml(&doc, &[edit(0, "XY item", "XY thing"), edit(2, "box", "kast")]).unwrap();
        assert_eq!(texts(&changed), ["XY thing", "", "kast", ""]);
    }

    #[test]
    fn editing_placeholder_text_makes_it_ordinary_text() {
        let body = r#"<w:sdt><w:sdtPr><w:alias w:val="Name"/><w:showingPlcHdr/></w:sdtPr><w:sdtContent><w:p><w:r><w:rPr><w:rStyle w:val="PlaceholderText"/></w:rPr><w:t>Click here</w:t></w:r></w:p><w:p/></w:sdtContent></w:sdt><w:p><w:r><w:t>Date: </w:t></w:r><w:sdt><w:sdtPr><w:showingPlcHdr></w:showingPlcHdr><w:date/></w:sdtPr><w:sdtContent><w:r><w:t>Pick</w:t></w:r></w:sdtContent></w:sdt></w:p>"#;
        let doc = xml(body);
        assert_eq!(texts(&doc), ["Click here", "", "Date: Pick"]);
        // Both paragraphs of the first control: its flag is removed once.
        let changed =
            edit_xml(&doc, &[edit(0, "Click here", "Mari"), edit(1, "", "Tamm")]).unwrap();
        assert_eq!(changed.matches("showingPlcHdr").count(), 2, "{changed}");
        assert!(changed.contains(r#"<w:sdtPr><w:alias w:val="Name"/></w:sdtPr>"#));
        assert_eq!(texts(&changed), ["Mari", "Tamm", "Date: Pick"]);
        // Text outside the inline control leaves its placeholder alone.
        let changed = edit_xml(&doc, &[edit(2, "Date: Pick", "Day: Pick")]).unwrap();
        assert_eq!(changed.matches("showingPlcHdr").count(), 3);
        let changed = edit_xml(&doc, &[edit(2, "Date: Pick", "Date: 1.5.")]).unwrap();
        assert!(changed.contains("<w:sdtPr><w:date/></w:sdtPr>"), "{changed}");
        assert_eq!(texts(&changed), ["Click here", "", "Date: 1.5."]);
    }
}
