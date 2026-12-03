use crate::{
    error::CmdResult,
    fs_ops::{
        FILE_CHANGES, extension,
        io::{atomic_write, check_expected_mtime, mtime},
    },
    state::AppState,
    versions,
};
use anyhow::{Context, Result, ensure};
use quick_xml::{NsReader, events::Event, name::ResolveResult};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    ops::Range,
    path::Path,
    sync::Arc,
};
use tauri::State;
use zip::{ZipArchive, ZipWriter};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideEdit {
    pub slide: usize,
    pub old_text: String,
    pub new_text: String,
}

// The visible text and its source locations are kept separately. Patches can then
// leave tags, formatting, comments and even the original spelling of entities intact.
#[derive(Default)]
struct Paragraph {
    text: String,
    pieces: Vec<Piece>,
}

struct Piece {
    visible: Range<usize>,
    source: Range<usize>,
    cdata: bool,
}

impl Paragraph {
    fn push(&mut self, text: &str, source: Range<usize>, cdata: bool) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.pieces.push(Piece {
            visible: start..self.text.len(),
            source,
            cdata,
        });
    }

    fn literal(&mut self, raw: &str, mut pos: usize, cdata: bool) {
        // Match the line-ending normalization used by the slide reader's xml_content().
        let mut rest = raw;
        while let Some(i) = rest.find(['\r', '\u{85}', '\u{2028}']) {
            self.push(&rest[..i], pos..pos + i, cdata);
            pos += i;
            rest = &rest[i..];
            let newline = if rest.starts_with("\r\n") {
                2
            } else if rest.starts_with("\r\u{85}") {
                3
            } else {
                rest.chars().next().unwrap().len_utf8()
            };
            self.push("\n", pos..pos + newline, cdata);
            pos += newline;
            rest = &rest[newline..];
        }
        self.push(rest, pos..pos + rest.len(), cdata);
    }
}

fn paragraphs(xml: &str) -> Result<Vec<Paragraph>> {
    let mut reader = NsReader::from_str(xml);
    let mut result = Vec::new();
    let mut paragraph = None::<Paragraph>;
    let mut in_text = false;
    loop {
        let start = reader.buffer_position() as usize;
        let (ns, event) = reader.read_resolved_event()?;
        let drawing = match ns {
            ResolveResult::Bound(ns) => matches!(
                ns.as_ref(),
                b"http://schemas.openxmlformats.org/drawingml/2006/main"
                    | b"http://purl.oclc.org/ooxml/drawingml/main"
            ),
            // Also accept the conventional prefix in the reader's minimal fixtures.
            ResolveResult::Unknown(prefix) => prefix == b"a",
            ResolveResult::Unbound => false,
        };
        let end = reader.buffer_position() as usize;
        match event {
            Event::Start(e) if drawing && e.local_name().as_ref() == b"p" => {
                paragraph = Some(Paragraph::default());
            }
            Event::Start(e) if drawing && e.local_name().as_ref() == b"t" => in_text = true,
            Event::End(e) if drawing && e.local_name().as_ref() == b"t" => in_text = false,
            Event::End(e) if drawing && e.local_name().as_ref() == b"p" => {
                if let Some(p) = paragraph.take() {
                    result.push(p);
                }
            }
            Event::Text(_) if in_text => {
                if let Some(p) = &mut paragraph {
                    p.literal(&xml[start..end], start, false);
                }
            }
            Event::CData(_) if in_text => {
                if let Some(p) = &mut paragraph {
                    p.literal(&xml[start + 9..end - 3], start + 9, true);
                }
            }
            Event::GeneralRef(entity) if in_text => {
                if let Some(p) = &mut paragraph {
                    let value = if let Some(ch) = entity.resolve_char_ref()? {
                        ch.to_string()
                    } else {
                        quick_xml::escape::resolve_xml_entity(&entity.decode()?)
                            .context("This slide contains a character that could not be read.")?
                            .to_owned()
                    };
                    p.push(&value, start..end, false);
                }
            }
            Event::Eof => return Ok(result),
            _ => {}
        }
    }
}

fn edit_xml(xml: &str, edits: &[&SlideEdit]) -> Result<String> {
    let paragraphs = paragraphs(xml)?;
    let mut patches = Vec::new();
    for edit in edits {
        let slide = edit.slide;
        ensure!(
            !edit.old_text.is_empty(),
            "Choose some existing text on slide {slide}."
        );
        ensure!(edit.new_text.chars().all(|c| matches!(c, '\t' | '\r' | '\n' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')),
            "The new text on slide {slide} contains a character PowerPoint cannot save.");
        let mut found = None;
        for paragraph in &paragraphs {
            if let Some(start) = paragraph.text.find(&edit.old_text) {
                // Step just one character to count overlapping occurrences too.
                let next = start + edit.old_text.chars().next().unwrap().len_utf8();
                ensure!(
                    found.is_none() && !paragraph.text[next..].contains(&edit.old_text),
                    "This text appears more than once on slide {slide}. Edit it in PowerPoint to choose the right place."
                );
                found = Some((paragraph, start..start + edit.old_text.len()));
            }
        }
        let (paragraph, range) = found.with_context(|| format!(
            "Could not find the original text on slide {slide}. Reload the presentation and try again."
        ))?;
        let mut replacement = edit.new_text.as_str();
        for piece in &paragraph.pieces {
            let from = range.start.max(piece.visible.start);
            let to = range.end.min(piece.visible.end);
            if from >= to {
                continue;
            }
            let source = if piece.visible.len() == piece.source.len() {
                piece.source.start + (from - piece.visible.start)
                    ..piece.source.start + (to - piece.visible.start)
            } else {
                // An entity or a normalized line ending represents a single character.
                piece.source.clone()
            };
            let escaped = quick_xml::escape::partial_escape(replacement)
                .replace('\r', "&#13;")
                .replace('\u{85}', "&#133;")
                .replace('\u{2028}', "&#8232;");
            let bytes = if piece.cdata {
                format!("]]>{escaped}<![CDATA[")
            } else {
                escaped
            };
            patches.push((source, bytes));
            replacement = "";
        }
    }
    patches.sort_unstable_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(xml.len());
    let mut offset = 0;
    for (range, bytes) in patches {
        ensure!(
            range.start >= offset,
            "Two edits change the same text on this slide. Save them separately."
        );
        append_fragment(&mut out, &xml[offset..range.start]);
        append_fragment(&mut out, &bytes);
        offset = range.end;
    }
    append_fragment(&mut out, &xml[offset..]);
    Ok(out)
}

// Two individually valid text fragments can meet at a splice to form ']]>',
// which XML forbids in character data. Escape just the newly adjacent '>'.
fn append_fragment(out: &mut String, fragment: &str) {
    if out.ends_with("]]") && fragment.starts_with('>') {
        out.push_str("&gt;");
        out.push_str(&fragment[1..]);
    } else if out.ends_with(']') && fragment.starts_with("]>") {
        out.push_str("]&gt;");
        out.push_str(&fragment[2..]);
    } else {
        out.push_str(fragment);
    }
}

fn save_slides(
    path: &Path,
    edits: &[SlideEdit],
    expected_mtime: Option<i64>,
    snapshot: impl FnOnce() -> Result<()>,
) -> Result<i64> {
    check_expected_mtime(path, expected_mtime)?;
    ensure!(
        extension(path) == "pptx",
        "To edit the text, save a copy as a PowerPoint presentation (.pptx)."
    );
    if edits.is_empty() {
        return Ok(mtime(&path.metadata()?));
    }
    let mut archive =
        ZipArchive::new(File::open(path)?).context("Could not open this presentation.")?;
    let order = super::slide_order(&mut archive)?;
    let mut by_part = HashMap::<usize, Vec<&SlideEdit>>::new();
    for edit in edits {
        let part = edit
            .slide
            .checked_sub(1)
            .and_then(|i| order.get(i))
            .and_then(|name| archive.index_for_name(name))
            .with_context(|| {
                format!("Could not find slide {} in this presentation.", edit.slide)
            })?;
        by_part.entry(part).or_default().push(edit);
    }

    atomic_write(path, move |out| {
        let mut writer = ZipWriter::new(out);
        writer.set_raw_comment(archive.comment().into());
        writer.set_raw_zip64_comment(archive.zip64_comment().map(Into::into));
        for i in 0..archive.len() {
            if let Some(edits) = by_part.get(&i) {
                let mut entry = archive.by_index(i)?;
                let mut xml = String::new();
                entry
                    .read_to_string(&mut xml)
                    .context("Could not read the text on this slide.")?;
                let changed = edit_xml(&xml, edits)?;
                writer.start_file(entry.name(), entry.options())?;
                writer.write_all(changed.as_bytes())?;
            } else {
                writer.raw_copy_file(archive.by_index_raw(i)?)?;
            }
        }
        writer.finish()?;
        drop(archive);
        // All edits have succeeded in the temporary file. Save the original
        // before atomic_write replaces it, checking again after the archive copy.
        check_expected_mtime(path, expected_mtime)?;
        snapshot()?;
        check_expected_mtime(path, expected_mtime)
    })
}

#[tauri::command(async)]
pub fn write_slide_text(
    state: State<'_, Arc<AppState>>,
    path: String,
    edits: Vec<SlideEdit>,
    expected_mtime: Option<i64>,
) -> CmdResult<i64> {
    let path = Path::new(&path);
    let _guard = FILE_CHANGES.lock();
    Ok(save_slides(path, &edits, expected_mtime, || {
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

    const SLIDE: &str = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="1" name="Title"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr b="1"/><a:t>A&#38;B first</a:t></a:r><!--keep--><a:r><a:rPr i="1"/><a:t> second!</a:t></a:r></a:p><a:p><a:r><a:t>again</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
    const TARGET: &str = "ppt/slides/slide1.xml";

    struct Deck(PathBuf);
    impl Drop for Deck {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn deck() -> Deck {
        let path = std::env::temp_dir().join(format!("{}.pptx", uuid::Uuid::new_v4()));
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for (name, data) in [
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/><Override PartName="/ppt/slides/slide2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="doc" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#,
            ),
            (
                "ppt/presentation.xml",
                r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="second"/><p:sldId id="257" r:id="first"/></p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="first" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="second" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#,
            ),
            (TARGET, SLIDE),
            ("ppt/slides/slide2.xml", SLIDE),
        ] {
            writer
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data.as_bytes()).unwrap();
        }
        writer.set_comment("Deck comment");
        writer.finish().unwrap();
        Deck(path)
    }

    fn compressed_parts(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut parts = BTreeMap::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index_raw(i).unwrap();
            let mut bytes = vec![];
            entry.read_to_end(&mut bytes).unwrap();
            parts.insert(entry.name().to_owned(), bytes);
        }
        parts
    }

    fn edit(old: &str, new: &str) -> SlideEdit {
        SlideEdit {
            slide: 2,
            old_text: old.into(),
            new_text: new.into(),
        }
    }

    fn check_save(edits: &[SlideEdit], expected_xml: &str, expected_text: &str) {
        let Deck(ref path) = deck();
        let mut before = compressed_parts(path);
        let original = fs::read(path).unwrap();
        let mut snapped = false;
        let saved = save_slides(path, edits, Some(mtime(&path.metadata().unwrap())), || {
            assert_eq!(fs::read(path)?, original);
            snapped = true;
            Ok(())
        })
        .unwrap();
        assert!(snapped);
        assert_eq!(saved, mtime(&path.metadata().unwrap()));
        let mut after = compressed_parts(path);
        assert_ne!(before.remove(TARGET), after.remove(TARGET));
        assert_eq!(before, after);
        let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
        assert_eq!(archive.comment(), b"Deck comment");
        let mut xml = String::new();
        archive
            .by_name(TARGET)
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert_eq!(xml, expected_xml);
        let slides = super::super::read_slides(path.to_string_lossy().into()).unwrap();
        assert_eq!(slides[0].text, "A&B first second!\nagain");
        assert_eq!(slides[1].text, expected_text);
        assert_eq!(slides[1].title, expected_text);
    }

    #[test]
    fn edits_within_one_run_keep_styles_and_untouched_compressed_parts() {
        check_save(
            &[edit("first", "üks <&>")],
            &SLIDE.replace("first", "üks &lt;&amp;&gt;"),
            "A&B üks <&> second!\nagain",
        );
    }

    #[test]
    fn edits_across_runs_keep_both_styles_and_the_last_runs_suffix() {
        check_save(
            &[edit("first sec", "uus")],
            &SLIDE.replace("first", "uus").replace(" second!", "ond!"),
            "A&B uusond!\nagain",
        );
    }

    #[test]
    fn batch_matches_original_text_even_when_swapping_words() {
        check_save(
            &[edit("first", "again"), edit("again", "first")],
            &SLIDE
                .replace("first</a:t>", "again</a:t>")
                .replace(">again<", ">first<"),
            "A&B again second!\nfirst",
        );
    }

    #[test]
    fn invalid_or_conflicting_edits_leave_original_file_intact() {
        let Deck(ref path) = deck();
        let original = fs::read(path).unwrap();
        for (old, message) in [
            ("missing", "Could not find"),
            ("second!again", "Could not find"),
            ("i", "more than once"),
        ] {
            let err = save_slides(
                path,
                &[edit("first", "changed"), edit(old, "x")],
                None,
                || panic!("invalid edit was snapshotted"),
            )
            .unwrap_err();
            assert!(err.to_string().contains(message), "{err}");
            assert_eq!(fs::read(path).unwrap(), original);
        }
        let stale = mtime(&path.metadata().unwrap()) - 1001;
        let err = save_slides(path, &[edit("first", "x")], Some(stale), || panic!()).unwrap_err();
        assert!(err.to_string().starts_with("CONFLICT:"));
        assert_eq!(fs::read(path).unwrap(), original);
    }

    #[test]
    fn adjacent_edits_escape_new_xml_delimiters_and_preserve_line_endings() {
        let xml = "<a:p><a:t>one two>\r\n&amp; end</a:t></a:p>";
        let changed = edit_xml(xml, &[&edit("one", "]"), &edit(" two", "]")]).unwrap();
        assert_eq!(changed, "<a:p><a:t>]]&gt;\r\n&amp; end</a:t></a:p>");
        assert_eq!(paragraphs(&changed).unwrap()[0].text, "]]>\n& end");
    }

    #[test]
    fn literal_entities_cdata_and_overlapping_matches() {
        let xml = r#"<d:p xmlns:d="http://purl.oclc.org/ooxml/drawingml/main"><d:r><d:t>aaa&#x26;<![CDATA[õ]]></d:t></d:r></d:p>"#;
        assert!(
            edit_xml(xml, &[&edit("aa", "x")])
                .unwrap_err()
                .to_string()
                .contains("more than once")
        );
        let changed = edit_xml(xml, &[&edit("&õ", "]]><&")]).unwrap();
        assert_eq!(paragraphs(&changed).unwrap()[0].text, "aaa]]><&");
    }
}
