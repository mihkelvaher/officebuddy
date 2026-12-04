use super::{FILE_CHANGES, display_path, extension};
use crate::error::{CmdResult, msg};
use crate::state::AppState;
use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name != "." && name != "..",
        "Please enter a name."
    );
    ensure!(
        !name.ends_with([' ', '.'])
            && !name
                .chars()
                .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c)),
        "Please use a name without special characters or a space or dot at the end."
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    ensure!(
        !reserved,
        "Please choose another name. This name is reserved by Windows."
    );
    Ok(())
}

fn prepare_new(path: &str) -> Result<PathBuf> {
    let path = Path::new(path);
    validate_name(
        path.file_name()
            .and_then(|name| name.to_str())
            .context("Please enter a name.")?,
    )?;
    let path = std::path::absolute(path)?;
    fs::create_dir_all(path.parent().context("Please choose a folder.")?)?;
    Ok(path)
}

#[tauri::command(async)]
pub fn create_file(path: String) -> CmdResult<String> {
    let ext = extension(Path::new(&path));
    if ext == "pptx" {
        return Err(msg("PowerPoint files can't be created here yet"));
    }
    let path = prepare_new(&path)?;
    if matches!(ext.as_str(), "xlsx" | "docx") {
        let staged = path.with_file_name(format!(".officebuddy-{}.tmp", Uuid::new_v4()));
        let mut file = fs::File::create_new(&staged)?;
        let result = (|| -> CmdResult<()> {
            if ext == "xlsx" {
                umya_spreadsheet::writer::xlsx::write_writer(
                    &umya_spreadsheet::new_file(),
                    &mut file,
                )
                .context("Could not create the spreadsheet.")?;
            } else {
                write_blank_docx(&mut file).context("Could not create the document.")?;
            }
            file.sync_all()?;
            drop(file);
            rename_new(&staged, &path).map_err(friendly_collision)
        })();
        if result.is_err() {
            let _ = fs::remove_file(staged);
        }
        result?;
    } else {
        fs::File::create_new(&path).map_err(friendly_collision)?;
    }
    Ok(display_path(&path))
}

/// A new Word document: A4 with Word's normal margins, Calibri 11 pt, Word's heading, title,
/// list and table styles (the assistant's Markdown maps onto them), Estonian as the language.
fn write_blank_docx(file: &mut fs::File) -> Result<()> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(file);
    for (name, xml) in [
        ("[Content_Types].xml", BLANK_CONTENT_TYPES),
        ("_rels/.rels", BLANK_RELS),
        ("word/_rels/document.xml.rels", BLANK_DOC_RELS),
        ("word/document.xml", BLANK_DOCUMENT),
        ("word/styles.xml", BLANK_STYLES),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(xml.as_bytes())?;
    }
    zip.finish()?;
    Ok(())
}

const BLANK_CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#;

const BLANK_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const BLANK_DOC_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

const BLANK_DOCUMENT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#;

const BLANK_STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" w:cs="Calibri"/><w:sz w:val="22"/><w:szCs w:val="22"/><w:lang w:val="et-EE" w:eastAsia="en-US" w:bidi="ar-SA"/></w:rPr></w:rPrDefault>
    <w:pPrDefault><w:pPr><w:spacing w:after="160" w:line="259" w:lineRule="auto"/></w:pPr></w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>
  <w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:after="80" w:line="240" w:lineRule="auto"/><w:contextualSpacing/></w:pPr><w:rPr><w:spacing w:val="-10"/><w:kern w:val="28"/><w:sz w:val="56"/><w:szCs w:val="56"/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="360" w:after="80"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:color w:val="0F4761"/><w:sz w:val="40"/><w:szCs w:val="40"/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="160" w:after="80"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:color w:val="0F4761"/><w:sz w:val="32"/><w:szCs w:val="32"/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="160" w:after="80"/><w:outlineLvl w:val="2"/></w:pPr><w:rPr><w:color w:val="0F4761"/><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="Heading4"><w:name w:val="heading 4"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="80" w:after="40"/><w:outlineLvl w:val="3"/></w:pPr><w:rPr><w:i/><w:color w:val="0F4761"/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="ListParagraph"><w:name w:val="List Paragraph"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:ind w:left="720"/><w:contextualSpacing/></w:pPr></w:style>
  <w:style w:type="paragraph" w:styleId="Quote"><w:name w:val="Quote"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:spacing w:before="160"/><w:ind w:left="864" w:right="864"/><w:jc w:val="center"/></w:pPr><w:rPr><w:i/><w:color w:val="404040"/></w:rPr></w:style>
  <w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/><w:uiPriority w:val="1"/><w:semiHidden/></w:style>
  <w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/><w:rPr><w:color w:val="467886"/><w:u w:val="single"/></w:rPr></w:style>
  <w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:semiHidden/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>
  <w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:basedOn w:val="TableNormal"/><w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tblBorders></w:tblPr></w:style>
</w:styles>"#;

#[tauri::command(async)]
pub fn create_dir(path: String) -> CmdResult<String> {
    let path = prepare_new(&path)?;
    fs::create_dir(&path).map_err(friendly_collision)?;
    Ok(display_path(&path))
}

fn friendly_collision(e: io::Error) -> crate::error::AppError {
    if e.kind() == io::ErrorKind::AlreadyExists {
        msg("An item with that name already exists.")
    } else {
        e.into()
    }
}

// std::fs::rename replaces an existing destination, including one created by
// another program since the directory listing. Ask the OS for exclusive rename.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    rename_excl_or_fallback(from, to, rename_excl)
}

/// Exclusive rename, or a check-then-rename where the volume can't do one: exFAT/FAT/SMB (and
/// some other network file systems) answer RENAME_EXCL / RENAME_NOREPLACE with ENOTSUP or
/// EINVAL (old Linux kernels: ENOSYS). The fallback is NOT atomic: another program could
/// create `to` between the check and the rename, and `fs::rename` would then replace it.
#[cfg_attr(windows, allow(dead_code))]
fn rename_excl_or_fallback(
    from: &Path,
    to: &Path,
    excl: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match excl(from, to) {
        Err(e) if excl_unsupported(&e) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            fs::rename(from, to)
        }
        r => r,
    }
}

/// ENOTSUP / EOPNOTSUPP / ENOSYS (std maps the last two, and Linux ENOTSUP, to `Unsupported`;
/// macOS ENOTSUP is 45 and stays uncategorized) or EINVAL (`InvalidInput`).
#[cfg_attr(windows, allow(dead_code))]
fn excl_unsupported(e: &io::Error) -> bool {
    const MACOS_ENOTSUP: i32 = 45;
    matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput)
        || (cfg!(target_os = "macos") && e.raw_os_error() == Some(MACOS_ENOTSUP))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rename_excl(from: &Path, to: &Path) -> io::Result<()> {
    use std::{
        ffi::CString,
        os::raw::{c_char, c_int, c_uint},
        os::unix::ffi::OsStrExt,
    };
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        fn renameat2(
            oldfd: c_int,
            from: *const c_char,
            newfd: c_int,
            to: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }
    // SAFETY: both NUL-terminated paths live until the call returns.
    #[cfg(target_os = "macos")]
    let status = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), 0x4) }; // RENAME_EXCL
    #[cfg(target_os = "linux")]
    let status = unsafe { renameat2(-100, from.as_ptr(), -100, to.as_ptr(), 1) }; // AT_FDCWD, RENAME_NOREPLACE
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let path: Vec<u16> = path.as_os_str().encode_wide().collect();
        if path.contains(&0) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        Ok(path.into_iter().chain([0]).collect())
    }
    let from = wide(from)?;
    let to = wide(to)?;
    // SAFETY: both UTF-16 paths are terminated and live until the call returns.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[tauri::command(async)]
pub fn rename_path(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
    from: String,
    new_name: String,
) -> CmdResult<String> {
    rename_path_at(&state, from, new_name)
}

/// Rename a file or folder in place; its version history follows it.
pub fn rename_path_at(state: &AppState, from: String, new_name: String) -> CmdResult<String> {
    validate_name(&new_name)?;
    let _guard = FILE_CHANGES.lock();
    let from = std::path::absolute(from)?;
    let dest = from
        .parent()
        .context("Please choose an item inside a folder.")?
        .join(&new_name);
    let keys = crate::versions::history_keys(&from);
    if let Ok(existing) = fs::symlink_metadata(&dest) {
        // On a case-insensitive volume "report.txt" → "Report.txt" finds the item itself.
        let same_name = from
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase() == new_name.to_lowercase());
        if !(same_name && same_item(&from, &dest, &existing)) {
            return Err(msg("An item with that name already exists."));
        }
        fs::rename(&from, &dest)?;
    } else {
        rename_new(&from, &dest).map_err(friendly_collision)?;
    }
    follow_history(state, &keys, &dest);
    Ok(display_path(&dest))
}

/// Move version history after a rename/move. The file operation already happened, so a
/// failure here is logged, not reported as a failed rename.
fn follow_history(state: &AppState, old_keys: &[String], new_path: &Path) {
    if let Err(e) = crate::versions::move_history(state, old_keys, new_path) {
        log::warn!("Could not move the version history of {}: {e:#}", new_path.display());
    }
}

/// Is `dest` (another spelling of the path, with metadata `other`) the same file system item
/// as `path`? Used to allow a case-only rename. When unsure, the answer is no (the rename is
/// refused rather than overwriting a different file).
fn same_item(path: &Path, dest: &Path, other: &fs::Metadata) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false };
    #[cfg(unix)]
    {
        let _ = dest;
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino()) == (other.dev(), other.ino())
    }
    #[cfg(windows)]
    {
        // The file index (`MetadataExt::file_index`) is unstable in std. Canonical paths carry
        // the on-disk spelling: in a case-sensitive folder "a.txt" and "A.txt" are two items
        // with two different canonical paths, so compare them exactly (not ignoring case).
        if meta.is_dir() != other.is_dir() {
            return false;
        }
        match (fs::canonicalize(path), fs::canonicalize(dest)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }
}

pub(crate) fn copy_name(path: &Path, dir: bool, number: usize) -> OsString {
    let stem = if dir {
        path.file_name()
    } else {
        path.file_stem()
    };
    let mut name = stem.unwrap_or_default().to_owned();
    name.push(" copy");
    if number > 1 {
        name.push(format!(" {number}"));
    }
    if !dir && let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    name
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        let target = fs::read_link(from)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, to)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
            if meta.file_type().is_symlink_dir() {
                symlink_dir(target, to)?;
            } else {
                symlink_file(target, to)?;
            }
        }
    } else if meta.is_dir() {
        fs::create_dir(to)?;
        for item in fs::read_dir(from)? {
            let item = item?;
            copy_tree(&item.path(), &to.join(item.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions())?;
    } else if meta.is_file() {
        fs::copy(from, to)?;
    } else {
        bail!("This item cannot be copied.");
    }
    Ok(())
}

fn remove_item(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if meta.file_type().is_symlink_dir() {
            return fs::remove_dir(path);
        }
    }
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn place(from: &Path, dest: &Path, original: &Path, dir: bool) -> io::Result<PathBuf> {
    let mut target = dest.join(original.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    for number in 1.. {
        match rename_new(from, &target) {
            Ok(()) => return Ok(target),
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    || fs::symlink_metadata(&target).is_ok() =>
            {
                target = dest.join(copy_name(original, dir, number))
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn contains_destination(from: &Path, dest: &Path, source: &fs::Metadata) -> io::Result<bool> {
    if dest.starts_with(from.canonicalize()?) {
        return Ok(true);
    }
    // A case-insensitive volume can have multiple spellings of the same path.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for ancestor in dest.ancestors() {
            let item = ancestor.metadata()?;
            if (item.dev(), item.ino()) == (source.dev(), source.ino()) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    #[cfg(windows)]
    {
        let _ = source;
        let from = from.canonicalize()?.to_string_lossy().to_lowercase();
        Ok(Path::new(&dest.to_string_lossy().to_lowercase()).starts_with(from))
    }
}

fn transfer(from: &Path, dest: &Path, copy: bool) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(from)?;
    let dir = meta.is_dir();
    if dir && contains_destination(from, dest, &meta)? {
        bail!("Choose a destination outside this folder.");
    }
    if !copy {
        if from.parent().and_then(|p| p.canonicalize().ok()).as_deref() == Some(dest) {
            return Ok(from.to_owned());
        }
        match place(from, dest, from, dir) {
            Ok(path) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
            Err(e) => return Err(e.into()),
        }
    }

    // Only publish the copy once every child was copied successfully.
    let staging = dest.join(format!(".officebuddy-{}.tmp", Uuid::new_v4()));
    fs::create_dir(&staging)?;
    let staged = staging.join("item");
    let result = copy_tree(from, &staged).and_then(|_| Ok(place(&staged, dest, from, dir)?));
    let _ = fs::remove_dir_all(staging);
    let path = result?;
    if !copy {
        remove_item(from, &meta).with_context(|| {
            format!(
                "Copied to {}, but the original could not be fully removed.",
                path.display()
            )
        })?;
    }
    Ok(path)
}

#[tauri::command(async)]
pub fn move_paths(
    state: tauri::State<'_, std::sync::Arc<AppState>>,
    sources: Vec<String>,
    dest_dir: String,
    copy: bool,
) -> CmdResult<Vec<String>> {
    move_paths_at(&state, sources, dest_dir, copy)
}

/// Move (or copy) items into `dest_dir`. Moved items take their version history along.
pub fn move_paths_at(state: &AppState, sources: Vec<String>, dest_dir: String, copy: bool) -> CmdResult<Vec<String>> {
    let _guard = FILE_CHANGES.lock();
    let dest = fs::canonicalize(dest_dir)?;
    if !dest.is_dir() {
        return Err(msg("Please choose a destination folder."));
    }
    let mut moved = Vec::new();
    for source in sources {
        let from = std::path::absolute(&source)?;
        let keys = if copy { Vec::new() } else { crate::versions::history_keys(&from) };
        let path = transfer(&from, &dest, copy).map_err(|e| {
            let action = if copy { "copy" } else { "move" };
            let progress = if moved.is_empty() {
                String::new()
            } else {
                format!(" Completed {} before stopping.", moved.len())
            };
            msg(format!("Could not {action} {source}. {e:#}.{progress}"))
        })?;
        if !copy {
            follow_history(state, &keys, &path);
        }
        moved.push(display_path(&path));
    }
    Ok(moved)
}

#[tauri::command(async)]
pub fn duplicate_path(path: String) -> CmdResult<String> {
    let _guard = FILE_CHANGES.lock();
    let path = std::path::absolute(path)?;
    let dest = path
        .parent()
        .context("Please choose an item inside a folder.")?
        .canonicalize()?;
    Ok(display_path(&transfer(&path, &dest, true)?))
}

#[tauri::command(async)]
pub fn trash_paths(paths: Vec<String>) -> CmdResult<()> {
    let _guard = FILE_CHANGES.lock();
    trash::delete_all(paths).context("Could not move all of the selected items to the trash.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_office_files_open_blank_and_collisions_preserve_contents() {
        use calamine::Reader;

        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let create = |name| create_file(display_path(&root.join(name)));
        let xlsx = create("Budget.XLSX").unwrap();
        let mut book = calamine::open_workbook_auto(&xlsx).unwrap();
        assert_eq!(book.sheet_names(), ["Sheet1"]);
        assert!(book.worksheet_range("Sheet1").unwrap().is_empty());
        drop(book);

        let docx = create("Notes.docx").unwrap();
        assert!(
            crate::extract::extract(Path::new(&docx))
                .unwrap()
                .segments
                .is_empty()
        );
        // styles (Calibri 11, headings, Estonian) and an A4 page are in the new document
        let mut zip = zip::ZipArchive::new(fs::File::open(&docx).unwrap()).unwrap();
        let part = |zip: &mut zip::ZipArchive<fs::File>, name: &str| {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut s).unwrap();
            s
        };
        let styles = part(&mut zip, "word/styles.xml");
        assert!(styles.contains(r#"w:styleId="Heading1""#) && styles.contains("et-EE") && styles.contains(r#"w:ascii="Calibri""#));
        assert!(part(&mut zip, "word/document.xml").contains(r#"<w:pgSz w:w="11906" w:h="16838"/>"#));
        assert!(part(&mut zip, "word/_rels/document.xml.rels").contains("styles.xml"));
        drop(zip);
        for path in [xlsx, docx] {
            fs::write(&path, "original").unwrap();
            assert!(
                create_file(path.clone())
                    .unwrap_err()
                    .to_string()
                    .contains("already exists")
            );
            assert_eq!(fs::read(path).unwrap(), b"original");
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plain_files_start_empty_and_presentations_are_declined() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let pptx = root.join("Slides.PPTX");
        let error = create_file(display_path(&pptx)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "PowerPoint files can't be created here yet"
        );
        assert!(!pptx.exists());
        for name in ["Notes.csv", "Notes.txt", "Notes.md"] {
            let path = create_file(display_path(&root.join(name))).unwrap();
            assert_eq!(fs::metadata(path).unwrap().len(), 0);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exclusive_rename_falls_back_where_unsupported() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let (a, b, c) = (root.join("a.txt"), root.join("b.txt"), root.join("c.txt"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        for errno in [io::ErrorKind::Unsupported, io::ErrorKind::InvalidInput] {
            let unsupported = |_: &Path, _: &Path| Err(io::Error::from(errno));
            // existing destination: refused, nothing overwritten
            let e = rename_excl_or_fallback(&a, &b, unsupported).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        }
        #[cfg(target_os = "macos")]
        assert!(excl_unsupported(&io::Error::from_raw_os_error(45)), "macOS ENOTSUP");
        #[cfg(unix)]
        assert!(excl_unsupported(&io::Error::from_raw_os_error(22)), "EINVAL");
        rename_excl_or_fallback(&a, &c, |_: &Path, _: &Path| Err(io::Error::from(io::ErrorKind::Unsupported))).unwrap();
        assert_eq!(fs::read_to_string(&c).unwrap(), "a");
        assert!(!a.exists());
        // other errors are passed through, no fallback
        let e = rename_excl_or_fallback(&c, &a, |_: &Path, _: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied))).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(c.exists() && !a.exists());
        // a different item with the same size is not "the same item"
        fs::write(&a, "x").unwrap();
        assert!(!same_item(&a, &b, &fs::symlink_metadata(&b).unwrap()));
        assert!(same_item(&a, &a, &fs::symlink_metadata(&a).unwrap()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_invalid_names() {
        for name in [
            "", " ", ".", "..", "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "<b", "b>", "a|b",
            "NUL.txt",
        ] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        assert!(validate_name("Märts 2026.xlsx").is_ok());
    }
    #[test]
    fn collision_names_keep_files_and_folder_suffixes() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let path = root.join("Report.tar.gz");
        fs::write(&path, b"one").unwrap();
        fs::write(root.join("Report.tar copy.gz"), b"two").unwrap();
        assert_eq!(
            transfer(&path, &root, true).unwrap(),
            root.join("Report.tar copy 2.gz")
        );
        assert_eq!(fs::read(root.join("Report.tar copy.gz")).unwrap(), b"two");
        let dir = root.join("April.2026");
        fs::create_dir(&dir).unwrap();
        assert_eq!(
            transfer(&dir, &root, true).unwrap(),
            root.join("April.2026 copy")
        );
        assert!(transfer(&dir, &dir, true).is_err());
        assert!(transfer(&dir, &dir, false).is_err());
        assert_eq!(copy_name(Path::new(".env"), false, 1), ".env copy");
        fs::remove_dir_all(root).unwrap();
    }
}
