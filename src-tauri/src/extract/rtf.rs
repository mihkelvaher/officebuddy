use encoding_rs::{Encoding, WINDOWS_1252, WINDOWS_1257};

#[derive(Clone, Copy)]
struct Group {
    hidden: bool,
    encoding: &'static Encoding,
    // Number of legacy fallback characters after each Unicode escape.
    uc: usize,
}

pub(super) fn strip(bytes: &[u8]) -> String {
    let mut group = Group {
        hidden: false,
        encoding: WINDOWS_1252,
        uc: 1,
    };
    let mut stack = Vec::new();
    // RTF Unicode escapes are signed UTF-16 code units, including surrogate pairs.
    let mut output = Vec::<u16>::new();
    let mut skip = 0;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        i += 1;
        match c {
            b'{' => {
                stack.push(group);
                skip = 0;
            }
            b'}' => {
                group = stack.pop().unwrap_or(group);
                skip = 0;
            }
            b'\r' | b'\n' => {}
            b'\\' => {
                let Some(&symbol) = bytes.get(i) else { break };
                i += 1;
                if symbol.is_ascii_alphabetic() {
                    let start = i - 1;
                    while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                        i += 1;
                    }
                    let word = &bytes[start..i];
                    let start = i;
                    if bytes.get(i) == Some(&b'-') {
                        i += 1;
                    }
                    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    let n = std::str::from_utf8(&bytes[start..i])
                        .ok()
                        .and_then(|s| s.parse::<i32>().ok());
                    if bytes.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    if word == b"bin" {
                        i = i
                            .saturating_add(n.unwrap_or(0).max(0) as usize)
                            .min(bytes.len());
                        continue;
                    }
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    match word {
                        b"fonttbl" | b"colortbl" | b"stylesheet" | b"info" | b"pict"
                        | b"object" | b"fldinst" | b"filetbl" | b"listtable"
                        | b"listoverridetable" | b"datastore" | b"themedata" | b"xmlnstbl"
                        | b"generator" => group.hidden = true,
                        b"ansicpg" => {
                            group.encoding = if n == Some(1257) {
                                WINDOWS_1257
                            } else {
                                WINDOWS_1252
                            }
                        }
                        b"uc" => group.uc = n.unwrap_or(1).max(0) as usize,
                        b"u" => {
                            if let Some(n) = n {
                                if !group.hidden {
                                    output.push(n as u16);
                                }
                                skip = group.uc;
                            }
                        }
                        _ if !group.hidden => {
                            let ch = match word {
                                b"par" | b"line" | b"row" | b"page" => '\n',
                                b"tab" | b"cell" => '\t',
                                b"emdash" => '—',
                                b"endash" => '–',
                                b"bullet" => '•',
                                b"lquote" => '‘',
                                b"rquote" => '’',
                                b"ldblquote" => '“',
                                b"rdblquote" => '”',
                                _ => continue,
                            };
                            output.push(ch as u16);
                        }
                        _ => {}
                    }
                } else {
                    if symbol == b'*' {
                        group.hidden = true;
                        continue;
                    }
                    let escaped = match symbol {
                        b'\'' => {
                            let hex = bytes
                                .get(i..i + 2)
                                .and_then(|h| std::str::from_utf8(h).ok())
                                .and_then(|s| u8::from_str_radix(s, 16).ok());
                            if let Some(byte) = hex {
                                i += 2;
                                decode_byte(group.encoding, byte)
                            } else {
                                continue;
                            }
                        }
                        b'{' | b'}' | b'\\' => symbol as u16,
                        b'~' => ' ' as u16,
                        b'_' => '‑' as u16,
                        b'-' => continue,
                        _ => continue,
                    };
                    if skip > 0 {
                        skip -= 1;
                    } else if !group.hidden {
                        output.push(escaped);
                    }
                }
            }
            byte => {
                if skip > 0 {
                    skip -= 1;
                } else if !group.hidden {
                    output.push(decode_byte(group.encoding, byte));
                }
            }
        }
    }
    String::from_utf16_lossy(&output)
}

fn decode_byte(encoding: &'static Encoding, byte: u8) -> u16 {
    if byte.is_ascii() {
        return u16::from(byte);
    }
    encoding
        .decode_without_bom_handling(&[byte])
        .0
        .encode_utf16()
        .next()
        .unwrap_or(0xfffd)
}
