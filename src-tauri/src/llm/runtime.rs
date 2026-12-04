//! llama.cpp `llama-server` runtime: pinned prebuilt release, install (download + unzip),
//! discovery, user-provided binary, and command-line construction.

use super::download::{self, DlError, DownloadProgress, DownloadSpec};
use super::hardware::{self, Backend, VariantChoice};
use crate::paths::DataPaths;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Pinned llama.cpp release. EmbeddingGemma 2 needs >= b11452; image embeddings through
/// `/v1/embeddings` content parts and the pooled-embedding memory / flash-attention fixes need
/// >= b11619 (docs/research/multimodal-embeddings.md).
pub const LLAMA_CPP_TAG: &str = "b12870";

pub use super::hardware::variants::{
    LINUX_CPU as VARIANT_LINUX_CPU, LINUX_VULKAN as VARIANT_LINUX_VULKAN, MACOS_ARM64 as VARIANT_MACOS_ARM64,
    MACOS_X64 as VARIANT_MACOS_X64, WIN_CPU as VARIANT_WIN_CPU, WIN_CUDA12 as VARIANT_WIN_CUDA12,
    WIN_CUDA13 as VARIANT_WIN_CUDA13, WIN_VULKAN as VARIANT_WIN_VULKAN,
};
pub const VARIANT_CUSTOM: &str = "custom";

const CONFIG_FILE: &str = "runtime.json";

/// The CPU-only build for this platform (where `find` looks when runtime.json is missing).
pub fn default_variant() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") { VARIANT_MACOS_ARM64 } else { VARIANT_MACOS_X64 }
    } else if cfg!(target_os = "windows") {
        VARIANT_WIN_CPU
    } else {
        VARIANT_LINUX_CPU
    }
}

/// An extra archive unpacked into the same folder (e.g. the CUDA runtime DLLs).
#[derive(Debug, Clone, Copy)]
pub struct ExtraAsset {
    /// Full asset file name in the release.
    pub name: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// A prebuilt llama.cpp release asset for one variant.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeAsset {
    pub variant: &'static str,
    /// Platform part of the asset name: `llama-<tag>-bin-<platform>.<ext>`.
    pub platform: &'static str,
    /// "zip" (Windows) or "tar.gz" (macOS / Linux; releases ship no .zip for them).
    pub ext: &'static str,
    /// SHA-256 of the archive for [`LLAMA_CPP_TAG`] (GitHub release asset `digest`). When Some,
    /// the download is verified.
    pub sha256: Option<&'static str>,
    /// Archive size in bytes (for the disk-space check and progress).
    pub size: u64,
    pub extra: Option<ExtraAsset>,
}

impl RuntimeAsset {
    /// Total bytes to download.
    pub fn download_size(&self) -> u64 {
        self.size + self.extra.map(|e| e.size).unwrap_or(0)
    }
}

// SHA-256 and sizes from https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b12870
// (asset `digest` / `size`). Update all of them whenever LLAMA_CPP_TAG changes.
pub const RUNTIME_ASSETS: &[RuntimeAsset] = &[
    RuntimeAsset {
        variant: VARIANT_MACOS_ARM64,
        platform: "macos-arm64",
        ext: "tar.gz",
        sha256: Some("1851d7467a18c632bf720b7c99b2d32f181c51be6210e33e03ed6db8e8063660"),
        size: 16_968_473,
        extra: None,
    },
    RuntimeAsset {
        variant: VARIANT_MACOS_X64,
        platform: "macos-x64",
        ext: "tar.gz",
        sha256: Some("ab8b07000f395e02469dea9b842629492e839b943dd105bfe07ef49c03b2781e"),
        size: 12_700_844,
        extra: None,
    },
    RuntimeAsset {
        variant: VARIANT_WIN_CPU,
        platform: "win-cpu-x64",
        ext: "zip",
        sha256: Some("438a0cd2fb300cc5c98ca9297b7be1f28a9325580ba4aed303b26ee3dc7c1332"),
        size: 25_420_815,
        extra: None,
    },
    RuntimeAsset {
        variant: VARIANT_WIN_VULKAN,
        platform: "win-vulkan-x64",
        ext: "zip",
        sha256: Some("7f24623bb33948e04ca9310343cb9da4bc7c4a46e3993a58ff011d02ff201ed0"),
        size: 39_466_617,
        extra: None,
    },
    RuntimeAsset {
        variant: VARIANT_WIN_CUDA12,
        platform: "win-cuda-12.4-x64",
        ext: "zip",
        sha256: Some("6e10f9c3f24e74c0d768f1a96f03daabcb01fd73b919c9475dd920deab7fb4f8"),
        size: 371_683_528,
        extra: Some(ExtraAsset {
            name: "cudart-llama-bin-win-cuda-12.4-x64.zip",
            sha256: "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6",
            size: 391_443_627,
        }),
    },
    RuntimeAsset {
        variant: VARIANT_WIN_CUDA13,
        platform: "win-cuda-13.5-x64",
        ext: "zip",
        sha256: Some("548cae57a5f267d143741d61dee3058560422c898c1fa3eda2af99258d2a61d4"),
        size: 232_587_873,
        extra: Some(ExtraAsset {
            name: "cudart-llama-bin-win-cuda-13.5-x64.zip",
            sha256: "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba",
            size: 426_314_199,
        }),
    },
    RuntimeAsset {
        variant: VARIANT_LINUX_CPU,
        platform: "ubuntu-x64",
        ext: "tar.gz",
        sha256: Some("e62c3cf9c50a2f6824e6f0eebf878a43fd78272af0c312517e672b0876a34775"),
        size: 23_601_285,
        extra: None,
    },
    RuntimeAsset {
        variant: VARIANT_LINUX_VULKAN,
        platform: "ubuntu-vulkan-x64",
        ext: "tar.gz",
        sha256: Some("a572bb330e1a3cd617648a5d76f9691af2a222a93f9deee7415a8a5d5cbb4cb9"),
        size: 37_478_787,
        extra: None,
    },
];

pub fn asset(variant: &str) -> Option<&'static RuntimeAsset> {
    RUNTIME_ASSETS.iter().find(|a| a.variant == variant)
}

/// Release asset base name (without extension) for a variant.
pub fn asset_stem(variant: &str, tag: &str) -> Option<String> {
    asset(variant).map(|a| format!("llama-{tag}-bin-{}", a.platform))
}

pub fn asset_url(stem: &str, ext: &str) -> String {
    release_url(&format!("{stem}.{ext}"))
}

/// Download URL of a release asset by full file name.
pub fn release_url(name: &str) -> String {
    format!("https://github.com/ggml-org/llama.cpp/releases/download/{LLAMA_CPP_TAG}/{name}")
}

/// The variant to install now: the user's preference + detected graphics cards.
pub fn wanted_variant(cfg: &RuntimeConfig) -> VariantChoice {
    let c = hardware::choose_variant(hardware::os_name(), hardware::gpus(), cfg.backend, hardware::vulkan_loader_present());
    hardware::step_down(hardware::os_name(), c, cfg.backend, &cfg.gpu_failed)
}

/// Like [`wanted_variant`] but never blocks on GPU detection (None until it finished).
pub fn wanted_variant_if_ready(cfg: &RuntimeConfig) -> Option<VariantChoice> {
    hardware::gpus_if_ready().map(|g| {
        let c = hardware::choose_variant(hardware::os_name(), g, cfg.backend, hardware::vulkan_loader_present());
        hardware::step_down(hardware::os_name(), c, cfg.backend, &cfg.gpu_failed)
    })
}

pub fn binary_name() -> &'static str {
    if cfg!(windows) { "llama-server.exe" } else { "llama-server" }
}

/// A GPU build that failed to start and now runs CPU-only (sticky until the user retries).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CpuFallback {
    /// The variant whose GPU start failed.
    pub variant: String,
    /// First lines of the error.
    pub reason: String,
    /// RFC 3339 time.
    pub at: String,
}

/// `runtime/runtime.json`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct RuntimeConfig {
    /// Absolute, or relative to the data dir. Empty when only the preference was saved.
    pub binary: String,
    pub variant: String,
    pub version: Option<String>,
    /// User choice: auto | cpu | vulkan | cuda.
    pub backend: Backend,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_fallback: Option<CpuFallback>,
    /// Builds whose graphics-card start failed (fallback ladder, see `hardware::step_down`).
    /// Kept across installs; cleared when the user picks an engine in Settings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gpu_failed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeInfo {
    pub binary: PathBuf,
    pub variant: String,
    pub version: Option<String>,
    /// A GPU build that is run CPU-only after its GPU start failed (see [`CpuFallback`]).
    pub force_cpu: bool,
}

impl RuntimeInfo {
    pub fn new(binary: PathBuf, variant: &str, version: Option<String>) -> Self {
        Self { binary, variant: variant.into(), version, force_cpu: false }
    }

    /// GPU offload: everything for GPU builds, nothing for CPU builds or CPU fallback.
    pub fn gpu_layers(&self) -> u32 {
        if self.force_cpu || self.variant.contains("cpu") { 0 } else { 999 }
    }

    /// A downloaded Vulkan / CUDA build that may fall back to CPU-only when its GPU start fails.
    pub fn can_fall_back_to_cpu(&self) -> bool {
        !self.force_cpu && (self.variant.contains("vulkan") || self.variant.contains("cuda"))
    }

    /// Extra arguments for a CPU-only start of a GPU build.
    pub fn extra_args(&self) -> Vec<String> {
        if self.force_cpu { vec!["--device".into(), "none".into()] } else { vec![] }
    }

    /// Environment for a CPU-only start of a GPU build: hide the devices so the CUDA / Vulkan
    /// backend reserves no video memory (Unsloth does the same for its CPU fallback).
    pub fn extra_env(&self) -> Vec<(&'static str, &'static str)> {
        if self.force_cpu { vec![("CUDA_VISIBLE_DEVICES", ""), ("GGML_VK_VISIBLE_DEVICES", "")] } else { vec![] }
    }

    /// Acceleration this runtime actually gives.
    pub fn acceleration(&self) -> hardware::Acceleration {
        hardware::acceleration_for(&self.variant, self.force_cpu)
    }
}

fn config_path(paths: &DataPaths) -> PathBuf {
    paths.runtime().join(CONFIG_FILE)
}

pub fn read_config(paths: &DataPaths) -> RuntimeConfig {
    std::fs::read_to_string(config_path(paths))
        .ok()
        .and_then(|s| serde_json::from_str::<RuntimeConfig>(&s).ok())
        .unwrap_or_default()
}

fn save_config(paths: &DataPaths, cfg: &RuntimeConfig) -> anyhow::Result<()> {
    std::fs::create_dir_all(paths.runtime())?;
    let p = config_path(paths);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(cfg)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

/// Record a newly installed runtime (keeps the backend preference, clears any CPU fallback).
pub fn write_config(paths: &DataPaths, info: &RuntimeInfo) -> anyhow::Result<()> {
    let old = read_config(paths);
    let cfg = RuntimeConfig {
        binary: super::relativize(&paths.root, &info.binary),
        variant: info.variant.clone(),
        version: info.version.clone(),
        backend: old.backend,
        cpu_fallback: None,
        gpu_failed: old.gpu_failed,
    };
    save_config(paths, &cfg)
}

/// Save the user's backend choice; also clears the CPU fallback so the GPU is tried again.
pub fn set_backend(paths: &DataPaths, backend: Backend) -> anyhow::Result<()> {
    let mut cfg = read_config(paths);
    cfg.backend = backend;
    cfg.cpu_fallback = None;
    cfg.gpu_failed.clear();
    save_config(paths, &cfg)
}

/// Remember that the GPU build failed and runs CPU-only from now on.
pub fn record_cpu_fallback(paths: &DataPaths, variant: &str, reason: &str) -> anyhow::Result<()> {
    let mut cfg = read_config(paths);
    let reason: String = reason.lines().take(6).collect::<Vec<_>>().join("\n").chars().take(600).collect();
    cfg.cpu_fallback = Some(CpuFallback { variant: variant.into(), reason, at: chrono::Utc::now().to_rfc3339() });
    if !cfg.gpu_failed.iter().any(|f| f == variant) {
        cfg.gpu_failed.push(variant.into());
    }
    save_config(paths, &cfg)
}

/// Find the configured (or default-variant) llama-server.
pub fn find(paths: &DataPaths) -> Option<RuntimeInfo> {
    let cfg = read_config(paths);
    if !cfg.binary.trim().is_empty() {
        let bin = super::resolve_model_path(&paths.root, &cfg.binary);
        if bin.is_file() {
            let force_cpu = cfg.cpu_fallback.as_ref().is_some_and(|f| f.variant == cfg.variant);
            return Some(RuntimeInfo { binary: bin, variant: cfg.variant, version: cfg.version, force_cpu });
        }
    }
    let v = default_variant();
    let bin = find_server_binary(&paths.runtime().join(v))?;
    Some(RuntimeInfo::new(bin, v, None))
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

/// Nice value of background sidecars on macOS / Linux (0 = normal, 19 = lowest).
pub const BACKGROUND_NICE: i32 = 10;

#[cfg(unix)]
unsafe extern "C" {
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
}

/// Start the process below normal priority (the embedding server, which mostly indexes in the
/// background), so the window and the chat server get the processor first when both want it.
/// It still uses idle cores at full speed. Windows: `BELOW_NORMAL_PRIORITY_CLASS` (keeps
/// `CREATE_NO_WINDOW`; call instead of [`no_window`]); macOS / Linux: nice 10, set in the child
/// before `exec`, so every thread the engine starts inherits it.
pub fn below_normal_priority(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    #[cfg(unix)]
    {
        let hook = || {
            // PRIO_PROCESS (0) of this process (0). Only async-signal-safe calls between fork and
            // exec: a plain syscall. A failure just leaves normal priority.
            // SAFETY: setpriority has no memory-safety preconditions.
            unsafe { setpriority(0, 0, BACKGROUND_NICE) };
            Ok(())
        };
        // SAFETY: the hook only makes one async-signal-safe system call.
        unsafe { cmd.pre_exec(hook) };
    }
    #[cfg(not(any(windows, unix)))]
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
    if !out.status.success() { return None; }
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

/// Build the candidate in a fresh directory. It only becomes active when runtime.json
/// points at it, so a failed copy, probe, config write, or process exit preserves the old engine.
fn stage_custom_runtime(paths: &DataPaths, binary: &Path) -> anyhow::Result<(tempfile::TempDir, PathBuf)> {
    let parent = paths.runtime().join(VARIANT_CUSTOM);
    std::fs::create_dir_all(&parent)?;
    let dir = tempfile::Builder::new().prefix("build-").tempdir_in(parent)?;
    let name = binary.file_name().ok_or_else(|| anyhow::anyhow!("Please choose the llama-server program."))?;
    let copied = dir.path().join(name);
    std::fs::copy(binary, &copied)?;
    for lib in sibling_libs(binary) {
        if let Some(name) = lib.file_name() {
            std::fs::copy(&lib, dir.path().join(name))?;
        }
    }
    Ok((dir, copied))
}

pub async fn import_custom_runtime<F: std::future::Future>(
    paths: &DataPaths, binary: PathBuf, pause: impl FnOnce() -> F,
) -> anyhow::Result<()> {
    let data = paths.clone();
    let (dir, copied) = tokio::task::spawn_blocking(move || stage_custom_runtime(&data, &binary)).await??;
    prepare_binary(&copied, &sibling_libs(&copied)).await;
    let version = probe_version(&copied).await.ok_or_else(|| {
        anyhow::anyhow!("That program did not start correctly. Is it a llama-server build for this computer?")
    })?;

    let _paused = pause().await;
    let previous = find(paths);
    write_config(paths, &RuntimeInfo::new(copied, VARIANT_CUSTOM, Some(version)))?;
    let _installed_directory = dir.keep();

    // Older releases stored binaries directly in custom/. Delete only the individual
    // build directories created by this importer.
    let parent = paths.runtime().join(VARIANT_CUSTOM);
    if let Some(previous) = previous.filter(|r| r.variant == VARIANT_CUSTOM)
        && let Some(old) = previous.binary.parent()
        && old.parent() == Some(parent.as_path())
        && old.file_name().is_some_and(|s| s.to_string_lossy().starts_with("build-"))
        && let Err(e) = std::fs::remove_dir_all(old)
    {
        log::warn!("Could not remove the retired AI engine: {e}");
    }
    Ok(())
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

/// Download + unpack the pinned build for `variant` (plus its extra archive, e.g. the CUDA
/// runtime DLLs, into the same folder); writes runtime.json. Progress is reported as one
/// download over all archives. `pause` runs after the downloads; what it returns (e.g. a guard
/// that keeps the servers stopped) is held while the engine folders are replaced and deleted, so
/// no running llama-server keeps them locked (Windows) during the switch.
pub async fn install<Fut, G>(
    paths: &DataPaths,
    http: &reqwest::Client,
    variant: &str,
    id: &str,
    cancel: &CancellationToken,
    report: &(dyn Fn(DownloadProgress) + Send + Sync),
    pause: impl FnOnce() -> Fut,
) -> Result<RuntimeInfo, DlError>
where
    Fut: std::future::Future<Output = G>,
{
    let a = asset(variant)
        .ok_or_else(|| DlError::Failed(format!("No AI engine build is available for this computer ({variant}).")))?;
    let stem = format!("llama-{LLAMA_CPP_TAG}-bin-{}", a.platform);
    let rt_dir = paths.runtime();
    let label = "AI engine (llama.cpp)".to_string();
    let mut parts: Vec<(String, Option<&str>, u64)> = vec![(format!("{stem}.{}", a.ext), a.sha256, a.size)];
    if let Some(x) = a.extra {
        parts.push((x.name.to_string(), Some(x.sha256), x.size));
    }
    let total = a.download_size();
    let mut offset = 0u64;
    let mut archives = Vec::new();
    for (i, (name, sha, size)) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        let spec = DownloadSpec {
            id: id.into(),
            label: label.clone(),
            url: release_url(name),
            dest: rt_dir.join(name),
            size: Some(*size),
            exact_size: sha.is_some(),
            sha256: sha.map(String::from),
        };
        let off = offset;
        let combined = move |mut p: DownloadProgress| {
            p.received += off;
            p.total = total;
            if !last && p.state == download::DlState::Done {
                p.state = download::DlState::Running;
            }
            report(p);
        };
        let path = download::download(http, &spec, cancel, &combined).await?;
        archives.push(path);
        offset += size;
    }
    report(DownloadProgress {
        id: id.into(),
        label: label.clone(),
        received: 0,
        total: 0,
        state: download::DlState::Verifying,
        error: None,
    });
    let _paused = pause().await;
    let dest = rt_dir.join(variant);
    let (a2, d2) = (archives.clone(), dest.clone());
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        if d2.exists() {
            std::fs::remove_dir_all(&d2)?;
        }
        std::fs::create_dir_all(&d2)?;
        for archive in &a2 {
            if archive.to_string_lossy().ends_with(".zip") { extract_zip(archive, &d2)? } else { extract_tar_gz(archive, &d2)? }
        }
        Ok(())
    })
    .await
    .map_err(|e| DlError::Failed(e.to_string()))?;
    for archive in &archives {
        let _ = std::fs::remove_file(archive);
    }
    res.map_err(|e| DlError::Failed(format!("Could not unpack the AI engine: {e}")))?;
    let binary = find_server_binary(&dest)
        .ok_or_else(|| DlError::Failed("The AI engine package did not contain llama-server.".into()))?;
    if a.extra.is_some() {
        // The runtime DLLs must sit next to llama-server.exe (Windows DLL search order).
        if let Some(bin_dir) = binary.parent().filter(|d| *d != dest.as_path()) {
            move_libs_next_to(&dest, bin_dir);
        }
    }
    let libs = sibling_libs(&binary);
    prepare_binary(&binary, &libs).await;
    let version = probe_version(&binary).await.or_else(|| Some(LLAMA_CPP_TAG.into()));
    let info = RuntimeInfo::new(binary, variant, version);
    write_config(paths, &info).map_err(|e| DlError::Failed(e.to_string()))?;
    // Other variants' folders are no longer used: free the disk space (best effort).
    remove_other_variants(paths, variant);
    Ok(info)
}

/// Move shared libraries from the top of `root` into `bin_dir` (an archive with a sub-folder).
fn move_libs_next_to(root: &Path, bin_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let name = e.file_name();
        if e.path().is_file() && is_runtime_lib(&name.to_string_lossy()) {
            let _ = std::fs::rename(e.path(), bin_dir.join(&name));
        }
    }
}

/// Delete runtime folders of other downloaded variants (never `custom`).
fn remove_other_variants(paths: &DataPaths, keep: &str) {
    for a in RUNTIME_ASSETS {
        if a.variant != keep {
            let d = paths.runtime().join(a.variant);
            if d.is_dir() {
                if let Err(e) = std::fs::remove_dir_all(&d) {
                    log::warn!("could not remove old AI engine folder {}: {e}", d.display());
                }
            }
        }
    }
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

/// Text only: `-c 8192` with `--parallel 4` gives each slot 2048 tokens (one EmbeddingGemma
/// input of up to 2048 tokens per slot even when the KV cache is not unified).
///
/// With an image projector (`mmproj`, "Search images too") the server runs one slot of 2048
/// tokens: `--mmproj <file> --image-max-tokens 280 -ub 2048 -b 2048 -c 2048 -np 1`
/// (docs/research/multimodal-embeddings.md; the model is non-causal, so a whole input, text or
/// picture, must fit one micro-batch).
pub fn embed_args(model: &Path, port: u16, threads: usize, ngl: u32, mmproj: Option<&Path>) -> Vec<String> {
    let (ctx, parallel) = if mmproj.is_some() { (2048, 1) } else { (8192, 4) };
    let mut a = vec![
        s("-m"), model.to_string_lossy().into_owned(),
        s("--embedding"),
        s("--pooling"), s("mean"),
        s("-c"), s(ctx),
        s("-b"), s(2048),
        s("-ub"), s(2048),
        s("--parallel"), s(parallel),
        s("--host"), s("127.0.0.1"), s("--port"), s(port),
        s("--no-webui"),
        s("-ngl"), s(ngl),
        s("--threads"), s(threads.clamp(1, 8)),
    ];
    if let Some(mm) = mmproj {
        a.extend([s("--mmproj"), mm.to_string_lossy().into_owned(), s("--image-max-tokens"), s(280)]);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets() {
        let a = asset(VARIANT_MACOS_ARM64).unwrap();
        assert_eq!(
            asset_url(&asset_stem(VARIANT_MACOS_ARM64, LLAMA_CPP_TAG).unwrap(), a.ext),
            "https://github.com/ggml-org/llama.cpp/releases/download/b12870/llama-b12870-bin-macos-arm64.tar.gz"
        );
        assert_eq!(asset_stem(VARIANT_WIN_CPU, "b1").unwrap(), "llama-b1-bin-win-cpu-x64");
        assert_eq!(asset_stem(VARIANT_WIN_VULKAN, "b1").unwrap(), "llama-b1-bin-win-vulkan-x64");
        assert_eq!(asset_stem(VARIANT_WIN_CUDA12, "b11461").unwrap(), "llama-b11461-bin-win-cuda-12.4-x64");
        let cuda = asset(VARIANT_WIN_CUDA12).unwrap();
        assert_eq!(
            release_url(cuda.extra.unwrap().name),
            "https://github.com/ggml-org/llama.cpp/releases/download/b12870/cudart-llama-bin-win-cuda-12.4-x64.zip"
        );
        assert_eq!(cuda.download_size(), 371_683_528 + 391_443_627);
        assert!(asset_stem("custom", "b1").is_none());
        let hex = |h: &str| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit());
        for a in RUNTIME_ASSETS {
            assert!(a.sha256.is_some_and(hex), "{}", a.variant);
            assert!(a.extra.is_none_or(|x| hex(x.sha256) && x.size > 0), "{}", a.variant);
            assert!(a.size > 1_000_000);
            assert_eq!(a.ext == "zip", a.variant.starts_with("win-"), "{}", a.variant);
        }
        assert!(asset(default_variant()).is_some());
        // every variant the chooser can return has an asset
        use crate::llm::hardware::{choose_variant, Backend, GpuAdapter};
        for os in ["windows", "linux", "macos"] {
            for b in [Backend::Auto, Backend::Cpu, Backend::Vulkan, Backend::Cuda] {
                let none: &[GpuAdapter] = &[];
                assert!(asset(choose_variant(os, none, b, true).variant).is_some(), "{os} {b:?}");
            }
        }
    }

    #[test]
    fn config_keeps_preference_and_fallback() {
        let base = std::env::temp_dir().join(format!("ob-rtcfg-{}", uuid::Uuid::new_v4()));
        let paths = DataPaths { root: base.clone() };
        let dir = paths.runtime().join(VARIANT_WIN_VULKAN);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join(binary_name());
        std::fs::write(&bin, "bin").unwrap();
        set_backend(&paths, Backend::Vulkan).unwrap();
        assert!(find(&paths).is_none() || find(&paths).unwrap().variant == default_variant());
        let info = RuntimeInfo::new(bin.clone(), VARIANT_WIN_VULKAN, Some("b11461".into()));
        write_config(&paths, &info).unwrap();
        assert_eq!(read_config(&paths).backend, Backend::Vulkan, "install keeps the preference");
        let rt = find(&paths).unwrap();
        assert!(!rt.force_cpu && rt.gpu_layers() == 999 && rt.can_fall_back_to_cpu());
        record_cpu_fallback(&paths, VARIANT_WIN_VULKAN, "line1\nline2").unwrap();
        let rt = find(&paths).unwrap();
        assert!(rt.force_cpu);
        assert_eq!(rt.gpu_layers(), 0);
        assert!(!rt.can_fall_back_to_cpu());
        assert_eq!(rt.extra_args(), vec!["--device", "none"]);
        assert_eq!(rt.acceleration(), crate::llm::hardware::Acceleration::Cpu);
        assert_eq!(read_config(&paths).cpu_fallback.unwrap().reason, "line1\nline2");
        // choosing again (even the same backend) retries the GPU
        set_backend(&paths, Backend::Vulkan).unwrap();
        assert!(!find(&paths).unwrap().force_cpu);
        // a fresh install also clears it
        record_cpu_fallback(&paths, VARIANT_WIN_VULKAN, "x").unwrap();
        write_config(&paths, &info).unwrap();
        assert!(read_config(&paths).cpu_fallback.is_none());
        // ...but the ladder remembers which builds failed (so CUDA isn't picked again)...
        assert_eq!(read_config(&paths).gpu_failed, vec![VARIANT_WIN_VULKAN.to_string()]);
        // ...until the user picks an engine in Settings.
        set_backend(&paths, Backend::Auto).unwrap();
        assert!(read_config(&paths).gpu_failed.is_empty());
        std::fs::remove_dir_all(base).unwrap();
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
        let (dir, copied) = stage_custom_runtime(&paths, &bin).unwrap();
        let libs = sibling_libs(&copied);
        assert_eq!(copied, dir.path().join(binary_name()));
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "bin");
        let names: Vec<String> = libs.iter().map(|l| l.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["default.metallib", "ggml-cpu.dll", "libggml.so.1", "libllama.dylib"]);
        assert!(!dir.path().join("README.md").exists());
        drop(dir);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_custom_import_keeps_the_active_engine() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths { root: dir.path().join("data") };
        let src = dir.path().join(binary_name());
        std::fs::write(&src, "#!/bin/sh\necho 'version: 123'\n").unwrap();
        import_custom_runtime(&paths, src.clone(), || async {}).await.unwrap();
        let first = find(&paths).unwrap();
        assert_eq!(first.version.as_deref(), Some("b123"));
        std::fs::write(&src, "#!/bin/sh\necho 'version: 456'\nexit 1\n").unwrap();
        assert!(import_custom_runtime(&paths, src.clone(), || async {}).await.is_err());
        assert_eq!(find(&paths), Some(first.clone()));
        assert_eq!(probe_version(&first.binary).await, first.version);
        std::fs::write(&src, "#!/bin/sh\necho 'version: 789'\n").unwrap();
        import_custom_runtime(&paths, src, || async {}).await.unwrap();
        assert_eq!(find(&paths).unwrap().version.as_deref(), Some("b789"));
        assert!(!first.binary.exists());
        assert_eq!(paths.runtime().join(VARIANT_CUSTOM).read_dir().unwrap().count(), 1);
    }

    /// The background (embedding) server runs at nice 10, inherited from before `exec`.
    #[cfg(unix)]
    #[tokio::test]
    async fn below_normal_priority_sets_nice() {
        unsafe extern "C" {
            fn getpriority(which: i32, who: u32) -> i32;
        }
        let mut cmd = tokio::process::Command::new("sleep");
        cmd.arg("5").kill_on_drop(true);
        below_normal_priority(&mut cmd);
        let child = cmd.spawn().unwrap();
        let pid = child.id().unwrap();
        // SAFETY: plain query of another process's priority.
        let nice = unsafe { getpriority(0, pid) };
        assert_eq!(nice, BACKGROUND_NICE);
        drop(child);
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
        let e = embed_args(Path::new("/m/e.gguf"), 5001, 16, 999, None).join(" ");
        assert!(e.contains("--embedding --pooling mean") && e.contains("--threads 8") && e.contains("-ngl 999"));
        let gpu = RuntimeInfo::new("x".into(), VARIANT_MACOS_ARM64, None);
        assert_eq!(gpu.gpu_layers(), 999);
        assert!(!gpu.can_fall_back_to_cpu() && gpu.extra_args().is_empty());
        let cpu = RuntimeInfo::new("x".into(), VARIANT_WIN_CPU, None);
        assert_eq!(cpu.gpu_layers(), 0);
        assert!(!cpu.can_fall_back_to_cpu());
        assert!(RuntimeInfo::new("x".into(), VARIANT_WIN_CUDA12, None).can_fall_back_to_cpu());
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

        let e = embed_args(Path::new("/m/e.gguf"), 5001, 0, 0, None);
        no_dupes(&e);
        assert!(!e.contains(&"--mmproj".into()) && !e.contains(&"--image-max-tokens".into()), "text-only path unchanged");
        assert_eq!(value(&e, "--pooling"), Some("mean"), "EmbeddingGemma uses mean pooling");
        assert_eq!(value(&e, "-ub"), Some("2048"), "non-causal: a whole input must fit one ubatch");
        assert_eq!(value(&e, "-b"), Some("2048"));
        let (ctx, par): (u32, u32) = (value(&e, "-c").unwrap().parse().unwrap(), value(&e, "--parallel").unwrap().parse().unwrap());
        assert!(ctx / par >= 2048, "each slot holds one 2048-token input");
        assert!(e.contains(&"--embedding".into()) && e.contains(&"--no-webui".into()));
        assert!(!e.contains(&"--jinja".into()));
        assert_eq!(value(&e, "--threads"), Some("1"));

        // Image search: projector + one 2048-token slot (images take up to 280 tokens).
        let i = embed_args(Path::new("/m/e.gguf"), 5001, 4, 0, Some(Path::new("/m/mmproj-e.gguf")));
        no_dupes(&i);
        assert_eq!(value(&i, "--mmproj"), Some("/m/mmproj-e.gguf"));
        assert_eq!(value(&i, "--image-max-tokens"), Some("280"));
        assert_eq!((value(&i, "-c"), value(&i, "--parallel")), (Some("2048"), Some("1")));
        assert_eq!((value(&i, "-b"), value(&i, "-ub")), (Some("2048"), Some("2048")));
        assert_eq!(value(&i, "--pooling"), Some("mean"));
    }
}
