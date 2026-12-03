use anyhow::Result;
use quick_xml::{Reader, events::Event};
use std::borrow::Cow;

pub(super) fn content<'a>(event: &'a Event<'_>) -> Result<Option<Cow<'a, str>>> {
    Ok(Some(match event {
        Event::Text(t) => t.xml_content()?,
        Event::CData(t) => t.xml_content()?,
        Event::GeneralRef(r) => {
            if let Some(c) = r.resolve_char_ref()? {
                Cow::Owned(c.to_string())
            } else {
                let name = r.decode()?;
                match name.as_ref() {
                    "nbsp" => Cow::Borrowed(" "),
                    name => quick_xml::escape::resolve_predefined_entity(name)
                        .map(Cow::Borrowed)
                        .unwrap_or_else(|| Cow::Owned(format!("&{name};"))),
                }
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn strip(text: &str, html: bool) -> Result<String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_end_names = !html;
    reader.config_mut().allow_unmatched_ends = html;
    reader.config_mut().allow_dangling_amp = html;
    let mut result = String::new();
    let mut hidden = None;
    loop {
        let event = reader.read_event()?;
        match &event {
            Event::Eof => break,
            Event::Start(s) | Event::Empty(s) => {
                let name = s.local_name().as_ref().to_ascii_lowercase();
                if html
                    && matches!(name.as_slice(), b"script" | b"style")
                    && matches!(event, Event::Start(_))
                {
                    // HTML script/style contain raw text and may include literal '<'.
                    let end = format!("</{}", std::str::from_utf8(&name)?);
                    let raw = *reader.get_ref();
                    if let Some(offset) = raw
                        .windows(end.len())
                        .position(|w| w.eq_ignore_ascii_case(end.as_bytes()))
                    {
                        *reader.get_mut() = &raw[offset..];
                        continue;
                    }
                    break;
                }
                if html && name == b"head" {
                    hidden = Some(name);
                } else if hidden.is_none() && block(&name, html) {
                    result.push('\n');
                }
            }
            Event::End(e) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if hidden.as_ref() == Some(&name) {
                    hidden = None;
                }
                if hidden.is_none() && block(&name, html) {
                    result.push('\n');
                }
            }
            _ if hidden.is_none() => {
                if let Some(text) = content(&event)? {
                    result.push_str(&text);
                }
            }
            _ => {}
        }
    }
    Ok(result)
}

fn block(name: &[u8], html: bool) -> bool {
    !html
        || matches!(
            name,
            b"p" | b"div"
                | b"br"
                | b"li"
                | b"ul"
                | b"ol"
                | b"tr"
                | b"td"
                | b"th"
                | b"hr"
                | b"h1"
                | b"h2"
                | b"h3"
                | b"h4"
                | b"h5"
                | b"h6"
                | b"section"
                | b"article"
                | b"header"
                | b"footer"
        )
}
