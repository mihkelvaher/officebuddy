use super::{MAX_SEGMENTS, Segment};
use anyhow::{Context, Result, anyhow};
use pdf_extract::{
    ConvertToFmt, Document, MediaBox, OutputDev, OutputError, PlainTextOutput, Transform,
};
use serde_json::json;
use std::{cell::RefCell, fmt, path::Path};

pub(super) fn extract(path: &Path) -> Result<Vec<Segment>> {
    std::panic::catch_unwind(|| {
        let mut document = Document::load(path).context("The PDF couldn’t be read.")?;
        if document.is_encrypted() {
            document.decrypt("").context("This PDF needs a password.")?;
        }
        let pages = RefCell::new(Pages::default());
        let mut output = Output {
            pages: &pages,
            text: PlainTextOutput::new(TextSink(&pages)),
        };
        let result = pdf_extract::output_doc(&document, &mut output);
        let pages = pages.into_inner();
        // Our writer stops the parser as soon as the last allowed segment is full.
        if pages.segments.len() < MAX_SEGMENTS {
            result.context("The PDF couldn’t be read.")?;
        }
        Ok(pages.segments)
    })
    .map_err(|_| anyhow!("The PDF couldn’t be read."))?
}

#[derive(Default)]
struct Pages {
    segments: Vec<Segment>,
    text: String,
    chars: usize,
    after_form_feed: bool,
}

impl Pages {
    fn finish(&mut self) -> fmt::Result {
        self.segments.push(Segment {
            text: self.text.trim_end().to_owned(),
            locator: Some(json!({"page": self.segments.len() + 1})),
        });
        self.text.clear();
        self.chars = 0;
        if self.segments.len() == MAX_SEGMENTS {
            Err(fmt::Error)
        } else {
            Ok(())
        }
    }
}

struct TextSink<'a>(&'a RefCell<Pages>);

impl ConvertToFmt for TextSink<'_> {
    type Writer = Self;
    fn convert(self) -> Self {
        self
    }
}

impl fmt::Write for TextSink<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut page = self.0.borrow_mut();
        for ch in text.chars() {
            if ch == '\x0c' {
                page.finish()?;
                page.after_form_feed = true;
            } else if page.chars < 4000 && (page.chars > 0 || !ch.is_whitespace()) {
                page.after_form_feed = false;
                page.text.push(ch);
                page.chars += 1;
            }
        }
        Ok(())
    }
}

// pdf-extract 0.9 emits layout-aware text, but does not insert form feeds at
// physical page breaks. Forward its layout events and explicitly finish each page.
struct Output<'a> {
    pages: &'a RefCell<Pages>,
    text: PlainTextOutput<TextSink<'a>>,
}

impl OutputDev for Output<'_> {
    fn begin_page(
        &mut self,
        n: u32,
        bounds: &MediaBox,
        art: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), OutputError> {
        self.pages.borrow_mut().after_form_feed = false;
        self.text = PlainTextOutput::new(TextSink(self.pages));
        self.text.begin_page(n, bounds, art)
    }
    fn end_page(&mut self) -> Result<(), OutputError> {
        self.text.end_page()?;
        let mut page = self.pages.borrow_mut();
        if !page.after_form_feed {
            page.finish()?;
        }
        Ok(())
    }
    fn output_character(
        &mut self,
        transform: &Transform,
        width: f64,
        spacing: f64,
        size: f64,
        s: &str,
    ) -> Result<(), OutputError> {
        self.text
            .output_character(transform, width, spacing, size, s)
    }
    fn begin_word(&mut self) -> Result<(), OutputError> {
        self.text.begin_word()
    }
    fn end_word(&mut self) -> Result<(), OutputError> {
        self.text.end_word()
    }
    fn end_line(&mut self) -> Result<(), OutputError> {
        self.text.end_line()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn splits_form_feeds_and_caps_unicode_by_character() {
        let pages = RefCell::new(Pages::default());
        let mut writer = TextSink(&pages);
        writer.write_str(&"õ".repeat(4500)).unwrap();
        writer.write_str("\x0c\x0cthird").unwrap();
        pages.borrow_mut().finish().unwrap();
        let pages = pages.into_inner().segments;
        assert_eq!(pages[0].text.chars().count(), 4000);
        assert!(pages[1].text.is_empty());
        assert_eq!(pages[2].text, "third");
        assert_eq!(pages[2].locator, Some(json!({"page":3})));
    }
}
