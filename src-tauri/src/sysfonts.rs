//! Fonts installed on this computer that the Word editor may use for exact layout.
//!
//! Only Microsoft's Aptos family (the Office default since 2023) is looked up. It cannot be
//! bundled (© Microsoft; redistribution needs a licence), but Microsoft offers it as a free
//! download, and a font the user installed in the system font folders may be used by any app
//! for drawing text. Office's private cloud-font cache is deliberately not read. Without an
//! installed Aptos the editor falls back to Carlito (Calibri's widths), as older Word does.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Families we serve from installed fonts (lower case prefix).
const FAMILY_PREFIX: &str = "aptos";
/// Font files larger than this are ignored (Aptos faces are ~0.3–1 MB).
const MAX_FONT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemFace {
    /// Index for [`read_system_font`].
    pub id: usize,
    /// Family name as a document would name it (e.g. "Aptos", "Aptos SemiBold").
    pub family: String,
    pub weight: u16,
    pub italic: bool,
}

#[derive(Debug, Clone)]
struct Face {
    path: PathBuf,
    /// Typographic family (name ID 16, e.g. "Aptos") and legacy family (name ID 1, e.g. "Aptos SemiBold").
    typographic: Option<String>,
    legacy: Option<String>,
    weight: u16,
    bold: bool,
    italic: bool,
}

fn font_dirs() -> Vec<PathBuf> {
    let env = |v: &str| std::env::var_os(v).filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut d = Vec::new();
    if cfg!(target_os = "macos") {
        if let Some(h) = env("HOME") {
            d.push(h.join("Library/Fonts"));
        }
        d.push("/Library/Fonts".into());
        d.push("/System/Library/Fonts".into());
        d.push("/System/Library/Fonts/Supplemental".into());
    } else if cfg!(windows) {
        if let Some(w) = env("WINDIR") {
            d.push(w.join("Fonts"));
        }
        if let Some(l) = env("LOCALAPPDATA") {
            d.push(l.join("Microsoft/Windows/Fonts"));
        }
    } else {
        if let Some(h) = env("HOME") {
            d.push(h.join(".local/share/fonts"));
            d.push(h.join(".fonts"));
        }
        d.push("/usr/share/fonts".into());
        d.push("/usr/local/share/fonts".into());
    }
    d
}

fn is_font_file(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
}

fn name(face: &ttf_parser::Face, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == id && n.is_unicode())
        .find_map(|n| n.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Parse one font file; None unless it is an Aptos face.
fn parse(path: &Path, data: &[u8]) -> Option<Face> {
    let f = ttf_parser::Face::parse(data, 0).ok()?;
    let typographic = name(&f, ttf_parser::name_id::TYPOGRAPHIC_FAMILY);
    let legacy = name(&f, ttf_parser::name_id::FAMILY);
    let ours = |n: &Option<String>| n.as_ref().is_some_and(|n| n.to_lowercase().starts_with(FAMILY_PREFIX));
    if !ours(&typographic) && !ours(&legacy) {
        return None;
    }
    Some(Face {
        path: path.to_path_buf(),
        typographic,
        legacy,
        weight: f.weight().to_number(),
        bold: f.is_bold(),
        italic: f.is_italic() || f.is_oblique(),
    })
}

fn scan(dirs: &[PathBuf]) -> Vec<Face> {
    let mut out = Vec::new();
    for dir in dirs {
        // Only files whose name mentions the family: font folders hold thousands of files.
        for e in walkdir::WalkDir::new(dir).max_depth(3).into_iter().filter_map(|e| e.ok()) {
            let p = e.path();
            let fname = e.file_name().to_string_lossy().to_lowercase();
            if !e.file_type().is_file() || !fname.contains(FAMILY_PREFIX) || !is_font_file(p) {
                continue;
            }
            if e.metadata().map(|m| m.len() > MAX_FONT_BYTES).unwrap_or(true) {
                continue;
            }
            if let Some(face) = std::fs::read(p).ok().and_then(|d| parse(p, &d)) {
                out.push(face);
            }
        }
    }
    out
}

fn installed() -> &'static [Face] {
    static FACES: OnceLock<Vec<Face>> = OnceLock::new();
    FACES.get_or_init(|| scan(&font_dirs()))
}

/// Faces serving the requested families: a face counts under its typographic family with its
/// real weight, and under its legacy family (Word names "Aptos SemiBold" etc.) as regular/bold.
fn faces_for(all: &[Face], families: &[String]) -> Vec<SystemFace> {
    let mut out = Vec::new();
    for fam in families {
        let want = fam.trim().to_lowercase();
        if !want.starts_with(FAMILY_PREFIX) {
            continue;
        }
        for (id, f) in all.iter().enumerate() {
            let is = |n: &Option<String>| n.as_ref().is_some_and(|n| n.to_lowercase() == want);
            let weight = if is(&f.typographic) {
                f.weight
            } else if is(&f.legacy) {
                if f.bold { 700 } else { 400 }
            } else {
                continue;
            };
            let face = SystemFace { id, family: fam.trim().to_string(), weight, italic: f.italic };
            if !out.iter().any(|o: &SystemFace| o.family == face.family && o.weight == face.weight && o.italic == face.italic) {
                out.push(face);
            }
        }
    }
    out
}

/// Installed faces for the given font families (only Aptos families are served).
#[tauri::command]
pub async fn system_font_faces(families: Vec<String>) -> Vec<SystemFace> {
    let families: Vec<String> = families.into_iter().take(64).collect();
    tauri::async_runtime::spawn_blocking(move || faces_for(installed(), &families)).await.unwrap_or_default()
}

/// Bytes of a face returned by [`system_font_faces`] (only those: never an arbitrary path).
#[tauri::command]
pub async fn read_system_font(id: usize) -> Result<tauri::ipc::Response, String> {
    let path = installed().get(id).map(|f| f.path.clone()).ok_or("Unknown font")?;
    tauri::async_runtime::spawn_blocking(move || std::fs::read(path))
        .await
        .map_err(|e| e.to_string())?
        .map(tauri::ipc::Response::new)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(t: Option<&str>, l: Option<&str>, weight: u16, bold: bool, italic: bool) -> Face {
        Face { path: "x".into(), typographic: t.map(Into::into), legacy: l.map(Into::into), weight, bold, italic }
    }

    #[test]
    fn maps_typographic_and_legacy_names() {
        let all = vec![
            face(None, Some("Aptos"), 400, false, false),
            face(None, Some("Aptos"), 700, true, true),
            face(Some("Aptos"), Some("Aptos SemiBold"), 600, false, false),
        ];
        let r = faces_for(&all, &["aptos".into(), "Aptos SemiBold".into(), "Calibri".into()]);
        let v: Vec<_> = r.iter().map(|f| (f.family.as_str(), f.weight, f.italic, f.id)).collect();
        assert_eq!(v, vec![("aptos", 400, false, 0), ("aptos", 700, true, 1), ("aptos", 600, false, 2), ("Aptos SemiBold", 400, false, 2)]);
    }

    #[test]
    fn scan_ignores_non_fonts_and_other_families() {
        let dir = std::env::temp_dir().join(format!("ob-fonts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Aptos.ttf"), b"not a font").unwrap();
        std::fs::write(dir.join("aptos-notes.txt"), b"x").unwrap();
        assert!(scan(&[dir.clone()]).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
