use anyhow::{Context, Result, bail};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, WINDOWS_1257};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::UNIX_EPOCH;
use uuid::Uuid;

pub(crate) fn mtime(metadata: &fs::Metadata) -> i64 {
    match metadata
        .modified()
        .map(|time| time.duration_since(UNIX_EPOCH))
    {
        Ok(Ok(duration)) => duration.as_millis() as i64,
        Ok(Err(before)) => -(before.duration().as_millis() as i64),
        Err(_) => 0,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TextEncoding {
    codec: &'static Encoding,
    bom: bool,
}

impl TextEncoding {
    pub fn detect(bytes: &[u8]) -> Self {
        if let Some((codec, _)) = Encoding::for_bom(bytes) {
            return Self { codec, bom: true };
        }
        let codec = if std::str::from_utf8(bytes).is_ok() {
            UTF_8
        } else if WINDOWS_1257
            .decode_without_bom_handling_and_without_replacement(bytes)
            .is_some()
        {
            WINDOWS_1257
        } else {
            WINDOWS_1252
        };
        Self { codec, bom: false }
    }

    pub fn name(self) -> &'static str {
        self.codec.name()
    }

    pub fn decode(self, bytes: &[u8]) -> String {
        self.codec.decode_with_bom_removal(bytes).0.into_owned()
    }

    pub fn write(self, text: &str, writer: &mut impl Write) -> Result<()> {
        if self.codec == UTF_16LE || self.codec == UTF_16BE {
            let little = self.codec == UTF_16LE;
            writer.write_all(if little { &[0xff, 0xfe] } else { &[0xfe, 0xff] })?;
            let mut writer = io::BufWriter::new(writer);
            for unit in text.encode_utf16() {
                let bytes = if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                };
                writer.write_all(&bytes)?;
            }
            writer.flush()?;
        } else {
            let (bytes, _, errors) = self.codec.encode(text);
            if errors {
                bail!(
                    "This file uses an older text format that cannot store some of these characters."
                );
            }
            if self.bom {
                writer.write_all(b"\xef\xbb\xbf")?;
            }
            writer.write_all(&bytes)?;
        }
        Ok(())
    }
}

pub(crate) fn read_text(path: &Path) -> Result<(String, TextEncoding)> {
    let mut bytes = fs::read(path)?;
    let encoding = TextEncoding::detect(&bytes);
    if encoding.codec == UTF_8 {
        if encoding.bom {
            bytes.drain(..3);
        }
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        return Ok((text, encoding));
    }
    Ok((encoding.decode(&bytes), encoding))
}

/// Stage in the destination directory so replacement is a single filesystem operation.
/// Keep a symbolic link intact when an editor saves through it.
pub(crate) fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<i64> {
    let path = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(path)?,
        Ok(_) => path.to_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(e) => return Err(e.into()),
    };
    let parent = path.parent().context("Please choose a file.")?;
    let permissions = match fs::metadata(&path) {
        Ok(meta) => {
            if !meta.is_file() || meta.permissions().readonly() {
                bail!("This file cannot be changed.");
            }
            Some(meta.permissions())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let temp = parent.join(format!(".officebuddy-{}.tmp", Uuid::new_v4()));
    let mut file = File::create_new(&temp)?;
    let result = (|| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        write(&mut file)?;
        file.sync_all()?;
        let modified = mtime(&file.metadata()?);
        drop(file);
        fs::rename(&temp, &path)?;
        Ok(modified)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_keeps_encoding_and_bom() {
        for bytes in [
            &b"\xef\xbb\xbfmemo"[..],
            &[0xff, 0xfe, 0xf5, 0],
            &[0xfe, 0xff, 0, 0xf5],
            &[0xf5],
        ] {
            let encoding = TextEncoding::detect(bytes);
            let mut saved = Vec::new();
            encoding.write(&encoding.decode(bytes), &mut saved).unwrap();
            assert_eq!(saved, bytes);
        }
        assert!(
            TextEncoding::detect(&[0xf5])
                .write("😀", &mut Vec::new())
                .is_err()
        );
    }
}
