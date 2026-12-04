//! Plain paragraph text of a Word document's main body, for the read-only view the Word editor
//! shows when its engine cannot open a file. Editing and saving happen in the frontend engine
//! (@docx-editor.dev/core), which writes the whole package back itself.
//!
//! One entry per WordprocessingML paragraph beneath the body, in document order, including
//! empty paragraphs, table cells and nested text-box paragraphs. Each run contributes to its
//! nearest enclosing paragraph. Tracked deletions and markup-compatibility fallbacks are left
//! out, so the text reads as the document currently shows.
use crate::{error::CmdResult, fs_ops::io::MAX_BINARY_READ};
use anyhow::{Context, Result, ensure};
use quick_xml::{NsReader, events::Event, name::ResolveResult};
use std::{fs::File, io::Read};
use zip::ZipArchive;

const PART: &str = "word/document.xml";

fn compatibility(ns: &ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(n)
        if n.as_ref() == b"http://schemas.openxmlformats.org/markup-compatibility/2006")
}

fn word(ns: &ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(n) if matches!(n.as_ref(),
        b"http://schemas.openxmlformats.org/wordprocessingml/2006/main" |
        b"http://purl.oclc.org/ooxml/wordprocessingml/main"))
}

#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Document,
    Body,
    Paragraph,
    Run,
    Text,
    Skip,
    Other,
}

fn paragraphs(xml: &str) -> Result<Vec<String>> {
    let mut reader = NsReader::from_str(xml);
    let mut result = Vec::<String>::new();
    let mut frames = Vec::<Frame>::new();
    // indices into `result` of the open paragraphs (text boxes nest them)
    let mut active = Vec::<usize>::new();
    let mut skip = 0usize;
    loop {
        let (ns, event) = reader.read_resolved_event()?;
        let opening = matches!(event, Event::Start(_));
        let frame = match &event {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.local_name();
                let in_body = frames.contains(&Frame::Body);
                match (word(&ns), compatibility(&ns), name.as_ref()) {
                    (true, _, b"document") if frames.is_empty() => Frame::Document,
                    (true, _, b"body") if frames.last() == Some(&Frame::Document) => Frame::Body,
                    (true, _, b"p") if in_body => {
                        result.push(String::new());
                        active.push(result.len() - 1);
                        Frame::Paragraph
                    }
                    (true, _, b"r") if !active.is_empty() => Frame::Run,
                    (true, _, b"del" | b"moveFrom") => Frame::Skip,
                    (_, true, b"Fallback") => Frame::Skip,
                    (true, _, b"t") if frames.last() == Some(&Frame::Run) => Frame::Text,
                    (true, _, b"tab" | b"br" | b"cr") if skip == 0 && frames.last() == Some(&Frame::Run) => {
                        if let Some(&i) = active.last() {
                            result[i].push(if name.as_ref() == b"tab" { '\t' } else { '\n' });
                        }
                        Frame::Other
                    }
                    _ => Frame::Other,
                }
            }
            Event::Text(t) => {
                if skip == 0 && frames.last() == Some(&Frame::Text) {
                    if let Some(&i) = active.last() {
                        result[i].push_str(&t.xml10_content()?);
                    }
                }
                continue;
            }
            Event::CData(t) => {
                if skip == 0 && frames.last() == Some(&Frame::Text) {
                    if let Some(&i) = active.last() {
                        result[i].push_str(&t.xml10_content()?);
                    }
                }
                continue;
            }
            Event::GeneralRef(r) => {
                if skip == 0 && frames.last() == Some(&Frame::Text) {
                    if let Some(&i) = active.last() {
                        result[i].push_str(&quick_xml::escape::unescape(&format!("&{};", r.decode()?))?);
                    }
                }
                continue;
            }
            Event::End(_) => {
                match frames.pop().context("Could not read the document.")? {
                    Frame::Paragraph => {
                        active.pop();
                    }
                    Frame::Skip => skip -= 1,
                    _ => (),
                }
                continue;
            }
            Event::Eof => {
                ensure!(frames.is_empty(), "Could not read the document.");
                return Ok(result);
            }
            _ => continue,
        };
        if opening {
            if frame == Frame::Skip {
                skip += 1;
            }
            frames.push(frame);
        } else if frame == Frame::Paragraph {
            // <w:p/>: an empty paragraph
            active.pop();
        }
    }
}

fn document(archive: &mut ZipArchive<File>) -> Result<String> {
    let mut part = archive
        .by_name(PART)
        .context("Could not find the text of this Word document.")?;
    ensure!(part.size() <= MAX_BINARY_READ, "This document is too large to open here.");
    let mut xml = String::new();
    part.read_to_string(&mut xml)
        .context("Could not read the text of this Word document.")?;
    Ok(xml)
}

#[tauri::command(async)]
pub fn read_docx_paragraphs(path: String) -> CmdResult<Vec<String>> {
    let mut archive = ZipArchive::new(File::open(path)?).context("Could not open this Word document.")?;
    Ok(paragraphs(&document(&mut archive)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, path::PathBuf};
    use zip::{ZipWriter, write::SimpleFileOptions};

    const BODY: &str = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>õun&#38;OLD</w:t></w:r><w:bookmarkStart w:id="1" w:name="keep"/><w:r><w:rPr><w:i/></w:rPr><w:t>TEXT lõpp</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p><w:tbl><w:tr><w:tc><w:p><w:hyperlink r:id="link"><w:r><w:t>veeb</w:t></w:r></w:hyperlink></w:p><w:p/></w:tc></w:tr></w:tbl><w:p><w:r><w:t>x</w:t><w:tab/><w:t>y</w:t><w:br/><w:t>z</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="header"/></w:sectPr>"#;
    const MC: &str = r#" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#;

    fn xml(body: &str) -> String {
        format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
        )
    }

    struct Doc(PathBuf);
    impl Drop for Doc {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn reads_body_paragraphs_from_a_docx_file() {
        let path = std::env::temp_dir().join(format!("{}.docx", uuid::Uuid::new_v4()));
        let doc = Doc(path.clone());
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for (name, data) in [
            (PART, xml(BODY)),
            (
                "word/header1.xml",
                r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>päis</w:t></w:r></w:p></w:hdr>"#.into(),
            ),
        ] {
            writer
                .start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated))
                .unwrap();
            writer.write_all(data.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        let read = read_docx_paragraphs(doc.0.to_str().unwrap().into()).unwrap();
        assert_eq!(read, ["õun&OLDTEXT lõpp", "veeb", "", "x\ty\nz"]);
    }

    #[test]
    fn nested_paragraphs_prefixes_deletions_and_alternate_content() {
        let nested = xml(r#"<w:p><w:r><w:t>ää</w:t><w:drawing><w:txbxContent><w:p><w:r><w:t>inner</w:t></w:r></w:p></w:txbxContent></w:drawing><w:t>😀</w:t></w:r></w:p><w:p><w:r><w:rPr><w:i/></w:rPr></w:r></w:p>"#)
            .replace("w:", "x:")
            .replace("xmlns:w=", "xmlns:x=");
        assert_eq!(paragraphs(&nested).unwrap(), ["ää😀", "inner", ""]);
        let tracked = xml(r#"<w:p><w:r><w:t>kept </w:t></w:r><w:del w:id="1" w:author="a"><w:r><w:delText>gone</w:delText><w:tab/></w:r></w:del><w:ins w:id="2" w:author="a"><w:r><w:t>new</w:t></w:r></w:ins></w:p>"#);
        assert_eq!(paragraphs(&tracked).unwrap(), ["kept new"]);
        let alternate = xml(&format!(
            r#"<w:p><mc:AlternateContent{MC}><mc:Choice Requires="w14"><w:r><w:t>X</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>Y</w:t></w:r></mc:Fallback></mc:AlternateContent><w:r><w:t> item</w:t></w:r></w:p>"#
        ));
        assert_eq!(paragraphs(&alternate).unwrap(), ["X item"]);
    }

    #[test]
    fn broken_xml_is_an_error() {
        assert!(paragraphs(&xml("<w:p><w:r>")).is_err());
    }
}
