use super::*;
use serde_json::json;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn archive(parts: &[(&str, &str)]) -> Cursor<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for &(path, body) in parts {
        zip.start_file(path, SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    let mut bytes = zip.finish().unwrap();
    bytes.set_position(0);
    bytes
}

#[test]
fn docx_reads_title_runs_breaks_headers_footers_and_table_cells() {
    let bytes = archive(&[
        (
            "docProps/core.xml",
            "<cp:coreProperties><dc:title>A &amp; B</dc:title></cp:coreProperties>",
        ),
        (
            "word/header2.xml",
            "<w:hdr><w:p><w:r><w:t>Header</w:t></w:r></w:p></w:hdr>",
        ),
        (
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>Tere</w:t></w:r><w:r><w:t>, õde!</w:t><w:tab/><w:t>A</w:t><w:br/><w:t>B</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Count</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>Desk</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>",
        ),
        (
            "word/footer1.xml",
            "<w:ftr><w:p><w:r><w:t>Footer</w:t></w:r></w:p></w:ftr>",
        ),
    ]);
    let doc = office_xml::extract(bytes, "docx").unwrap();
    assert_eq!(doc.title.as_deref(), Some("A & B"));
    let body = &doc.segments[0].text;
    assert!(body.starts_with("Header") && body.ends_with("Footer"));
    assert!(
        body.contains("Tere, õde!\tA\nB\nItem\tCount\nDesk\t2"),
        "{body}"
    );
    assert_eq!(doc.segments[0].locator, Some(json!({"chunk":1})));
}

#[test]
fn workbook_repeats_headers_and_keeps_real_row_numbers() {
    let mut sheet = String::from(
        "<worksheet><sheetData><row r='4'><c r='A4' t='inlineStr'><is><t>Name</t></is></c><c r='C4' t='inlineStr'><is><t>Total</t></is></c></row>",
    );
    for r in 5..44 {
        sheet.push_str(&format!("<row r='{r}'><c r='C{r}'><v>{r}</v></c></row>"));
    }
    sheet.push_str("<row r='1048576'><c r='C1048576'><v>99</v></c></row></sheetData></worksheet>");
    let bytes = archive(&[
        (
            "xl/workbook.xml",
            "<workbook xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'><sheets><sheet name='Q1' sheetId='1' r:id='r1'/></sheets></workbook>",
        ),
        (
            "xl/_rels/workbook.xml.rels",
            "<Relationships><Relationship Id='r1' Target='worksheets/sheet1.xml'/></Relationships>",
        ),
        ("xl/worksheets/sheet1.xml", &sheet),
    ]);
    let book = calamine::open_workbook_auto_from_rs(bytes).unwrap();
    let chunks = sheets::workbook(book).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].locator, Some(json!({"sheet":"Q1", "row":4})));
    assert_eq!(chunks[0].text.lines().count(), 40);
    assert_eq!(
        chunks[1].locator,
        Some(json!({"sheet":"Q1", "row":1048576}))
    );
    assert_eq!(chunks[1].text, "Name\t\tTotal\n\t\t99");
}

#[test]
fn pptx_orders_slides_and_resolves_notes_relationships() {
    let zip = archive(&[
        (
            "ppt/slides/slide10.xml",
            "<a:p><a:r><a:t>Tenth</a:t></a:r></a:p>",
        ),
        (
            "ppt/slides/slide2.xml",
            "<a:p><a:r><a:t>Second</a:t></a:r></a:p>",
        ),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            "<Relationships><Relationship Type='test/notesSlide' Target='../notesSlides/notesSlide8.xml'/></Relationships>",
        ),
        (
            "ppt/notesSlides/notesSlide8.xml",
            "<a:p><a:r><a:t>Speaker notes</a:t></a:r></a:p>",
        ),
    ]);
    let slides = office_xml::extract(zip, "pptx").unwrap().segments;
    assert_eq!(slides.len(), 2);
    assert_eq!(slides[0].locator, Some(json!({"slide":2})));
    assert_eq!(slides[0].text, "Second\n\nSpeaker notes");
    assert_eq!(slides[1].text, "Tenth");
}

#[test]
fn opendocument_reads_nested_spans_and_slide_notes() {
    let zip = archive(&[(
        "content.xml",
        "<office:text><text:h>Title</text:h><text:p>One<text:s/><text:span>two</text:span><text:tab/>three</text:p></office:text>",
    )]);
    assert_eq!(
        office_xml::extract(zip, "odt").unwrap().segments[0].text,
        "Title\nOne two\tthree"
    );
    let zip = archive(&[(
        "content.xml",
        "<office:presentation><draw:page><text:p>Slide</text:p><presentation:notes><text:p>Comment</text:p></presentation:notes></draw:page><draw:page/></office:presentation>",
    )]);
    let slides = office_xml::extract(zip, "odp").unwrap().segments;
    assert_eq!(slides[0].text, "Slide\nComment");
    assert_eq!(slides[1].locator, Some(json!({"slide":2})));
    assert!(slides[1].text.is_empty());
}

#[test]
fn chunking_normalizes_spacing_and_handles_unicode_overlap_and_long_words() {
    assert_eq!(
        chunk_text(" \u{a0}A\t  B\r\n \n\n\nC ", 20, 2),
        ["A B\n\nC"]
    );
    assert_eq!(
        chunk_text("üks kaks kolm neli viis", 14, 7),
        ["üks kaks kolm", "kolm neli", "neli viis"]
    );
    assert_eq!(chunk_text("õõõõõõõ", 3, 10), ["õõõ", "õõõ", "õ"]);
    assert!(chunk_text("x", 0, 0).is_empty());
    assert_eq!(chunk_text(&"x".repeat(5100), 1, 0).len(), MAX_SEGMENTS);
}

#[test]
fn prose_requires_both_letter_density_and_four_words() {
    assert!(has_prose("a b c õ 1234567890123456"));
    assert!(!has_prose("a b c õ 12345678901234567"));
    assert!(!has_prose("three whole words"));
    assert!(!has_prose("123 456 789 000"));
}

#[test]
fn reads_utf_boms_baltic_text_and_rtf_groups() {
    assert_eq!(text::decode(b"\xef\xbb\xbfTere"), "Tere");
    assert_eq!(text::decode(&[0xff, 0xfe, 0xf5, 0]), "õ");
    assert_eq!(text::decode(&[0xfe, 0xff, 0, 0xf5]), "õ");
    assert_eq!(text::decode(&[0xde]), "Ž");
    let rtf = br"{\rtf1\ansi\ansicpg1257{\fonttbl hidden}{\*\other hidden}Tere \'de\par{\ansicpg1252\'8c} \uc1\u245\'f5 \u-10179?\u-8704?\tab\{x\}}";
    assert_eq!(rtf::strip(rtf), "Tere Ž\nŒ õ 😀\t{x}");
}

#[test]
fn strips_markup_and_preserves_inline_words_and_entities() {
    let html = "<html><head><style>.x {}</style></head><body><p>Of<b>fice</b>&nbsp;work &amp; notes</p><script>1<2</script><br>Done</body></html>";
    let html = chunk_text(&markup::strip(html, true).unwrap(), 80, 0);
    assert_eq!(html, ["Office work & notes\n\nDone"]);
    let xml = markup::strip(
        "<doc><item>One</item><item><![CDATA[A<B]]></item></doc>",
        false,
    )
    .unwrap();
    assert_eq!(xml.split_whitespace().collect::<Vec<_>>(), ["One", "A<B"]);
}

#[test]
fn public_extractor_keeps_physical_pdf_pages_and_uses_file_stem() {
    use pdf_extract::{Document, Object, Stream, dictionary};

    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
    );
    let mut kids = Vec::new();
    for label in ["First", "", "Third"] {
        let data = format!("BT /F1 12 Tf 35 40 Td ({label}) Tj ET").into_bytes();
        let contents = pdf.add_object(Stream::new(dictionary! {}, data));
        let page = pdf.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => contents,
        });
        kids.push(Object::Reference(page));
    }
    pdf.objects.insert(
        pages,
        dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => 3,
            "MediaBox" => vec![0.into(),0.into(),200.into(),200.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", root);
    let stem = format!("officebuddy-{}", uuid::Uuid::new_v4());
    let path = std::env::temp_dir().join(format!("{stem}.PDF"));
    pdf.save(&path).unwrap();
    let result = extract(&path);
    std::fs::remove_file(path).unwrap();
    let doc = result.unwrap();
    assert_eq!(doc.title.as_deref(), Some(stem.as_str()));
    assert_eq!(doc.segments.len(), 3);
    for (i, label) in ["First", "", "Third"].iter().enumerate() {
        assert_eq!(doc.segments[i].text, *label);
        assert_eq!(doc.segments[i].locator, Some(json!({"page":i+1})));
    }
}

#[test]
fn public_extractor_rejects_files_over_each_size_limit() {
    for (ext, limit) in [("txt", 50), ("pdf", 200)] {
        let path = std::env::temp_dir().join(format!("officebuddy-{}.{ext}", uuid::Uuid::new_v4()));
        std::fs::File::create_new(&path)
            .unwrap()
            .set_len(limit * MIB + 1)
            .unwrap();
        let result = extract(&path);
        std::fs::remove_file(path).unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains(&format!("{limit} MB"))
        );
    }
}
