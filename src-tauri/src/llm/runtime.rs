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

/// Release asset base name (without extension) for a variant.
pub fn asset_stem(variant: &str, tag: &str) -> Option<String> {
    let platform = match variant {
        VARIANT_MACOS_ARM64 => "macos-arm64",
        VARIANT_MACOS_X64 => "macos-x64",
        VARIANT_WIN_CPU => "win-cpu-x64",
        VARIANT_WIN_VULKAN => "win-vulkan-x64",
        VARIANT_LINUX_CPU => "ubuntu-x64",
        _ => return None,
    };
    Some(format!("llama-{tag}-bin-{platform}"))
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

/// Make the binary runnable: exec bit and (macOS) remove Gatekeeper quarantine. Best effort.
pub async fn prepare_binary(dir: &Path, binary: &Path) {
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
        let _ = tokio::process::Command::new("xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(dir)
            .output()
            .await;
    }
    let _ = (dir, binary);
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
    // Releases ship .zip; newer macOS/Linux builds may be .tar.gz — try both.
    let mut archive = None;
    let mut last_err = None;
    for ext in ["zip", "tar.gz"] {
        let spec = DownloadSpec {
            id: id.into(),
            label: label.clone(),
            url: asset_url(&stem, ext),
            dest: rt_dir.join(format!("{stem}.{ext}")),
            size: None,
            exact_size: false,
            sha256: None,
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
    prepare_binary(&dest, &binary).await;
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
