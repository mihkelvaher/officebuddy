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
    // Text offsets of a:br elements. The reader shows them as line breaks.
    breaks: Vec<usize>,
}

struct Piece {
    visible: Range<usize>,
    source: Range<usize>,
    cdata: bool,
}

impl Paragraph {
    /// Lines as the slide reader shows them: split at a:br and at line feeds in the text.
    fn lines(&self) -> Vec<Range<usize>> {
        let mut cuts: Vec<(usize, usize)> = self.breaks.iter().map(|&at| (at, at)).collect();
        cuts.extend(self.text.match_indices('\n').map(|(at, _)| (at, at + 1)));
        cuts.sort_unstable();
        let mut start = 0;
        let mut lines = Vec::with_capacity(cuts.len() + 1);
        for (at, next) in cuts {
            lines.push(start..at);
            start = next;
        }
        lines.push(start..self.text.len());
        lines
    }

    /// Source offset for an insertion at visible offset `at` inside `line` (right-biased, but
    /// never past the end of the line into text after a line break).
    fn insertion(&self, line: &Range<usize>, at: usize) -> Option<(usize, bool)> {
        let piece = self.pieces.iter().find(|p| {
            if at < line.end {
                p.visible.start <= at && at < p.visible.end
            } else {
                p.visible.start < at && at <= p.visible.end
            }
        })?;
        let source = if piece.visible.len() == piece.source.len() {
            piece.source.start + (at - piece.visible.start)
        } else if at == piece.visible.start {
            piece.source.start
        } else {
            piece.source.end
        };
        Some((source, piece.cdata))
    }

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
            Event::Start(e) | Event::Empty(e) if drawing && e.local_name().as_ref() == b"br" => {
                if let Some(p) = &mut paragraph {
                    p.breaks.push(p.text.len());
                }
            }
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

// Byte offsets on scalar boundaries.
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

fn escape(text: &str, cdata: bool) -> String {
    let escaped = quick_xml::escape::partial_escape(text)
        .replace('\r', "&#13;")
        .replace('\u{85}', "&#133;")
        .replace('\u{2028}', "&#8232;");
    if cdata {
        format!("]]>{escaped}<![CDATA[")
    } else {
        escaped
    }
}

// Each edit names one whole line as the slide viewer shows it. Only a line that appears
// exactly once, both here and in the reader's text, is changed; a substring search could
// otherwise change a line elsewhere when the shown line is not editable here (e.g. math).
fn edit_xml(xml: &str, edits: &[&SlideEdit]) -> Result<String> {
    let paragraphs = paragraphs(xml)?;
    let (_, shown) = super::slide_text(xml.as_bytes(), false)?;
    let mut patches = Vec::new();
    for edit in edits {
        let slide = edit.slide;
        ensure!(
            !edit.old_text.is_empty(),
            "Choose some existing text on slide {slide}."
        );
        ensure!(edit.new_text.chars().all(|c| matches!(c, '\t' | '\u{20}'..='\u{84}' | '\u{86}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}') && c != '\u{2028}'),
            "The new text on slide {slide} contains a line break or a character PowerPoint cannot save. Edit line breaks in PowerPoint.");
        let found: Vec<_> = paragraphs
            .iter()
            .flat_map(|p| p.lines().into_iter().map(move |line| (p, line)))
            .filter(|(p, line)| p.text[line.clone()] == edit.old_text)
            .collect();
        let visible = shown.split('\n').filter(|l| *l == edit.old_text).count();
        ensure!(
            found.len() <= 1 && visible <= 1,
            "This text appears more than once on slide {slide}. Edit it in PowerPoint to choose the right place."
        );
        let [(paragraph, line)] = <[_; 1]>::try_from(found).ok().filter(|_| visible == 1).with_context(|| format!(
            "Could not find the original text on slide {slide}. Reload the presentation and try again."
        ))?;
        let (change, middle) = difference(&edit.old_text, &edit.new_text);
        let range = line.start + change.start..line.start + change.end;
        let replacement = &edit.new_text[middle];
        if range.is_empty() {
            let (at, cdata) = paragraph
                .insertion(&line, range.start)
                .context("Could not find the original text on this slide.")?;
            patches.push((at..at, escape(replacement, cdata)));
            continue;
        }
        let mut replacement = replacement;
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
            patches.push((source, escape(replacement, piece.cdata)));
            replacement = "";
        }
    }
    patches.sort_unstable_by_key(|(range, _)| (range.start, range.end));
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
            &[edit("A&B first second!", "A&B üks <&> second!")],
            &SLIDE.replace("first", "üks &lt;&amp;&gt;"),
            "A&B üks <&> second!\nagain",
        );
    }

    #[test]
    fn edits_across_runs_keep_both_styles_and_the_last_runs_suffix() {
        check_save(
            &[edit("A&B first second!", "A&B uusond!")],
            &SLIDE.replace("first", "uus").replace(" second!", "ond!"),
            "A&B uusond!\nagain",
        );
    }

    #[test]
    fn batch_matches_original_text_even_when_swapping_words() {
        check_save(
            &[
                edit("A&B first second!", "A&B again second!"),
                edit("again", "first"),
            ],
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
            // Part of a line is not a line.
            ("first", "Could not find"),
            ("again\n", "Could not find"),
        ] {
            let err = save_slides(
                path,
                &[edit("again", "changed"), edit(old, "x")],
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
        let changed = edit_xml(xml, &[&edit("one two>", "]]>")]).unwrap();
        assert_eq!(changed, "<a:p><a:t>]]&gt;\r\n&amp; end</a:t></a:p>");
        assert_eq!(paragraphs(&changed).unwrap()[0].text, "]]>\n& end");
    }

    #[test]
    fn literal_entities_and_cdata() {
        let xml = r#"<d:p xmlns:d="http://purl.oclc.org/ooxml/drawingml/main"><d:r><d:t>aaa&#x26;<![CDATA[õ]]></d:t></d:r></d:p>"#;
        let changed = edit_xml(xml, &[&edit("aaa&õ", "aaa]]><&")]).unwrap();
        assert_eq!(paragraphs(&changed).unwrap()[0].text, "aaa]]><&");
    }

    fn lines_of(xml: &str) -> Vec<String> {
        paragraphs(xml)
            .unwrap()
            .iter()
            .flat_map(|p| p.lines().into_iter().map(|l| p.text[l].to_owned()))
            .collect()
    }

    const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math""#;

    #[test]
    fn a_shown_line_is_never_matched_inside_other_text() {
        // The reader shows the math text "x" as its own line. It is not editable here, so a
        // substring search would have changed the "x" in "next" instead.
        let xml = format!(
            r#"<p:sld {NS}><a:p><a:r><a:t>next</a:t></a:r></a:p><a:p><m:r><m:t>x</m:t></m:r></a:p></p:sld>"#
        );
        assert_eq!(super::super::slide_text(xml.as_bytes(), false).unwrap().1, "next\nx");
        let err = edit_xml(&xml, &[&edit("x", "y")]).unwrap_err().to_string();
        assert!(err.contains("Could not find"), "{err}");
        // A line repeated on the slide (e.g. in both branches of mc:AlternateContent).
        let twice = format!(
            r#"<p:sld {NS}><a:p><a:r><a:t>same</a:t></a:r></a:p><a:p><a:r><a:t>same</a:t></a:r></a:p></p:sld>"#
        );
        let err = edit_xml(&twice, &[&edit("same", "other")]).unwrap_err().to_string();
        assert!(err.contains("more than once"), "{err}");
    }

    #[test]
    fn soft_line_breaks_split_lines_and_insertions_stay_on_their_line() {
        let xml = format!(
            r#"<p:sld {NS}><a:p><a:r><a:rPr b="1"/><a:t>Hello</a:t></a:r><a:br><a:rPr/></a:br><a:r><a:rPr i="1"/><a:t>World</a:t></a:r></a:p><a:p><a:r><a:t>HelloWorld</a:t></a:r></a:p></p:sld>"#
        );
        assert_eq!(lines_of(&xml), ["Hello", "World", "HelloWorld"]);
        // Appending to the first line stays in the bold run before the break.
        let changed = edit_xml(&xml, &[&edit("Hello", "Hello!")]).unwrap();
        assert!(changed.contains(r#"<a:rPr b="1"/><a:t>Hello!</a:t></a:r><a:br>"#), "{changed}");
        // Prepending to the second line stays in the italic run after the break.
        let changed = edit_xml(&xml, &[&edit("World", "Big World")]).unwrap();
        assert!(changed.contains(r#"<a:rPr i="1"/><a:t>Big World</a:t>"#), "{changed}");
        assert_eq!(lines_of(&changed), ["Hello", "Big World", "HelloWorld"]);
        // The whole paragraph is its own line.
        let changed = edit_xml(&xml, &[&edit("HelloWorld", "Hello, World")]).unwrap();
        assert_eq!(lines_of(&changed), ["Hello", "World", "Hello, World"]);
        // A typed line break would not become a PowerPoint line break.
        let err = edit_xml(&xml, &[&edit("World", "Wor\nld")]).unwrap_err().to_string();
        assert!(err.contains("line break"), "{err}");
    }

    #[test]
    fn changing_part_of_a_line_keeps_the_other_runs_and_their_styles() {
        // The viewer sends whole lines; only the changed middle is written.
        let xml = format!(
            r#"<p:sld {NS}><a:p><a:r><a:rPr b="1"/><a:t>Bold</a:t></a:r><a:r><a:rPr i="1"/><a:t> and italic</a:t></a:r></a:p></p:sld>"#
        );
        let changed = edit_xml(&xml, &[&edit("Bold and italic", "Bold and slanted")]).unwrap();
        assert!(changed.contains(r#"<a:rPr b="1"/><a:t>Bold</a:t>"#), "{changed}");
        assert!(changed.contains(r#"<a:rPr i="1"/><a:t> and slanted</a:t>"#), "{changed}");
    }
}
