//! Pictures for image search: which files count, size limits, decode → downscale → JPEG, and
//! pictures embedded in Word / PowerPoint files (`word/media`, `ppt/media`).
//!
//! HEIC/HEIF is not supported: decoding it needs libheif (a new native dependency). Such files
//! are not indexed at all (see docs/ARCHITECTURE.md "Search").

use anyhow::{bail, Context, Result};
use image::{DynamicImage, ImageReader, Limits};
use std::io::{Cursor, Read, Seek};
use std::path::Path;

/// Image file types that are indexed (by name always, by picture when image search is on).
pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];
/// Pictures smaller than this (either side) are skipped (icons, bullets, spacers).
pub const MIN_SIDE: u32 = 64;
/// Pictures larger than this many pixels are skipped (decoding would need too much memory).
pub const MAX_PIXELS: u64 = 40_000_000;
/// Image files larger than this are skipped.
pub const MAX_FILE_BYTES: u64 = 30 * 1024 * 1024;
/// Long side sent to the embedding model.
pub const EMBED_MAX_SIDE: u32 = 1024;
/// Pictures inside one Word / PowerPoint file that are embedded at most.
pub const MAX_DOC_PICTURES: usize = 10;
/// Pictures inside documents smaller than this (either side) are skipped (logos, decorations).
pub const MIN_DOC_SIDE: u32 = 200;
const JPEG_QUALITY: u8 = 85;

pub fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext)
}

fn ext_of(name: &str) -> String {
    Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// Is a picture of this size worth embedding (not tiny, not huge)?
pub fn usable_size(w: u32, h: u32, min_side: u32) -> bool {
    w >= min_side && h >= min_side && (w as u64) * (h as u64) <= MAX_PIXELS
}

fn reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>> {
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format().context("This picture couldn’t be read.")?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(40_000);
    limits.max_image_height = Some(40_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    r.limits(limits);
    Ok(r)
}

/// Width and height from the header only (no full decode).
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    reader(bytes).ok()?.into_dimensions().ok()
}

/// Width and height of an image file, reading only its header.
pub fn file_dimensions(path: &Path) -> Option<(u32, u32)> {
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// Flatten transparency onto white (a transparent PNG would otherwise turn black).
fn to_rgb_on_white(img: DynamicImage) -> image::RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = image::RgbImage::new(w, h);
    for (o, p) in out.pixels_mut().zip(rgba.pixels()) {
        let a = p[3] as u32;
        for c in 0..3 {
            o[c] = ((p[c] as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    out
}

/// Decode a picture, shrink it so the long side is at most `max_side` px (never enlarged) and
/// encode it as JPEG. Refuses pictures outside [`usable_size`] before decoding them.
pub fn to_jpeg(bytes: &[u8], max_side: u32, min_side: u32) -> Result<Vec<u8>> {
    let (w, h) = dimensions(bytes).context("This picture couldn’t be read.")?;
    if !usable_size(w, h, min_side) {
        bail!("picture size {w}×{h} is outside the limits");
    }
    let img = reader(bytes)?.decode().context("This picture couldn’t be read.")?;
    let img = if img.width().max(img.height()) > max_side {
        // `resize` keeps the aspect ratio and fits inside max_side × max_side.
        img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgb = to_rgb_on_white(img);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode_image(&rgb)
        .context("could not encode the picture")?;
    Ok(out)
}

/// `data:` URL for the `/v1/embeddings` `image_url` content part.
pub fn data_url(jpeg: &[u8]) -> String {
    use base64::Engine;
    format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg))
}

/// Media folder of a Word / PowerPoint package, if the file type has embedded pictures we read.
pub fn media_prefix(ext: &str) -> Option<&'static str> {
    match ext {
        "docx" => Some("word/media/"),
        "pptx" => Some("ppt/media/"),
        _ => None,
    }
}

/// Pictures inside a docx / pptx worth embedding: at most [`MAX_DOC_PICTURES`] entries of the
/// media folder with an image type and both sides >= [`MIN_DOC_SIDE`] px (read from headers).
pub fn document_pictures<R: Read + Seek>(source: R, ext: &str) -> Result<Vec<String>> {
    let Some(prefix) = media_prefix(ext) else { return Ok(vec![]) };
    let mut zip = zip::ZipArchive::new(source)?;
    let mut names: Vec<String> = zip
        .file_names()
        .filter(|n| n.starts_with(prefix) && is_image_ext(&ext_of(n)))
        .map(String::from)
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if out.len() >= MAX_DOC_PICTURES {
            break;
        }
        let Ok(entry) = zip.by_name(&name) else { continue };
        if entry.size() > MAX_FILE_BYTES {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        if entry.take(MAX_FILE_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if dimensions(&bytes).is_some_and(|(w, h)| usable_size(w, h, MIN_DOC_SIDE)) {
            out.push(name);
        }
    }
    Ok(out)
}

/// Bytes of the picture a chunk points at: the file itself, or `entry` inside a docx / pptx.
pub fn read_picture(path: &Path, entry: Option<&str>) -> Result<Vec<u8>> {
    match entry {
        None => {
            let len = std::fs::metadata(path)?.len();
            if len > MAX_FILE_BYTES {
                bail!("picture file is too large");
            }
            Ok(std::fs::read(path)?)
        }
        Some(name) => {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
            let e = zip.by_name(name)?;
            if e.size() > MAX_FILE_BYTES {
                bail!("picture is too large");
            }
            let mut bytes = Vec::with_capacity(e.size() as usize);
            e.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
            Ok(bytes)
        }
    }
}

/// Small JPEG preview of an image file (search result thumbnails).
pub fn thumbnail(path: &Path, max_px: u32) -> Result<Vec<u8>> {
    if !is_image_ext(&ext_of(&path.to_string_lossy())) {
        bail!("Not a picture.");
    }
    let bytes = read_picture(path, None)?;
    to_jpeg(&bytes, max_px.clamp(16, 512), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn downscales_long_side_and_keeps_aspect() {
        let jpeg = to_jpeg(&png(3000, 1500, [200, 10, 10, 255]), EMBED_MAX_SIDE, MIN_SIDE).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "JPEG magic");
        assert_eq!(dimensions(&jpeg), Some((1024, 512)));
        let tall = to_jpeg(&png(600, 2400, [0, 0, 0, 255]), EMBED_MAX_SIDE, MIN_SIDE).unwrap();
        assert_eq!(dimensions(&tall), Some((256, 1024)));
    }

    #[test]
    fn small_pictures_are_not_enlarged() {
        let jpeg = to_jpeg(&png(300, 200, [1, 2, 3, 255]), EMBED_MAX_SIDE, MIN_SIDE).unwrap();
        assert_eq!(dimensions(&jpeg), Some((300, 200)));
    }

    #[test]
    fn transparency_becomes_white() {
        let jpeg = to_jpeg(&png(100, 100, [0, 0, 0, 0]), EMBED_MAX_SIDE, MIN_SIDE).unwrap();
        let img = image::load_from_memory(&jpeg).unwrap().into_rgb8();
        assert!(img.get_pixel(50, 50).0.iter().all(|&c| c > 240), "{:?}", img.get_pixel(50, 50));
    }

    #[test]
    fn size_limits() {
        assert!(to_jpeg(&png(63, 500, [0, 0, 0, 255]), EMBED_MAX_SIDE, MIN_SIDE).is_err(), "tiny");
        assert!(usable_size(64, 64, MIN_SIDE));
        assert!(!usable_size(8000, 6000, MIN_SIDE), "48 MP is too large");
        assert!(usable_size(7000, 5000, MIN_SIDE));
        assert!(to_jpeg(b"not a picture", EMBED_MAX_SIDE, MIN_SIDE).is_err());
        assert!(is_image_ext("tiff") && is_image_ext("webp") && !is_image_ext("heic") && !is_image_ext("svg"));
    }

    #[test]
    fn data_url_shape() {
        assert_eq!(data_url(&[0xFF, 0xD8, 0xFF]), "data:image/jpeg;base64,/9j/");
    }

    #[test]
    fn pictures_inside_documents() {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(b"<w:document/>").unwrap();
        for (name, w) in [("word/media/image1.png", 400), ("word/media/logo.png", 50), ("word/media/chart.emf", 400)] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(&png(w, w, [9, 9, 9, 255])).unwrap();
        }
        for i in 0..12 {
            zip.start_file(format!("word/media/photo{i:02}.png"), opts).unwrap();
            zip.write_all(&png(250, 250, [9, 9, 9, 255])).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let pics = document_pictures(Cursor::new(&bytes), "docx").unwrap();
        assert_eq!(pics.len(), MAX_DOC_PICTURES);
        assert_eq!(pics[0], "word/media/image1.png");
        assert!(!pics.iter().any(|p| p.contains("logo") || p.ends_with(".emf")));
        assert!(document_pictures(Cursor::new(&bytes), "pptx").unwrap().is_empty(), "pptx reads ppt/media");
        assert!(document_pictures(Cursor::new(&bytes), "xlsx").unwrap().is_empty());
    }
}
