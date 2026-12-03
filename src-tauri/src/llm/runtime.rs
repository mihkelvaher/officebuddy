//! llama.cpp `llama-server` runtime: pinned prebuilt release, install (download + unzip),
//! discovery, user-provided binary, and command-line construction.

use super::download::{self, DlError, DownloadProgress, DownloadSpec};
use crate::paths::DataPaths;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Pinned llama.cpp release. EmbeddingGemma 2 needs >= b11452.
pub const LLAMA_CPP_TAG: &str = "b11461";

pub const VARIANT_MACOS_ARM64: &str = "macos-arm64-metal";
pub const VARIANT_MACOS_X64: &str = "macos-x64-cpu";
pub const VARIANT_WIN_CPU: &str = "win-x64-cpu";
/// Opt-in GPU build for Windows (not the default yet).
pub const VARIANT_WIN_VULKAN: &str = "win-x64-vulkan";
pub const VARIANT_LINUX_CPU: &str = "linux-x64-cpu";
pub const VARIANT_CUSTOM: &str = "custom";

const CONFIG_FILE: &str = "runtime.json";

pub fn default_variant() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") { VARIANT_MACOS_ARM64 } else { VARIANT_MACOS_X64 }
    } else if cfg!(target_os = "windows") {
        VARIANT_WIN_CPU
    } else {
        VARIANT_LINUX_CPU
    }
}

/// A prebuilt llama.cpp release asset for one variant.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeAsset {
    pub variant: &'static str,
    /// Platform part of the asset name: `llama-<tag>-bin-<platform>.zip`.
    pub platform: &'static str,
    /// SHA-256 of the `.zip` asset for [`LLAMA_CPP_TAG`]. When Some, the download is verified
    /// and only the .zip is accepted.
    pub sha256: Option<&'static str>,
}

// TODO: fill in the SHA-256 of each pinned asset (from the GitHub release page / `shasum -a 256`)
// whenever LLAMA_CPP_TAG changes. They were left None because this build had no network access.
pub const RUNTIME_ASSETS: &[RuntimeAsset] = &[
    RuntimeAsset { variant: VARIANT_MACOS_ARM64, platform: "macos-arm64", sha256: None },
    RuntimeAsset { variant: VARIANT_MACOS_X64, platform: "macos-x64", sha256: None },
    RuntimeAsset { variant: VARIANT_WIN_CPU, platform: "win-cpu-x64", sha256: None },
    RuntimeAsset { variant: VARIANT_WIN_VULKAN, platform: "win-vulkan-x64", sha256: None },
    RuntimeAsset { variant: VARIANT_LINUX_CPU, platform: "ubuntu-x64", sha256: None },
];

pub fn asset(variant: &str) -> Option<&'static RuntimeAsset> {
    RUNTIME_ASSETS.iter().find(|a| a.variant == variant)
}

/// Release asset base name (without extension) for a variant.
pub fn asset_stem(variant: &str, tag: &str) -> Option<String> {
    asset(variant).map(|a| format!("llama-{tag}-bin-{}", a.platform))
}

pub fn asset_url(stem: &str, ext: &str) -> String {
    format!("https://github.com/ggml-org/llama.cpp/releases/download/{LLAMA_CPP_TAG}/{stem}.{ext}")
}

pub fn binary_name() -> &'static str {
    if cfg!(windows) { "llama-server.exe" } else { "llama-server" }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfig {
    /// Absolute, or relative to the data dir.
    pub binary: String,
    pub variant: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeInfo {
    pub binary: PathBuf,
    pub variant: String,
    pub version: Option<String>,
}

impl RuntimeInfo {
    /// GPU offload: everything for GPU builds, nothing for CPU builds.
    pub fn gpu_layers(&self) -> u32 {
        if self.variant.contains("cpu") { 0 } else { 999 }
    }
}

fn config_path(paths: &DataPaths) -> PathBuf {
    paths.runtime().join(CONFIG_FILE)
}

pub fn write_config(paths: &DataPaths, info: &RuntimeInfo) -> anyhow::Result<()> {
    let cfg = RuntimeConfig {
        binary: super::relativize(&paths.root, &info.binary),
        variant: info.variant.clone(),
        version: info.version.clone(),
    };
    std::fs::create_dir_all(paths.runtime())?;
    let p = config_path(paths);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&cfg)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Find the configured (or default-variant) llama-server.
pub fn find(paths: &DataPaths) -> Option<RuntimeInfo> {
    if let Some(cfg) = std::fs::read_to_string(config_path(paths))
        .ok()
        .and_then(|s| serde_json::from_str::<RuntimeConfig>(&s).ok())
    {
        let bin = super::resolve_model_path(&paths.root, &cfg.binary);
        if bin.is_file() {
            return Some(RuntimeInfo { binary: bin, variant: cfg.variant, version: cfg.version });
        }
    }
    let v = default_variant();
    let bin = find_server_binary(&paths.runtime().join(v))?;
    Some(RuntimeInfo { binary: bin, variant: v.into(), version: None })
}

/// Search a directory tree for the llama-server binary (shallowest match).
pub fn find_server_binary(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    walkdir::WalkDir::new(dir)
        .max_depth(5)
        .sort_by_key(|e| e.depth())
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.file_name().to_string_lossy() == binary_name())
        .map(|e| e.into_path())
        .min_by_key(|p| p.components().count())
}

/// "version: 11461 (4d756bc7)" → "b11461".
pub fn parse_version(out: &str) -> Option<String> {
    for line in out.lines() {
        if let Some(rest) = line.trim().strip_prefix("version:") {
            let num = rest.trim().split_whitespace().next()?;
            if num.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("b{num}"));
            }
            return Some(num.to_string());
        }
    }
    None
}

pub fn no_window(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub async fn probe_version(binary: &Path) -> Option<String> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--version").stdin(std::process::Stdio::null()).kill_on_drop(true);
    if let Some(dir) = binary.parent() {
        cmd.current_dir(dir);
    }
    no_window(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await.ok()?.ok()?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    parse_version(&text)
}

/// Is this a shared library llama-server loads (ggml backends, libllama, Metal shaders)?
pub fn is_runtime_lib(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".dylib") || n.ends_with(".dll") || n.ends_with(".so") || n.contains(".so.") || n.ends_with(".metallib")
}

/// The shared libraries next to `binary` (same folder only, not recursive).
pub fn sibling_libs(binary: &Path) -> Vec<PathBuf> {
    let Some(dir) = binary.parent() else { return vec![] };
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_file() || t.is_symlink()).unwrap_or(false))
                .filter(|e| is_runtime_lib(&e.file_name().to_string_lossy()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Make the binary runnable: exec bit, and on macOS remove the Gatekeeper quarantine flag from
/// exactly the given files (the binary and the libraries it loads) — never recursively from a
/// folder, which could silently un-quarantine unrelated downloads. Best effort.
pub async fn prepare_binary(binary: &Path, libs: &[PathBuf]) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(binary) {
            let mut p = meta.permissions();
            p.set_mode(p.mode() | 0o755);
            let _ = std::fs::set_permissions(binary, p);
        }
    }
    #[cfg(target_os = "macos")]
    {
        for f in std::iter::once(binary).chain(libs.iter().map(PathBuf::as_path)) {
            let _ = tokio::process::Command::new("xattr").args(["-d", "com.apple.quarantine"]).arg(f).output().await;
        }
    }
    let _ = (binary, libs);
}

/// Copy a user-chosen llama-server (and the shared libraries in its folder) into
/// `runtime/custom/`, so the app runs its own copy: nothing outside the data folder gets its
/// quarantine flag removed, and later changes to the original folder don't affect the app.
/// Returns the copied binary and libraries.
pub fn copy_custom_runtime(paths: &DataPaths, binary: &Path) -> anyhow::Result<(PathBuf, Vec<PathBuf>)> {
    let dest = paths.runtime().join(VARIANT_CUSTOM);
    let src_dir = binary.parent().ok_or_else(|| anyhow::anyhow!("Please choose the llama-server program."))?;
    let name = binary.file_name().ok_or_else(|| anyhow::anyhow!("Please choose the llama-server program."))?;
    let same = matches!((std::fs::canonicalize(src_dir), std::fs::canonicalize(&dest)), (Ok(a), Ok(b)) if a == b);
    if same {
        // already our copy (chosen again)
        let bin = dest.join(name);
        let libs = sibling_libs(&bin);
        return Ok((bin, libs));
    }
    let staging = paths.runtime().join(format!("{VARIANT_CUSTOM}.tmp"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;
    let copy_all = || -> anyhow::Result<()> {
        std::fs::copy(binary, staging.join(name))?;
        for lib in sibling_libs(binary) {
            if let Some(n) = lib.file_name() {
                std::fs::copy(&lib, staging.join(n))?; // follows symlinks: copies the real library
            }
        }
        Ok(())
    };
    if let Err(e) = copy_all() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(&staging, &dest)?;
    let bin = dest.join(name);
    let libs = sibling_libs(&bin);
    Ok((bin, libs))
}

fn extract_zip(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        // ditto keeps symlinks (dylib links) and permissions.
        let ok = std::process::Command::new("ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(dest)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Ok(());
        }
    }
    let f = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(f)?;
    zip.extract(dest)?;
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    let mut cmd = std::process::Command::new("tar");
    cmd.arg("-xzf").arg(archive).arg("-C").arg(dest);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let st = cmd.status()?;
    anyhow::ensure!(st.success(), "could not unpack {}", archive.display());
    Ok(())
}

/// Download + unpack the pinned build for `variant`; writes runtime.json.
pub async fn install(
    paths: &DataPaths,
    http: &reqwest::Client,
    variant: &str,
    id: &str,
    cancel: &CancellationToken,
    report: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<RuntimeInfo, DlError> {
    let stem = asset_stem(variant, LLAMA_CPP_TAG)
        .ok_or_else(|| DlError::Failed(format!("No AI engine build is available for this computer ({variant}).")))?;
    let rt_dir = paths.runtime();
    let label = "AI engine (llama.cpp)".to_string();
    let sha256 = asset(variant).and_then(|a| a.sha256);
    // Releases ship .zip; newer macOS/Linux builds may be .tar.gz — try both (only the
    // verified .zip when a checksum is pinned).
    let exts: &[&str] = if sha256.is_some() { &["zip"] } else { &["zip", "tar.gz"] };
    let mut archive = None;
    let mut last_err = None;
    for &ext in exts {
        let spec = DownloadSpec {
            id: id.into(),
            label: label.clone(),
            url: asset_url(&stem, ext),
            dest: rt_dir.join(format!("{stem}.{ext}")),
            size: None,
            exact_size: false,
            sha256: if ext == "zip" { sha256.map(String::from) } else { None },
        };
        match download::download(http, &spec, cancel, report).await {
            Ok(p) => {
                archive = Some((p, ext));
                break;
            }
            Err(DlError::Cancelled) => return Err(DlError::Cancelled),
            Err(e) => last_err = Some(e),
        }
    }
    let (archive, ext) = archive.ok_or_else(|| last_err.unwrap_or(DlError::Failed("download failed".into())))?;
    report(DownloadProgress {
        id: id.into(),
        label: label.clone(),
        received: 0,
        total: 0,
        state: download::DlState::Verifying,
        error: None,
    });
    let dest = rt_dir.join(variant);
    let (a2, d2) = (archive.clone(), dest.clone());
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        if d2.exists() {
            std::fs::remove_dir_all(&d2)?;
        }
        std::fs::create_dir_all(&d2)?;
        if ext == "zip" { extract_zip(&a2, &d2) } else { extract_tar_gz(&a2, &d2) }
    })
    .await
    .map_err(|e| DlError::Failed(e.to_string()))?;
    let _ = std::fs::remove_file(&archive);
    res.map_err(|e| DlError::Failed(format!("Could not unpack the AI engine: {e}")))?;
    let binary = find_server_binary(&dest)
        .ok_or_else(|| DlError::Failed("The AI engine package did not contain llama-server.".into()))?;
    let libs = sibling_libs(&binary);
    prepare_binary(&binary, &libs).await;
    let version = probe_version(&binary).await.or_else(|| Some(LLAMA_CPP_TAG.into()));
    let info = RuntimeInfo { binary, variant: variant.into(), version };
    write_config(paths, &info).map_err(|e| DlError::Failed(e.to_string()))?;
    Ok(info)
}

/// Free localhost TCP port.
pub fn free_port() -> std::io::Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

pub fn chat_args(model: &Path, port: u16, ctx: u32, threads: usize, ngl: u32) -> Vec<String> {
    vec![
        s("-m"), model.to_string_lossy().into_owned(),
        s("--host"), s("127.0.0.1"), s("--port"), s(port),
        s("--jinja"),
        s("-c"), s(ctx.max(2048)),
        s("--flash-attn"), s("on"),
        s("--no-webui"),
        s("-ngl"), s(ngl),
        s("--threads"), s(threads.max(1)),
        s("--parallel"), s(1),
        s("--cache-type-k"), s("q8_0"),
        s("--cache-type-v"), s("q8_0"),
    ]
}

/// `-c 8192` with `--parallel 4` gives each slot 2048 tokens (one EmbeddingGemma input of up to
/// 2048 tokens per slot even when the KV cache is not unified).
pub fn embed_args(model: &Path, port: u16, threads: usize, ngl: u32) -> Vec<String> {
    vec![
        s("-m"), model.to_string_lossy().into_owned(),
        s("--embedding"),
        s("--pooling"), s("mean"),
        s("-c"), s(8192),
        s("-b"), s(2048),
        s("-ub"), s(2048),
        s("--parallel"), s(4),
        s("--host"), s("127.0.0.1"), s("--port"), s(port),
        s("--no-webui"),
        s("-ngl"), s(ngl),
        s("--threads"), s(threads.clamp(1, 8)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets() {
        assert_eq!(
            asset_url(&asset_stem(VARIANT_MACOS_ARM64, LLAMA_CPP_TAG).unwrap(), "zip"),
            "https://github.com/ggml-org/llama.cpp/releases/download/b11461/llama-b11461-bin-macos-arm64.zip"
        );
        assert_eq!(asset_stem(VARIANT_WIN_CPU, "b1").unwrap(), "llama-b1-bin-win-cpu-x64");
        assert_eq!(asset_stem(VARIANT_WIN_VULKAN, "b1").unwrap(), "llama-b1-bin-win-vulkan-x64");
        assert!(asset_stem("custom", "b1").is_none());
        for a in RUNTIME_ASSETS {
            assert!(a.sha256.is_none_or(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())), "{}", a.variant);
        }
        assert!(asset(default_variant()).is_some());
    }

    #[test]
    fn custom_runtime_is_copied_with_its_libraries() {
        let base = std::env::temp_dir().join(format!("ob-rt-{}", uuid::Uuid::new_v4()));
        let user = base.join("user").join("llama");
        std::fs::create_dir_all(user.join("sub")).unwrap();
        let bin = user.join(binary_name());
        std::fs::write(&bin, "bin").unwrap();
        for f in ["libllama.dylib", "ggml-cpu.dll", "libggml.so.1", "default.metallib", "README.md", "sub/libdeep.dylib"] {
            std::fs::write(user.join(f), "x").unwrap();
        }
        let paths = DataPaths { root: base.join("data") };
        let (copied, libs) = copy_custom_runtime(&paths, &bin).unwrap();
        assert_eq!(copied, paths.runtime().join(VARIANT_CUSTOM).join(binary_name()));
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "bin");
        let names: Vec<String> = libs.iter().map(|l| l.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["default.metallib", "ggml-cpu.dll", "libggml.so.1", "libllama.dylib"]);
        assert!(!paths.runtime().join(VARIANT_CUSTOM).join("README.md").exists());
        // choosing the copy again keeps it
        let (again, _) = copy_custom_runtime(&paths, &copied).unwrap();
        assert!(again.is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("load_backend: x\nversion: 11461 (4d756bc7)\nbuilt with clang").as_deref(), Some("b11461"));
        assert_eq!(parse_version("nothing"), None);
    }

    #[test]
    fn args() {
        let a = chat_args(Path::new("/m/x.gguf"), 5000, 8192, 4, 0);
        let j = a.join(" ");
        assert!(j.contains("--jinja") && j.contains("-c 8192") && j.contains("-ngl 0") && j.contains("--port 5000"));
        let e = embed_args(Path::new("/m/e.gguf"), 5001, 16, 999).join(" ");
        assert!(e.contains("--embedding --pooling mean") && e.contains("--threads 8") && e.contains("-ngl 999"));
        let gpu = RuntimeInfo { binary: "x".into(), variant: VARIANT_MACOS_ARM64.into(), version: None };
        assert_eq!(gpu.gpu_layers(), 999);
        let cpu = RuntimeInfo { binary: "x".into(), variant: VARIANT_WIN_CPU.into(), version: None };
        assert_eq!(cpu.gpu_layers(), 0);
    }

    /// Flags checked against llama.cpp's server (`llama-server --help`, b6xxx+ syntax): every
    /// value flag is followed by its value and nothing is repeated.
    #[test]
    fn args_match_llama_server_flags() {
        fn value<'a>(a: &'a [String], flag: &str) -> Option<&'a str> {
            a.iter().position(|x| x == flag).and_then(|i| a.get(i + 1)).map(String::as_str)
        }
        fn no_dupes(a: &[String]) {
            let flags: Vec<&String> = a.iter().filter(|x| x.starts_with('-')).collect();
            let set: std::collections::HashSet<_> = flags.iter().collect();
            assert_eq!(flags.len(), set.len(), "{a:?}");
        }
        let c = chat_args(Path::new("/m/gemma.gguf"), 5000, 1024, 0, 0);
        no_dupes(&c);
        assert_eq!(value(&c, "-m"), Some("/m/gemma.gguf"));
        assert_eq!(value(&c, "--host"), Some("127.0.0.1"));
        assert_eq!(value(&c, "-c"), Some("2048"), "context floor");
        assert_eq!(value(&c, "--flash-attn"), Some("on"), "new syntax takes on|off|auto");
        assert_eq!(value(&c, "--cache-type-k"), Some("q8_0"));
        assert_eq!(value(&c, "--cache-type-v"), Some("q8_0"), "quantized V cache needs flash attention on");
        assert_eq!(value(&c, "--parallel"), Some("1"));
        assert_eq!(value(&c, "--threads"), Some("1"));
        assert!(c.contains(&"--jinja".into()), "native tool calling uses the model's chat template");
        assert!(c.contains(&"--no-webui".into()));
        assert!(!c.contains(&"--embedding".into()));

        let e = embed_args(Path::new("/m/e.gguf"), 5001, 0, 0);
        no_dupes(&e);
        assert_eq!(value(&e, "--pooling"), Some("mean"), "EmbeddingGemma uses mean pooling");
        assert_eq!(value(&e, "-ub"), Some("2048"), "non-causal: a whole input must fit one ubatch");
        assert_eq!(value(&e, "-b"), Some("2048"));
        let (ctx, par): (u32, u32) = (value(&e, "-c").unwrap().parse().unwrap(), value(&e, "--parallel").unwrap().parse().unwrap());
        assert!(ctx / par >= 2048, "each slot holds one 2048-token input");
        assert!(e.contains(&"--embedding".into()) && e.contains(&"--no-webui".into()));
        assert!(!e.contains(&"--jinja".into()));
        assert_eq!(value(&e, "--threads"), Some("1"));
    }
}
