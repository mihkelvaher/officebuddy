//! Curated model catalog (no live Hugging Face search) + "does it fit" logic.
//!
//! Fit formula adapted from Unsloth Studio: required = size * 1.15 + 1 GB (weights + activations +
//! KV cache at a few thousand tokens of context). Memory budget: Apple Silicon (unified memory,
//! Metal) ~70 % of RAM; otherwise half of RAM (CPU inference, other apps need the rest).

use super::hardware::Hardware;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    Chat,
    Embed,
}

impl ModelRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelRole::Chat => "chat",
            ModelRole::Embed => "embed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fit {
    Great,
    Ok,
    Slow,
    TooBig,
}

impl Fit {
    pub fn label(self) -> &'static str {
        match self {
            Fit::Great => "Runs well on this computer",
            Fit::Ok => "Will work, uses much of the memory",
            Fit::Slow => "Will work, a bit slow",
            Fit::TooBig => "Too large for this computer",
        }
    }
}

/// An optional extra file that comes with a model (the image projector of the embedding model).
pub struct Companion {
    pub file: &'static str,
    pub size_bytes: u64,
    pub sha256: Option<&'static str>,
}

/// Image projector for EmbeddingGemma 2: vision (+ audio) encoder, needed to embed pictures.
/// From https://huggingface.co/api/models/ggml-org/embeddinggemma-2-GGUF/tree/main (LFS oid/size).
pub const EMBEDDINGGEMMA2_MMPROJ: Companion = Companion {
    file: "mmproj-embeddinggemma-2-Q8_0.gguf",
    size_bytes: 554_821_056,
    sha256: Some("0531309472a6bc6f4b146c3736eee7795ec9db1903c25490d3c937490cef6dd8"),
};

/// Memory the image projector adds while the search model runs (~0.9 GB of Q8 weights).
pub const MMPROJ_EXTRA_GB: f64 = 1.0;

/// Static catalog entry.
pub struct Entry {
    pub id: &'static str,
    pub role: ModelRole,
    pub name: &'static str,
    pub name_et: &'static str,
    pub description: &'static str,
    pub description_et: &'static str,
    pub repo: &'static str,
    pub file: &'static str,
    /// Exact when `sha256` is Some, otherwise approximate (from the HF listing).
    pub size_bytes: u64,
    pub sha256: Option<&'static str>,
    /// Default pick for the role when nothing better is recommended.
    pub default: bool,
    /// Optional image projector (`--mmproj`) for "Search images too".
    pub mmproj: Option<Companion>,
}

pub const CATALOG: &[Entry] = &[
    Entry {
        id: "gemma-4-e2b-qat-q4",
        role: ModelRole::Chat,
        name: "Gemma 4 E2B (small, fast)",
        name_et: "Gemma 4 E2B (väike ja kiire)",
        description: "Google's small assistant model. Quick answers, works on most laptops (8 GB memory is enough).",
        description_et: "Vastab kiiresti ja sobib enamikule sülearvutitele. Piisab 8 GB mälust.",
        repo: "unsloth/gemma-4-E2B-it-qat-GGUF",
        file: "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf",
        size_bytes: 2_620_000_000, // approximate
        sha256: None,
        default: true,
        mmproj: None,
    },
    Entry {
        id: "gemma-4-e4b-q4",
        role: ModelRole::Chat,
        name: "Gemma 4 E4B (smarter)",
        name_et: "Gemma 4 E4B (nutikam abiline)",
        description: "Larger version: better answers and writing, but slower. Needs 16 GB memory.",
        description_et: "Annab põhjalikumaid vastuseid ja aitab tekste kirjutada. Vastamine võtab veidi kauem aega. Vajab 16 GB mälu.",
        repo: "unsloth/gemma-4-E4B-it-GGUF",
        file: "gemma-4-E4B-it-Q4_K_M.gguf",
        size_bytes: 4_980_000_000, // approximate
        sha256: None,
        default: false,
        mmproj: None,
    },
    Entry {
        id: "embeddinggemma-2-q8",
        role: ModelRole::Embed,
        name: "EmbeddingGemma 2 (search by meaning)",
        name_et: "Dokumendiotsing tähenduse järgi",
        description: "Lets search find documents by meaning, not just exact words. Small download.",
        description_et: "Leiab dokumendi ka siis, kui kasutad otsingus teisi sõnu. Allalaaditav fail on väike.",
        repo: "ggml-org/embeddinggemma-2-GGUF",
        file: "embeddinggemma-2-Q8_0.gguf",
        size_bytes: 309_855_456,
        sha256: Some("2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135"),
        default: true,
        mmproj: Some(EMBEDDINGGEMMA2_MMPROJ),
    },
    Entry {
        id: "embeddinggemma-2-q4-lite",
        role: ModelRole::Embed,
        name: "EmbeddingGemma 2 Lite",
        name_et: "Dokumendiotsing väiksema mäluga arvutile",
        description: "Even smaller meaning-search model for computers with little memory. Slightly less accurate.",
        description_et: "Otsib dokumente tähenduse järgi ja sobib väiksema mäluga arvutile. Otsingutulemused võivad olla veidi vähem täpsed.",
        repo: "unsloth/embeddinggemma-2-GGUF",
        file: "embeddinggemma-2-UD-Q4_K_XL.gguf",
        size_bytes: 176_000_000, // approximate
        sha256: None,
        default: false,
        mmproj: None,
    },
];

pub fn find(id: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.id == id)
}

pub fn find_by_file(file_name: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.file.eq_ignore_ascii_case(file_name))
}

pub fn download_url(e: &Entry) -> String {
    file_url(e, e.file)
}

/// Download URL of another file in the entry's repository (e.g. its image projector).
pub fn file_url(e: &Entry, file: &str) -> String {
    format!("https://huggingface.co/{}/resolve/main/{}", e.repo, file)
}

/// The catalog entry whose image projector has this file name.
pub fn find_by_mmproj_file(file_name: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.mmproj.as_ref().is_some_and(|m| m.file.eq_ignore_ascii_case(file_name)))
}

/// Is this file name an image projector (`mmproj*.gguf`)?
pub fn is_mmproj_name(file_name: &str) -> bool {
    let n = file_name.to_ascii_lowercase();
    n.starts_with("mmproj") && n.ends_with(".gguf")
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// GB of memory a GGUF needs when loaded.
pub fn required_gb(size_bytes: u64) -> f64 {
    size_bytes as f64 / GIB * 1.15 + 1.0
}

/// Above this share of RAM a model pushes the computer into swapping (the system, browser and
/// Office need the rest; on 8 GB Macs Metal's working-set limit is about this too), so it is
/// "too large" rather than "slow". On an 8 GB laptop Gemma 4 E4B (~6.3 GB loaded) is too large.
const SWAP_LIMIT: f64 = 0.70;

/// Pure fit classifier. `unified` = Apple Silicon (Metal, unified memory). `accelerated` = any GPU.
pub fn fit(size_bytes: u64, ram_gb: f64, unified: bool, accelerated: bool) -> Fit {
    if ram_gb <= 0.0 {
        return Fit::Ok;
    }
    let required = required_gb(size_bytes);
    let budget = if unified { ram_gb * 0.70 } else { ram_gb * 0.50 };
    let f = if required <= budget * 0.8 {
        Fit::Great
    } else if required <= budget {
        Fit::Ok
    } else if required <= ram_gb * SWAP_LIMIT {
        Fit::Slow
    } else {
        Fit::TooBig
    };
    // Without a GPU, big models answer slowly even when they fit.
    if !accelerated && f == Fit::Great && size_bytes as f64 / GIB > 4.0 {
        return Fit::Ok;
    }
    f
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogCompanion {
    pub file: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    pub id: String,
    pub role: ModelRole,
    pub name: String,
    pub name_et: String,
    pub description: String,
    pub description_et: String,
    pub repo: String,
    pub file: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub fit: Fit,
    pub fit_label: String,
    pub recommended: bool,
    pub installed: bool,
    pub mmproj: Option<CatalogCompanion>,
}

/// Catalog id recommended for this hardware and role.
pub fn recommend(role: ModelRole, ram_gb: f64, unified: bool, accelerated: bool) -> &'static str {
    match role {
        ModelRole::Chat => {
            let e4b = find("gemma-4-e4b-q4").unwrap();
            if accelerated && ram_gb >= 15.5 && fit(e4b.size_bytes, ram_gb, unified, accelerated) == Fit::Great {
                "gemma-4-e4b-q4"
            } else {
                "gemma-4-e2b-qat-q4"
            }
        }
        ModelRole::Embed => {
            if ram_gb > 0.0 && ram_gb < 6.0 {
                "embeddinggemma-2-q4-lite"
            } else {
                "embeddinggemma-2-q8"
            }
        }
    }
}

pub fn build(hw: &Hardware, models_dir: &Path) -> Vec<CatalogModel> {
    let unified = hw.unified_memory();
    let accelerated = hw.acceleration != super::hardware::Acceleration::Cpu;
    CATALOG
        .iter()
        .map(|e| {
            let f = fit(e.size_bytes, hw.ram_gb, unified, accelerated);
            CatalogModel {
                id: e.id.into(),
                role: e.role,
                name: e.name.into(),
                name_et: e.name_et.into(),
                description: e.description.into(),
                description_et: e.description_et.into(),
                repo: e.repo.into(),
                file: e.file.into(),
                size_bytes: e.size_bytes,
                sha256: e.sha256.map(String::from),
                fit: f,
                fit_label: f.label().into(),
                recommended: recommend(e.role, hw.ram_gb, unified, accelerated) == e.id,
                installed: models_dir.join(e.file).is_file(),
                mmproj: e.mmproj.as_ref().map(|m| CatalogCompanion {
                    file: m.file.into(),
                    size_bytes: m.size_bytes,
                    sha256: m.sha256.map(String::from),
                    installed: models_dir.join(m.file).is_file(),
                }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    const E2B: u64 = 2_620_000_000;
    const E4B: u64 = 4_980_000_000;
    const EMB: u64 = 309_855_456;

    #[test]
    fn required_formula() {
        let r = required_gb(1024 * 1024 * 1024);
        assert!((r - 2.15).abs() < 1e-9);
    }

    #[test]
    fn fit_mac() {
        assert_eq!(fit(E2B, 8.0, true, true), Fit::Great);
        assert_eq!(fit(E4B, 8.0, true, true), Fit::TooBig, "would swap");
        assert_eq!(fit(E4B, 16.0, true, true), Fit::Great);
        assert_eq!(fit(EMB, 8.0, true, true), Fit::Great);
    }

    #[test]
    fn fit_windows_cpu() {
        assert_eq!(fit(E2B, 8.0, false, false), Fit::Ok);
        assert_eq!(fit(E4B, 8.0, false, false), Fit::TooBig, "would swap");
        assert_eq!(fit(E4B, 12.0, false, false), Fit::Slow);
        assert_eq!(fit(E2B, 16.0, false, false), Fit::Great);
        assert_eq!(fit(E4B, 16.0, false, false), Fit::Ok); // CPU big-model penalty
        assert_eq!(fit(E2B, 4.0, false, false), Fit::TooBig);
        assert_eq!(fit(E4B, 4.0, false, false), Fit::TooBig);
    }

    #[test]
    fn recommendations() {
        assert_eq!(recommend(ModelRole::Chat, 8.0, true, true), "gemma-4-e2b-qat-q4");
        assert_eq!(recommend(ModelRole::Chat, 16.0, true, true), "gemma-4-e4b-q4");
        assert_eq!(recommend(ModelRole::Chat, 16.0, false, false), "gemma-4-e2b-qat-q4");
        assert_eq!(recommend(ModelRole::Chat, 32.0, false, false), "gemma-4-e2b-qat-q4");
        assert_eq!(recommend(ModelRole::Embed, 8.0, false, false), "embeddinggemma-2-q8");
        assert_eq!(recommend(ModelRole::Embed, 4.0, false, false), "embeddinggemma-2-q4-lite");
    }

    #[test]
    fn catalog_exposes_estonian_names_and_descriptions() {
        let hw = Hardware {
            os: "windows".into(),
            arch: "x86_64".into(),
            cpu_name: String::new(),
            cores: 4,
            ram_gb: 8.0,
            free_ram_gb: 4.0,
            gpu: None,
            gpus: vec![],
            acceleration: crate::llm::hardware::Acceleration::Cpu,
            free_disk_gb: 32.0,
            summary: String::new(),
        };
        for model in build(&hw, Path::new(".")) {
            let entry = find(&model.id).unwrap();
            let json = serde_json::to_value(model).unwrap();
            assert!(!entry.name_et.is_empty() && !entry.description_et.is_empty());
            assert_eq!(json["nameEt"], entry.name_et);
            assert_eq!(json["descriptionEt"], entry.description_et);
        }
    }

    #[test]
    fn catalog_sane() {
        for role in [ModelRole::Chat, ModelRole::Embed] {
            assert_eq!(CATALOG.iter().filter(|e| e.role == role && e.default).count(), 1);
        }
        assert!(CATALOG.iter().all(|e| e.file.ends_with(".gguf") && !e.file.contains("F16")));
        assert_eq!(
            download_url(find("embeddinggemma-2-q8").unwrap()),
            "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/main/embeddinggemma-2-Q8_0.gguf"
        );
        let e = find("embeddinggemma-2-q8").unwrap();
        let m = e.mmproj.as_ref().unwrap();
        assert_eq!(
            file_url(e, m.file),
            "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/main/mmproj-embeddinggemma-2-Q8_0.gguf"
        );
        assert!(m.sha256.is_some_and(|h| h.len() == 64) && !m.file.contains("F16"));
        assert!(is_mmproj_name(m.file) && !is_mmproj_name(e.file));
        assert_eq!(find_by_mmproj_file("MMPROJ-embeddinggemma-2-Q8_0.gguf").unwrap().id, e.id);
        assert!(CATALOG.iter().filter(|e| e.role == ModelRole::Chat).all(|e| e.mmproj.is_none()));
    }
}
