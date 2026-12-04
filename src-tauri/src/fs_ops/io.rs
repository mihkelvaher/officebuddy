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

/// Revision captured before reading the source, including its absence for a new file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileRevision(Option<(std::time::SystemTime, u64)>);

impl FileRevision {
    pub(crate) fn observe(path: &Path, expected: Option<i64>) -> Result<Self> {
        match fs::metadata(path) {
            Ok(meta) => {
                if expected.is_some_and(|expected| expected != mtime(&meta)) {
                    bail!("CONFLICT: This file was changed by another program after it was opened.");
                }
                Ok(Self(Some((meta.modified()?, meta.len()))))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && expected.is_none() => Ok(Self(None)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                bail!("CONFLICT: This file was moved or deleted after it was opened.")
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn check(self, path: &Path) -> Result<()> {
        if Self::observe(path, None)? != self {
            bail!("CONFLICT: This file changed during the save.");
        }
        Ok(())
    }
}

/// Save `path` with the bytes produced by `write`.
///
/// The new content is always rendered into a temp file next to the target first, so a failing
/// writer (encoding error, spreadsheet serializer error) never touches the original.
///
/// Then, when `backup` is given (a version snapshot of the current bytes exists), the temp
/// content is copied INTO the existing file (truncate + write). Writing in place keeps
/// everything that belongs to the file rather than to its bytes: extended attributes (macOS
/// tags, Finder comments, quarantine/where-from), ACLs, Windows alternate data streams such as
/// Zone.Identifier, the file's identity (hard links, Explorer/Finder aliases, open handles of
/// sync clients) and ownership. Copying xattrs/ACLs/ADS onto a temp file portably would need
/// platform APIs per OS, so the in-place write is the simpler and more complete approach. The
/// cost is that a crash mid-copy leaves a partial file, which is why it is only done when the
/// snapshot can restore it (we also try to restore it right away if the copy fails).
///
/// Without a snapshot (versioning off, new file, not a regular file) we fall back to
/// temp + rename, which is crash-safe but drops those extras (permissions are copied).
///
/// `backup` is the snapshot file holding the current bytes (also used to roll back a failed
/// in-place copy).
pub(crate) fn save_file(
    path: &Path,
    backup: Option<&Path>,
    revision: FileRevision,
    write: impl FnOnce(&mut File) -> Result<()>,
) -> Result<i64> {
    let original = path;
    let path = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::canonicalize(path)?,
        Ok(_) => path.to_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(e) => return Err(e.into()),
    };
    let parent = path.parent().context("Please choose a file.")?;
    let (permissions, exists) = match fs::metadata(&path) {
        Ok(meta) => {
            if !meta.is_file() || meta.permissions().readonly() {
                bail!("This file cannot be changed.");
            }
            (Some(meta.permissions()), true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (None, false),
        Err(e) => return Err(e.into()),
    };
    let temp = parent.join(format!(".officebuddy-{}.tmp", Uuid::new_v4()));
    let mut file = File::create_new(&temp)?;
    let in_place = exists && backup.is_some();
    let result = (|| {
        if let Some(permissions) = permissions.clone() {
            file.set_permissions(permissions)?;
        }
        write(&mut file)?;
        file.sync_all()?;
        revision.check(original)?;
        if in_place {
            drop(file);
            let mut src = File::open(&temp)?;
            let mut dst = fs::OpenOptions::new().write(true).open(&path)?;
            revision.check(original)?;
            dst.set_len(0)?;
            let copied = (|| -> Result<i64> {
                io::copy(&mut src, &mut dst)?;
                dst.sync_all()?;
                Ok(mtime(&dst.metadata()?))
            })();
            if copied.is_err() && let Some(snapshot) = backup {
                let restored = (|| -> io::Result<()> {
                    use std::io::Seek;
                    let mut source = File::open(snapshot)?;
                    dst.rewind()?;
                    dst.set_len(0)?;
                    io::copy(&mut source, &mut dst)?;
                    dst.sync_all()
                })();
                if let Err(e) = restored {
                    log::warn!("could not roll back {} from its version: {e}", path.display());
                }
            }
            let _ = fs::remove_file(&temp);
            return copied;
        }
        let modified = mtime(&file.metadata()?);
        drop(file);
        fs::rename(&temp, &path)?;
        Ok(modified)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Largest text file the editor opens (bigger ones: "open with default app").
pub const MAX_TEXT_READ: u64 = 25 * 1024 * 1024;
/// Largest file returned as raw bytes to the editor.
pub const MAX_BINARY_READ: u64 = 200 * 1024 * 1024;

pub(crate) fn check_read_size(path: &Path, max: u64) -> Result<()> {
    let len = fs::metadata(path)?.len();
    if len > max {
        bail!(
            "TOO_LARGE: This file is {} MB; OfficeBuddy opens files up to {} MB. Open it with its default app instead.",
            len / (1024 * 1024),
            max / (1024 * 1024)
        );
    }
    Ok(())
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

    fn temp_dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ob-io-{}", Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn in_place_save_keeps_hard_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp_dir();
        let p = d.join("a.txt");
        fs::write(&p, "old").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.join("link.txt");
        fs::hard_link(&p, &link).unwrap();
        let snap = d.join("snap");
        fs::copy(&p, &snap).unwrap();
        save_file(&p, Some(&snap), FileRevision::observe(&p, None).unwrap(), |f| Ok(f.write_all(b"new")?)).unwrap();
        assert_eq!(fs::read_to_string(&link).unwrap(), "new", "same inode updated");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        // without a backup: temp + rename (link keeps the old bytes, permissions copied)
        save_file(&p, None, FileRevision::observe(&p, None).unwrap(), |f| Ok(f.write_all(b"newer")?)).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "newer");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new");
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        // a failing writer never touches the original, in place or not
        assert!(save_file(&p, Some(&snap), FileRevision::observe(&p, None).unwrap(), |_| bail!("boom")).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "newer");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 3, "no temp files left");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn external_change_during_staging_survives_both_commit_methods() {
        let d = temp_dir();
        let path = d.join("notes.txt");
        let backup = d.join("snapshot");
        for snapshot in [None, Some(backup.as_path())] {
            fs::write(&path, "original").unwrap();
            fs::copy(&path, &backup).unwrap();
            let revision = FileRevision::observe(&path, None).unwrap();
            let error = save_file(&path, snapshot, revision, |out| {
                out.write_all(b"mine")?;
                fs::write(&path, "external change")?;
                Ok(())
            }).unwrap_err();
            assert!(error.to_string().starts_with("CONFLICT:"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), "external change");
            assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn mtime_conflict_and_size_limits() {
        let d = temp_dir();
        let p = d.join("a.txt");
        fs::write(&p, "x").unwrap();
        let m = mtime(&fs::metadata(&p).unwrap());
        assert!(FileRevision::observe(&p, None).is_ok());
        assert!(FileRevision::observe(&p, Some(m)).is_ok());
        assert!(FileRevision::observe(&p, Some(m - 1)).is_err());
        let e = FileRevision::observe(&p, Some(m - 5000)).unwrap_err().to_string();
        assert!(e.starts_with("CONFLICT:"), "{e}");
        let e = FileRevision::observe(&d.join("gone.txt"), Some(m)).unwrap_err().to_string();
        assert!(e.starts_with("CONFLICT:"), "{e}");
        assert!(check_read_size(&p, 1).is_ok());
        let e = check_read_size(&p, 0).unwrap_err().to_string();
        assert!(e.starts_with("TOO_LARGE:"), "{e}");
        fs::remove_dir_all(d).unwrap();
    }
}
