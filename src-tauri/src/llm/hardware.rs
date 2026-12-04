//! Hardware detection: RAM, CPU, graphics cards and free disk, in plain language.
//!
//! Graphics cards are found without extra dependencies (ideas from Unsloth Studio's
//! `install_llama_prebuilt.py`, see docs/research/unsloth.md "GPU autodetect"):
//! - NVIDIA: `nvidia-smi` (name, memory, driver, compute capability, and the CUDA version the
//!   driver supports from its banner).
//! - Windows: one PowerShell call (`Win32_VideoController` + the display-class registry key for
//!   64-bit VRAM), hidden window, 15 s wall-clock limit.
//! - Linux: `/sys/class/drm/cardN/device/vendor` (+ AMD `mem_info_vram_total`).
//!
//! The result is cached for the process lifetime. [`choose_variant`] is a pure function from the
//! detected adapters (+ user preference) to the llama.cpp build to install.

use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Acceleration {
    Metal,
    Vulkan,
    Cuda,
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
}

/// One graphics adapter.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuAdapter {
    pub name: String,
    pub vendor: GpuVendor,
    /// Dedicated video memory in MiB, when known (integrated GPUs report their carve-out).
    pub vram_mb: Option<u64>,
    pub driver_version: Option<String>,
    /// Highest CUDA version the NVIDIA driver supports (`nvidia-smi` banner), e.g. (12, 4).
    pub cuda_version: Option<(u32, u32)>,
    /// NVIDIA compute capability, e.g. (8, 6).
    pub compute_cap: Option<(u32, u32)>,
}

impl GpuAdapter {
    fn new(name: &str, vendor: GpuVendor) -> Self {
        Self { name: name.trim().to_string(), vendor, vram_mb: None, driver_version: None, cuda_version: None, compute_cap: None }
    }
    fn display(&self) -> String {
        match self.vram_mb {
            Some(mb) if mb >= 1024 => format!("{} ({} GB)", self.name, (mb as f64 / 1024.0).round()),
            _ => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub os: String,
    pub arch: String,
    pub cpu_name: String,
    pub cores: u32,
    pub ram_gb: f64,
    pub free_ram_gb: f64,
    pub gpu: Option<String>,
    /// All graphics adapters found (virtual / basic display adapters left out).
    pub gpus: Vec<GpuAdapter>,
    pub acceleration: Acceleration,
    pub free_disk_gb: f64,
    pub summary: String,
}

impl Hardware {
    /// Apple Silicon: GPU shares system memory.
    pub fn unified_memory(&self) -> bool {
        self.acceleration == Acceleration::Metal
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

pub fn os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

pub fn is_apple_silicon() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

/// Physical cores (falls back to logical, then 4).
pub fn core_count() -> usize {
    sysinfo::System::physical_core_count()
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(4)
        .max(1)
}

/// CPU threads for a `llama-server` sidecar. `cores` = physical cores, `max` = the user's
/// "max threads" setting (0 = automatic), `background` = the embedding server, which mostly
/// indexes in the background.
///
/// Physical cores, not logical (hyper-threads only add contention in llama.cpp), at most 8.
/// Background embedding leaves one core free for the window and the indexer on 4+ cores, and
/// uses half of that on battery (fewer busy cores = less heat and drain). The chat server runs
/// while the user waits for an answer, so it keeps all physical cores.
pub fn sidecar_threads(cores: usize, max: usize, background: bool, on_battery: bool) -> usize {
    let cores = cores.max(1);
    if max > 0 {
        return if background { max.min(cores).clamp(1, 8) } else { max };
    }
    if !background {
        return cores.min(8);
    }
    let n = if cores >= 4 { cores - 1 } else { cores };
    let n = if on_battery { n.div_ceil(2) } else { n };
    n.clamp(1, 8)
}

/// Best-effort "running on battery" (false when unknown or on a desktop). Cached for 60 s;
/// asked only when a sidecar starts.
pub fn on_battery() -> bool {
    static LAST: std::sync::Mutex<Option<(Instant, bool)>> = std::sync::Mutex::new(None);
    if let Some((t, v)) = *LAST.lock().unwrap_or_else(|e| e.into_inner()) {
        if t.elapsed() < Duration::from_secs(60) {
            return v;
        }
    }
    let v = query_on_battery();
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), v));
    v
}

#[cfg(target_os = "macos")]
fn query_on_battery() -> bool {
    run_with_timeout("pmset", &["-g", "batt"], Duration::from_secs(3)).is_some_and(|o| o.contains("Battery Power"))
}

#[cfg(target_os = "windows")]
fn query_on_battery() -> bool {
    // SYSTEM_POWER_STATUS (winbase.h); kernel32 is always linked on Windows.
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }
    let mut st = SystemPowerStatus::default();
    // SAFETY: plain out-parameter struct with the documented layout.
    let ok = unsafe { GetSystemPowerStatus(&mut st) } != 0;
    // ACLineStatus: 0 = offline (battery), 1 = online, 255 = unknown.
    ok && st.ac_line_status == 0
}

#[cfg(all(unix, not(target_os = "macos")))]
fn query_on_battery() -> bool {
    // Linux: on battery when a battery reports "Discharging" and no mains adapter is online.
    let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else { return false };
    let (mut mains_online, mut discharging) = (false, false);
    for e in dir.flatten() {
        let p = e.path();
        let read = |f: &str| std::fs::read_to_string(p.join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
        match read("type").as_str() {
            "Mains" => mains_online |= read("online") == "1",
            "Battery" => discharging |= read("status") == "Discharging",
            _ => {}
        }
    }
    discharging && !mains_online
}

// ───────────────────────────── running probe commands ─────────────────────────────

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Run a probe command with a wall-clock limit (a wedged driver or WMI repository can hang
/// `nvidia-smi` / PowerShell). Returns stdout when the program ran to completion with status 0.
fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    hide_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                log::warn!("{program} did not answer in {}s; skipping it", timeout.as_secs());
                return None;
            }
        }
    };
    let buf = reader.join().ok()?;
    status.success().then(|| String::from_utf8_lossy(&buf).into_owned())
}

// ───────────────────────────── parsers (pure, tested) ─────────────────────────────

fn parse_pair(s: &str) -> Option<(u32, u32)> {
    let mut it = s.trim().split('.');
    let a = it.next()?.trim().parse().ok()?;
    let b = it.next().map(|b| b.trim().parse().ok()).unwrap_or(Some(0))?;
    Some((a, b))
}

/// "CUDA Version: 12.4" (or "CUDA UMD Version: 13.0" on newer drivers) from the `nvidia-smi` banner.
pub fn parse_cuda_banner(text: &str) -> Option<(u32, u32)> {
    let re = regex::Regex::new(r"CUDA(?: UMD)? Version:\s*(\d+)\.(\d+)").ok()?;
    let c = re.captures(text)?;
    Some((c[1].parse().ok()?, c[2].parse().ok()?))
}

/// Rows of `nvidia-smi --query-gpu=name,memory.total,driver_version[,compute_cap] --format=csv,noheader,nounits`.
pub fn parse_nvidia_query(text: &str, cuda: Option<(u32, u32)>) -> Vec<GpuAdapter> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            let name = parts.first().filter(|s| !s.is_empty())?;
            let mut a = GpuAdapter::new(name, GpuVendor::Nvidia);
            a.vram_mb = parts.get(1).and_then(|m| m.parse::<f64>().ok()).map(|m| m as u64);
            a.driver_version = parts.get(2).filter(|s| !s.is_empty() && !s.starts_with('[')).map(|s| s.to_string());
            a.compute_cap = parts.get(3).and_then(|c| parse_pair(c));
            a.cuda_version = cuda;
            Some(a)
        })
        .collect()
}

/// Virtual, remote and fallback display adapters that can never run a model.
pub fn is_ignored_adapter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const IGNORED: &[&str] = &[
        "microsoft basic",
        "basic display",
        "basic render",
        "remote display",
        "remote desktop",
        "hyper-v",
        "vmware",
        "virtualbox",
        "parallels",
        "qxl",
        "virtio",
        "citrix",
        "displaylink",
        "parsec",
        "spacedesk",
        "virtual display",
        "virtual monitor",
        "indirect display",
        "idd ",
        "luminon",
        "dameware",
        "mirage driver",
    ];
    n.is_empty() || IGNORED.iter().any(|s| n.contains(s))
}

fn vendor_from(name: &str, pnp: &str) -> GpuVendor {
    let p = pnp.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if p.contains("ven_10de") || n.contains("nvidia") || n.contains("geforce") || n.contains("quadro") {
        GpuVendor::Nvidia
    } else if p.contains("ven_1002") || n.contains("amd") || n.contains("radeon") {
        GpuVendor::Amd
    } else if p.contains("ven_8086") || n.contains("intel") {
        GpuVendor::Intel
    } else {
        GpuVendor::Other
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    Many(Vec<T>),
    /// PowerShell 5.1 sometimes wraps arrays as {"value": [...], "Count": n}.
    Wrapped { value: Vec<T> },
    One(T),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::Many(v) | Self::Wrapped { value: v } => v,
            Self::One(t) => vec![t],
        }
    }
}

#[derive(Deserialize)]
struct WinScan {
    #[serde(default)]
    adapters: Option<OneOrMany<WinAdapter>>,
    #[serde(default)]
    reg: Option<OneOrMany<WinReg>>,
}

#[derive(Deserialize)]
struct WinAdapter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    ram: Option<i64>,
    #[serde(default)]
    driver: Option<String>,
    #[serde(default)]
    pnp: Option<String>,
}

#[derive(Deserialize)]
struct WinReg {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    mem: Option<i64>,
}

/// PowerShell script printing `{adapters:[{name,ram,driver,pnp}], reg:[{name,mem}]}` as JSON.
/// `AdapterRAM` is 32-bit (caps at 4 GB), so the 64-bit `HardwareInformation.qwMemorySize` from
/// the display-adapter class key is read too and matched by name.
pub const WINDOWS_GPU_SCRIPT: &str = "$ErrorActionPreference='SilentlyContinue';\
Remove-TypeData System.Array -ErrorAction SilentlyContinue;\
$a=@(Get-CimInstance Win32_VideoController | ForEach-Object { [pscustomobject]@{name=[string]$_.Name; ram=[int64]$_.AdapterRAM; driver=[string]$_.DriverVersion; pnp=[string]$_.PNPDeviceID} });\
$r=@(Get-ItemProperty 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}\\0*' | ForEach-Object { [pscustomobject]@{name=[string]$_.DriverDesc; mem=[int64]$_.'HardwareInformation.qwMemorySize'} });\
[pscustomobject]@{adapters=$a; reg=$r} | ConvertTo-Json -Compress -Depth 4";

/// Parse the output of [`WINDOWS_GPU_SCRIPT`].
pub fn parse_windows_scan(json: &str) -> Vec<GpuAdapter> {
    let Ok(scan) = serde_json::from_str::<WinScan>(json.trim()) else { return vec![] };
    let reg: Vec<WinReg> = scan.reg.map(OneOrMany::into_vec).unwrap_or_default();
    let mut out: Vec<GpuAdapter> = Vec::new();
    for a in scan.adapters.map(OneOrMany::into_vec).unwrap_or_default() {
        let name = a.name.unwrap_or_default();
        if is_ignored_adapter(&name) || out.iter().any(|o| o.name == name.trim()) {
            continue;
        }
        let mut g = GpuAdapter::new(&name, vendor_from(&name, a.pnp.as_deref().unwrap_or("")));
        let qw = reg
            .iter()
            .filter(|r| r.name.as_deref().map(str::trim) == Some(g.name.as_str()))
            .filter_map(|r| r.mem)
            .filter(|m| *m > 0)
            .max();
        let bytes = qw.or(a.ram.filter(|r| *r > 0));
        g.vram_mb = bytes.map(|b| b as u64 / (1024 * 1024));
        g.driver_version = a.driver.filter(|d| !d.trim().is_empty());
        out.push(g);
    }
    out
}

/// PCI vendor id from sysfs ("0x10de") → vendor.
pub fn vendor_from_pci(id: &str) -> Option<GpuVendor> {
    match id.trim().to_ascii_lowercase().as_str() {
        "0x10de" => Some(GpuVendor::Nvidia),
        "0x1002" => Some(GpuVendor::Amd),
        "0x8086" => Some(GpuVendor::Intel),
        _ => None,
    }
}

// ───────────────────────────── detection (cached) ─────────────────────────────

fn nvidia_adapters() -> Vec<GpuAdapter> {
    let t = Duration::from_secs(10);
    let Some(banner) = run_with_timeout("nvidia-smi", &[], t) else { return vec![] };
    let cuda = parse_cuda_banner(&banner);
    let fmt = "--format=csv,noheader,nounits";
    // compute_cap is unknown to old drivers: ask again without it.
    let rows = run_with_timeout("nvidia-smi", &["--query-gpu=name,memory.total,driver_version,compute_cap", fmt], t)
        .or_else(|| run_with_timeout("nvidia-smi", &["--query-gpu=name,memory.total,driver_version", fmt], t))
        .unwrap_or_default();
    parse_nvidia_query(&rows, cuda)
}

fn windows_adapters() -> Vec<GpuAdapter> {
    let ps = std::env::var("SystemRoot")
        .map(|r| format!("{r}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
        .ok()
        .filter(|p| Path::new(p).is_file())
        .unwrap_or_else(|| "powershell".into());
    run_with_timeout(&ps, &["-NoProfile", "-NonInteractive", "-Command", WINDOWS_GPU_SCRIPT], Duration::from_secs(15))
        .map(|s| parse_windows_scan(&s))
        .unwrap_or_default()
}

fn linux_adapters() -> Vec<GpuAdapter> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/sys/class/drm") else { return out };
    let mut cards: Vec<_> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.strip_prefix("card").is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())))
        .collect();
    cards.sort();
    for card in cards {
        let dev = Path::new("/sys/class/drm").join(&card).join("device");
        let Some(vendor) = std::fs::read_to_string(dev.join("vendor")).ok().and_then(|v| vendor_from_pci(&v)) else {
            continue;
        };
        let name = match vendor {
            GpuVendor::Nvidia => "NVIDIA graphics",
            GpuVendor::Amd => "AMD Radeon graphics",
            _ => "Intel graphics",
        };
        let mut g = GpuAdapter::new(name, vendor);
        g.vram_mb = std::fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b / (1024 * 1024));
        out.push(g);
    }
    out
}

/// Is the Vulkan loader installed (Linux; Windows always ships it with GPU drivers)?
pub fn vulkan_loader_present() -> bool {
    if cfg!(target_os = "windows") {
        return true;
    }
    [
        "/usr/lib/x86_64-linux-gnu/libvulkan.so.1",
        "/usr/lib64/libvulkan.so.1",
        "/usr/lib/libvulkan.so.1",
        "/lib/x86_64-linux-gnu/libvulkan.so.1",
        "/usr/lib/aarch64-linux-gnu/libvulkan.so.1",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

/// Merge `nvidia-smi` (authoritative for NVIDIA) with the general adapter list.
pub fn merge_adapters(nvidia: Vec<GpuAdapter>, general: Vec<GpuAdapter>) -> Vec<GpuAdapter> {
    let mut out = nvidia;
    let have_nv = !out.is_empty();
    for g in general {
        if is_ignored_adapter(&g.name) || (have_nv && g.vendor == GpuVendor::Nvidia) {
            continue;
        }
        out.push(g);
    }
    out
}

fn detect_gpus_uncached() -> Vec<GpuAdapter> {
    let started = Instant::now();
    let gpus = if cfg!(target_os = "macos") {
        if is_apple_silicon() {
            vec![GpuAdapter::new("Apple GPU (Metal)", GpuVendor::Apple)]
        } else {
            vec![]
        }
    } else if cfg!(target_os = "windows") {
        merge_adapters(nvidia_adapters(), windows_adapters())
    } else {
        merge_adapters(nvidia_adapters(), linux_adapters())
    };
    log::info!(
        "graphics adapters ({} ms): {}",
        started.elapsed().as_millis(),
        if gpus.is_empty() { "none".to_string() } else { gpus.iter().map(GpuAdapter::display).collect::<Vec<_>>().join("; ") }
    );
    gpus
}

static GPUS: OnceCell<Vec<GpuAdapter>> = OnceCell::new();

/// Detected graphics adapters (cached; the first call may take a few seconds on Windows).
pub fn gpus() -> &'static [GpuAdapter] {
    GPUS.get_or_init(detect_gpus_uncached)
}

/// Detected adapters if detection already finished (never blocks).
pub fn gpus_if_ready() -> Option<&'static [GpuAdapter]> {
    GPUS.get().map(Vec::as_slice)
}

// ───────────────────────────── variant choice (pure) ─────────────────────────────

/// What the user picked in Settings → Models → AI engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Auto,
    Cpu,
    Vulkan,
    Cuda,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "cpu" => Some(Self::Cpu),
            "vulkan" => Some(Self::Vulkan),
            "cuda" => Some(Self::Cuda),
            _ => None,
        }
    }
}

/// Variant ids (see `runtime.rs` for the release assets).
pub mod variants {
    pub const MACOS_ARM64: &str = "macos-arm64-metal";
    pub const MACOS_X64: &str = "macos-x64-cpu";
    pub const WIN_CPU: &str = "win-x64-cpu";
    pub const WIN_VULKAN: &str = "win-x64-vulkan";
    pub const WIN_CUDA12: &str = "win-x64-cuda-12.4";
    pub const WIN_CUDA13: &str = "win-x64-cuda-13.5";
    pub const LINUX_CPU: &str = "linux-x64-cpu";
    pub const LINUX_VULKAN: &str = "linux-x64-vulkan";
}

/// Below this much dedicated memory a GPU is not worth it (model + context don't fit).
pub const MIN_VRAM_MB: u64 = 3500;
/// The CUDA 12.4 build needs a driver that supports CUDA 12.4 (R550+); older kernels fail with
/// "device kernel image is invalid" (Unsloth: `_COMPRESSED_FATBIN_MIN_DRIVER`).
pub const CUDA12_MIN: (u32, u32) = (12, 4);
/// Only pick the CUDA 13.5 build when the driver supports at least 13.5 (no minor-version
/// guarantee assumed), and the card is Turing or newer (CUDA 13 dropped sm < 7.5).
pub const CUDA13_MIN: (u32, u32) = (13, 5);

/// Integrated GPUs that are fast enough with llama.cpp's Vulkan backend: Intel Arc (incl. Core
/// Ultra "Arc Graphics") and AMD RDNA 2/3/3.5 APUs (680M, 780M, 880M/890M, 8060S…).
/// Older Intel UHD / Iris Xe and Vega iGPUs are usually no faster than the processor.
pub fn capable_integrated(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n.contains("intel") && n.contains("arc") {
        return true;
    }
    if n.contains("radeon") {
        let re = regex::Regex::new(r"\b(6[6-9]0m|7[0-9]0m|8[0-9]0m|8[0-9]{3}s)\b").expect("valid regex");
        return re.is_match(&n);
    }
    false
}

/// A non-NVIDIA adapter worth running the Vulkan build on.
pub fn vulkan_capable(g: &GpuAdapter) -> bool {
    match g.vendor {
        GpuVendor::Amd | GpuVendor::Intel => g.vram_mb.is_some_and(|m| m >= MIN_VRAM_MB) || capable_integrated(&g.name),
        GpuVendor::Nvidia => g.vram_mb.is_none_or(|m| m >= MIN_VRAM_MB),
        _ => false,
    }
}

/// An NVIDIA card with enough memory for the CUDA builds.
fn usable_nvidia(gpus: &[GpuAdapter]) -> Option<&GpuAdapter> {
    gpus.iter()
        .filter(|g| g.vendor == GpuVendor::Nvidia && g.vram_mb.is_none_or(|m| m >= MIN_VRAM_MB))
        .max_by_key(|g| g.vram_mb.unwrap_or(0))
}

/// The CUDA build for this NVIDIA card, or None when the driver is too old / unknown.
pub fn cuda_variant_for(g: &GpuAdapter) -> Option<&'static str> {
    let cuda = g.cuda_version?;
    let cc = g.compute_cap;
    if cuda >= CUDA13_MIN && cc.is_none_or(|c| c >= (7, 5)) {
        return Some(variants::WIN_CUDA13);
    }
    // The 12.4 build has no Blackwell (sm_120) kernels.
    if cuda >= CUDA12_MIN && cc.is_none_or(|c| c < (12, 0)) {
        return Some(variants::WIN_CUDA12);
    }
    None
}

/// Why a variant was chosen (logged; also shown in the UI as plain text by the frontend).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChoiceReason {
    Mac,
    UserCpu,
    UserVulkan,
    UserCuda,
    /// Auto: NVIDIA card with a driver new enough for a CUDA build.
    NvidiaCuda,
    /// Auto: the CUDA build failed on this computer, so the next rung (Vulkan) is used.
    CudaFailed,
    Vulkan,
    NoGpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VariantChoice {
    pub variant: &'static str,
    pub reason: ChoiceReason,
}

/// Pick the llama.cpp build: macOS → Metal/CPU; NVIDIA with a new enough driver → CUDA; other
/// capable GPUs (and NVIDIA with an old driver) → Vulkan; otherwise CPU. `vulkan_ok`: the Vulkan
/// loader is available (always on Windows).
pub fn choose_variant(os: &str, gpus: &[GpuAdapter], pref: Backend, vulkan_ok: bool) -> VariantChoice {
    use variants::*;
    let c = |variant, reason| VariantChoice { variant, reason };
    match os {
        "macos" => {
            let v = if gpus.iter().any(|g| g.vendor == GpuVendor::Apple) { MACOS_ARM64 } else { MACOS_X64 };
            c(v, ChoiceReason::Mac)
        }
        "windows" => {
            let nvidia = usable_nvidia(gpus);
            match pref {
                Backend::Cpu => c(WIN_CPU, ChoiceReason::UserCpu),
                Backend::Vulkan => c(WIN_VULKAN, ChoiceReason::UserVulkan),
                Backend::Cuda => {
                    // Forced: best CUDA build for the card even below our memory floor.
                    let any_nv = nvidia.or_else(|| gpus.iter().find(|g| g.vendor == GpuVendor::Nvidia));
                    c(any_nv.and_then(cuda_variant_for).unwrap_or(WIN_CUDA12), ChoiceReason::UserCuda)
                }
                Backend::Auto => {
                    // NVIDIA with a new enough driver → CUDA (fastest; ~600 MB with cudart, part
                    // of first-time setup alongside the model downloads). Old/unknown driver or
                    // an architecture the builds lack → Vulkan, which runs on any NVIDIA card.
                    if let Some(v) = nvidia.and_then(cuda_variant_for) {
                        return c(v, ChoiceReason::NvidiaCuda);
                    }
                    if nvidia.is_some() {
                        return c(WIN_VULKAN, ChoiceReason::Vulkan);
                    }
                    if gpus.iter().any(vulkan_capable) {
                        c(WIN_VULKAN, ChoiceReason::Vulkan)
                    } else {
                        c(WIN_CPU, ChoiceReason::NoGpu)
                    }
                }
            }
        }
        _ => match pref {
            Backend::Cpu => c(LINUX_CPU, ChoiceReason::UserCpu),
            // No CUDA build is offered on Linux: the Vulkan build also runs on NVIDIA cards.
            Backend::Vulkan | Backend::Cuda => c(LINUX_VULKAN, ChoiceReason::UserVulkan),
            Backend::Auto if vulkan_ok && gpus.iter().any(vulkan_capable) => c(LINUX_VULKAN, ChoiceReason::Vulkan),
            Backend::Auto => c(LINUX_CPU, ChoiceReason::NoGpu),
        },
    }
}

/// Fallback ladder for Automatic: CUDA → Vulkan → processor.
///
/// `failed`: builds whose graphics-card start failed on this computer (runtime.json `gpuFailed`).
/// A failed CUDA build steps down to the Vulkan build, which runs on any NVIDIA card. The last
/// rung needs no download: a Vulkan build that fails runs on the processor with the same files
/// (`--device none`, see `RuntimeInfo::force_cpu`). Explicit choices in Settings are kept as they
/// are; choosing again clears `failed` ("try the graphics card again").
pub fn step_down(os: &str, choice: VariantChoice, pref: Backend, failed: &[String]) -> VariantChoice {
    if pref != Backend::Auto || !choice.variant.contains("cuda") || !failed.iter().any(|f| f.contains("cuda")) {
        return choice;
    }
    let vulkan = if os == "windows" { variants::WIN_VULKAN } else { variants::LINUX_VULKAN };
    VariantChoice { variant: vulkan, reason: ChoiceReason::CudaFailed }
}

/// The adapter a variant would run on (for display).
pub fn adapter_for_variant<'a>(gpus: &'a [GpuAdapter], variant: &str) -> Option<&'a GpuAdapter> {
    if variant.contains("cuda") {
        return usable_nvidia(gpus).or_else(|| gpus.iter().find(|g| g.vendor == GpuVendor::Nvidia));
    }
    let best = |f: &dyn Fn(&GpuAdapter) -> bool| gpus.iter().filter(|g| f(g)).max_by_key(|g| g.vram_mb.unwrap_or(0));
    best(&|g| vulkan_capable(g) && g.vendor == GpuVendor::Nvidia)
        .or_else(|| best(&vulkan_capable))
        .or_else(|| gpus.iter().find(|g| g.vendor == GpuVendor::Apple))
        .or_else(|| best(&|_| true))
}

/// Acceleration that a runtime variant provides. `force_cpu`: GPU build running CPU-only after a
/// failed GPU start.
pub fn acceleration_for(variant: &str, force_cpu: bool) -> Acceleration {
    if force_cpu {
        Acceleration::Cpu
    } else if variant.contains("metal") || (variant == "custom" && is_apple_silicon()) {
        Acceleration::Metal
    } else if variant.contains("cuda") {
        Acceleration::Cuda
    } else if variant.contains("vulkan") {
        Acceleration::Vulkan
    } else {
        Acceleration::Cpu
    }
}

// ───────────────────────────── hardware summary ─────────────────────────────

/// Free bytes on the disk holding `path` (longest mount-point prefix match).
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    disks
        .list()
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// Installed memory in GB (cached; 0 when unknown).
pub fn total_ram_gb() -> f64 {
    static RAM: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *RAM.get_or_init(|| {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        sys.total_memory() as f64 / GIB
    })
}

/// `active`: the installed llama.cpp variant and whether it runs CPU-only after a GPU failure;
/// None when nothing is installed yet (then the automatic choice is reported).
pub fn detect(data_dir: &Path, active: Option<(&str, bool)>, pref: Backend) -> Hardware {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let cpu_name = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown processor".into());
    let cores = core_count() as u32;
    let ram_gb = round1(sys.total_memory() as f64 / GIB);
    let free_ram_gb = round1(sys.available_memory() as f64 / GIB);
    let free_disk_gb = round1(free_disk_bytes(data_dir).unwrap_or(0) as f64 / GIB);

    let gpus = gpus().to_vec();
    let (variant, force_cpu) = match active {
        Some((v, f)) => (v.to_string(), f),
        None => (choose_variant(os_name(), &gpus, pref, vulkan_loader_present()).variant.to_string(), false),
    };
    let acceleration = if is_apple_silicon() { Acceleration::Metal } else { acceleration_for(&variant, force_cpu) };
    let gpu = if is_apple_silicon() {
        Some(format!("{cpu_name} (Metal)"))
    } else {
        adapter_for_variant(&gpus, &variant).map(GpuAdapter::display)
    };
    let summary = summarize(&cpu_name, cores, ram_gb, gpu.as_deref(), acceleration);
    Hardware {
        os: os_name().into(),
        arch: std::env::consts::ARCH.into(),
        cpu_name,
        cores,
        ram_gb,
        free_ram_gb,
        gpu,
        gpus,
        acceleration,
        free_disk_gb,
        summary,
    }
}

pub fn summarize(cpu: &str, cores: u32, ram_gb: f64, gpu: Option<&str>, acc: Acceleration) -> String {
    let mem = format!("{} GB memory", ram_gb.round() as i64);
    match acc {
        Acceleration::Metal => format!("{cpu}, accelerated with Metal · {mem}"),
        Acceleration::Vulkan | Acceleration::Cuda => format!(
            "{cpu} · {cores} cores · {mem} · graphics card {}",
            gpu.unwrap_or("in use")
        ),
        Acceleration::Cpu => match gpu {
            Some(g) => format!("{cpu} · {cores} cores · {mem} · {g} graphics card (not used)"),
            None => format!("{cpu} · {cores} cores · {mem}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::variants::*;
    use super::*;

    #[test]
    fn summary_metal() {
        assert_eq!(
            summarize("Apple M2", 8, 16.0, Some("Apple M2 (Metal)"), Acceleration::Metal),
            "Apple M2, accelerated with Metal · 16 GB memory"
        );
        assert_eq!(summarize("Intel i5", 4, 7.8, None, Acceleration::Cpu), "Intel i5 · 4 cores · 8 GB memory");
    }

    fn nv(name: &str, vram: u64, cuda: Option<(u32, u32)>, cc: Option<(u32, u32)>) -> GpuAdapter {
        GpuAdapter { vram_mb: Some(vram), cuda_version: cuda, compute_cap: cc, ..GpuAdapter::new(name, GpuVendor::Nvidia) }
    }
    fn other(name: &str, vendor: GpuVendor, vram: Option<u64>) -> GpuAdapter {
        GpuAdapter { vram_mb: vram, ..GpuAdapter::new(name, vendor) }
    }
    fn auto(gpus: &[GpuAdapter]) -> VariantChoice {
        choose_variant("windows", gpus, Backend::Auto, true)
    }

    #[test]
    fn windows_auto_choices() {
        // No GPU / only weak iGPU → CPU.
        assert_eq!(auto(&[]).variant, WIN_CPU);
        assert_eq!(auto(&[]).reason, ChoiceReason::NoGpu);
        let uhd = other("Intel(R) UHD Graphics 620", GpuVendor::Intel, Some(128));
        assert_eq!(auto(&[uhd.clone()]).variant, WIN_CPU);
        let iris = other("Intel(R) Iris(R) Xe Graphics", GpuVendor::Intel, Some(128));
        assert_eq!(auto(&[iris]).variant, WIN_CPU);
        let vega = other("AMD Radeon(TM) Graphics", GpuVendor::Amd, Some(512));
        assert_eq!(auto(&[vega]).variant, WIN_CPU);

        // NVIDIA with a CUDA-capable driver → CUDA; unknown/old driver → Vulkan.
        let rtx3060 = nv("NVIDIA GeForce RTX 3060", 12288, Some((12, 8)), Some((8, 6)));
        assert_eq!(auto(&[uhd.clone(), rtx3060.clone()]), VariantChoice { variant: WIN_CUDA12, reason: ChoiceReason::NvidiaCuda });
        let unknown = nv("NVIDIA GeForce GTX 1660", 6144, None, None);
        assert_eq!(auto(&[unknown]).variant, WIN_VULKAN);
        let old_driver = nv("NVIDIA GeForce GTX 1660", 6144, Some((11, 4)), Some((7, 5)));
        assert_eq!(auto(&[old_driver]), VariantChoice { variant: WIN_VULKAN, reason: ChoiceReason::Vulkan });
        let rtx5070_old_driver = nv("NVIDIA GeForce RTX 5070", 12227, Some((12, 8)), Some((12, 0)));
        assert_eq!(auto(&[rtx5070_old_driver]).variant, WIN_VULKAN);
        let rtx5070_new = nv("NVIDIA GeForce RTX 5070", 12227, Some((13, 5)), Some((12, 0)));
        assert_eq!(auto(&[rtx5070_new]).variant, WIN_CUDA13);
        // Ladder: a failed CUDA build (either one) steps down to Vulkan, only for Automatic.
        let c = auto(&[rtx3060.clone()]);
        let failed = vec![WIN_CUDA13.to_string()];
        assert_eq!(step_down("windows", c, Backend::Auto, &failed), VariantChoice { variant: WIN_VULKAN, reason: ChoiceReason::CudaFailed });
        assert_eq!(step_down("windows", c, Backend::Auto, &[]), c);
        let forced = choose_variant("windows", &[rtx3060.clone()], Backend::Cuda, true);
        assert_eq!(step_down("windows", forced, Backend::Cuda, &failed), forced);
        // Vulkan failing stays on the Vulkan build (it then runs on the processor).
        let vk = VariantChoice { variant: WIN_VULKAN, reason: ChoiceReason::Vulkan };
        assert_eq!(step_down("windows", vk, Backend::Auto, &[WIN_VULKAN.to_string()]), vk);
        // A 2 GB NVIDIA card is below the memory floor: not CUDA.
        let tiny = nv("NVIDIA GeForce MX150", 2048, Some((12, 8)), Some((6, 1)));
        assert_ne!(auto(&[tiny]).reason, ChoiceReason::NvidiaCuda);
        // Which CUDA build fits when the user picks CUDA: 12.4 vs 13.5 by driver + architecture.
        assert_eq!(cuda_variant_for(&rtx3060), Some(WIN_CUDA12));
        let rtx3060_new = nv("NVIDIA GeForce RTX 3060", 12288, Some((13, 5)), Some((8, 6)));
        assert_eq!(cuda_variant_for(&rtx3060_new), Some(WIN_CUDA13));
        // A CUDA 13.4 driver is not assumed to run the 13.5 build.
        let rtx3060_134 = nv("NVIDIA GeForce RTX 3060", 12288, Some((13, 4)), Some((8, 6)));
        assert_eq!(cuda_variant_for(&rtx3060_134), Some(WIN_CUDA12));
        // Pascal on a CUDA 13 driver: CUDA 13 dropped it → 12.4 build.
        let gtx1080 = nv("NVIDIA GeForce GTX 1080", 8192, Some((13, 4)), Some((6, 1)));
        assert_eq!(cuda_variant_for(&gtx1080), Some(WIN_CUDA12));
        // Blackwell needs the 13.x build; with a 12.x driver there is no CUDA build.
        let rtx5070_old = nv("NVIDIA GeForce RTX 5070", 12227, Some((12, 8)), Some((12, 0)));
        assert_eq!(cuda_variant_for(&rtx5070_old), None);
        let rtx5070 = nv("NVIDIA GeForce RTX 5070", 12227, Some((13, 5)), Some((12, 0)));
        assert_eq!(cuda_variant_for(&rtx5070), Some(WIN_CUDA13));
        let old = nv("NVIDIA GeForce GTX 1660", 6144, Some((12, 2)), Some((7, 5)));
        assert_eq!(cuda_variant_for(&old), None);
        // Tiny NVIDIA (MX 2 GB) → not worth it.
        let mx = nv("NVIDIA GeForce MX250", 2048, Some((12, 4)), Some((6, 1)));
        assert_eq!(auto(&[uhd.clone(), mx]).variant, WIN_CPU);

        // AMD / Intel discrete, Arc iGPU, RDNA3 APU → Vulkan.
        let rx = other("AMD Radeon RX 6600", GpuVendor::Amd, Some(8192));
        assert_eq!(auto(&[rx]), VariantChoice { variant: WIN_VULKAN, reason: ChoiceReason::Vulkan });
        let arc = other("Intel(R) Arc(TM) Graphics", GpuVendor::Intel, Some(128));
        assert_eq!(auto(&[arc]).variant, WIN_VULKAN);
        let apu = other("AMD Radeon(TM) 780M Graphics", GpuVendor::Amd, Some(512));
        assert_eq!(auto(&[apu]).variant, WIN_VULKAN);
        let halo = other("AMD Radeon(TM) 8060S Graphics", GpuVendor::Amd, None);
        assert_eq!(auto(&[halo]).variant, WIN_VULKAN);
    }

    #[test]
    fn user_preference_wins() {
        let rtx = nv("NVIDIA GeForce RTX 4070", 12282, Some((12, 6)), Some((8, 9)));
        let g = std::slice::from_ref(&rtx);
        assert_eq!(choose_variant("windows", g, Backend::Cpu, true).variant, WIN_CPU);
        assert_eq!(choose_variant("windows", g, Backend::Vulkan, true).variant, WIN_VULKAN);
        assert_eq!(choose_variant("windows", g, Backend::Cuda, true).variant, WIN_CUDA12);
        assert_eq!(choose_variant("windows", &[], Backend::Vulkan, true).variant, WIN_VULKAN);
        assert_eq!(choose_variant("windows", &[], Backend::Cuda, true).variant, WIN_CUDA12);
        // macOS ignores the preference.
        let apple = GpuAdapter::new("Apple GPU", GpuVendor::Apple);
        assert_eq!(choose_variant("macos", &[apple], Backend::Cpu, true).variant, MACOS_ARM64);
        assert_eq!(choose_variant("macos", &[], Backend::Auto, true).variant, MACOS_X64);
    }

    #[test]
    fn linux_choices() {
        let rtx = nv("NVIDIA graphics", 8192, Some((12, 4)), None);
        let amd = other("AMD Radeon graphics", GpuVendor::Amd, Some(16384));
        assert_eq!(choose_variant("linux", &[rtx.clone()], Backend::Auto, true).variant, LINUX_VULKAN);
        assert_eq!(choose_variant("linux", &[amd.clone()], Backend::Auto, true).variant, LINUX_VULKAN);
        assert_eq!(choose_variant("linux", &[amd], Backend::Auto, false).variant, LINUX_CPU, "no Vulkan loader");
        assert_eq!(choose_variant("linux", &[], Backend::Auto, true).variant, LINUX_CPU);
        assert_eq!(choose_variant("linux", &[rtx.clone()], Backend::Cuda, true).variant, LINUX_VULKAN);
        assert_eq!(choose_variant("linux", &[rtx], Backend::Cpu, true).variant, LINUX_CPU);
    }

    #[test]
    fn parses_nvidia_smi() {
        let banner = "| NVIDIA-SMI 551.86     Driver Version: 551.86     CUDA Version: 12.4     |";
        assert_eq!(parse_cuda_banner(banner), Some((12, 4)));
        assert_eq!(parse_cuda_banner("Driver Version: 580.1  CUDA UMD Version: 13.0"), Some((13, 0)));
        assert_eq!(parse_cuda_banner("NVIDIA-SMI has failed"), None);
        let rows = parse_nvidia_query("NVIDIA GeForce RTX 3060, 12288, 551.86, 8.6\nNVIDIA T400, 2048, 551.86, [N/A]\n", Some((12, 4)));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "NVIDIA GeForce RTX 3060");
        assert_eq!(rows[0].vram_mb, Some(12288));
        assert_eq!(rows[0].driver_version.as_deref(), Some("551.86"));
        assert_eq!(rows[0].compute_cap, Some((8, 6)));
        assert_eq!(rows[0].cuda_version, Some((12, 4)));
        assert_eq!(rows[1].compute_cap, None);
        assert_eq!(rows[0].display(), "NVIDIA GeForce RTX 3060 (12 GB)");
        // old driver: no compute_cap column
        assert_eq!(parse_nvidia_query("Quadro P1000, 4096, 472.12", None)[0].compute_cap, None);
    }

    #[test]
    fn parses_windows_scan() {
        let json = r#"{"adapters":[
            {"name":"Intel(R) UHD Graphics 630","ram":1073741824,"driver":"31.0.101.2111","pnp":"PCI\\VEN_8086&DEV_3E92"},
            {"name":"NVIDIA GeForce RTX 4060","ram":4293918720,"driver":"32.0.15.6094","pnp":"PCI\\VEN_10DE&DEV_2882"},
            {"name":"Microsoft Basic Display Adapter","ram":0,"driver":"10.0","pnp":"ROOT\\BasicDisplay"},
            {"name":"Parsec Virtual Display Adapter","ram":0,"driver":"1.0","pnp":"ROOT\\Parsec"}
          ],
          "reg":[{"name":"NVIDIA GeForce RTX 4060","mem":8589934592},{"name":"Intel(R) UHD Graphics 630","mem":0}]}"#;
        let g = parse_windows_scan(json);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].vendor, GpuVendor::Intel);
        assert_eq!(g[0].vram_mb, Some(1024));
        assert_eq!(g[1].vendor, GpuVendor::Nvidia);
        assert_eq!(g[1].vram_mb, Some(8192), "64-bit registry size beats the 4 GB-capped AdapterRAM");
        assert_eq!(g[1].driver_version.as_deref(), Some("32.0.15.6094"));
        // single object and PowerShell 5.1 {"value": [...]} wrapping
        let one = r#"{"adapters":{"name":"AMD Radeon RX 7600","ram":4293918720,"driver":"x","pnp":"PCI\\VEN_1002"},"reg":{"value":[{"name":"AMD Radeon RX 7600","mem":8573157376}],"Count":1}}"#;
        let g = parse_windows_scan(one);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].vendor, GpuVendor::Amd);
        assert_eq!(g[0].vram_mb, Some(8176));
        assert!(parse_windows_scan("garbage").is_empty());
        assert!(parse_windows_scan("").is_empty());
    }

    #[test]
    fn merging_and_filters() {
        let smi = vec![nv("NVIDIA GeForce RTX 3060", 12288, Some((12, 4)), Some((8, 6)))];
        let wmi = vec![
            other("NVIDIA GeForce RTX 3060", GpuVendor::Nvidia, Some(4095)),
            other("Intel(R) UHD Graphics", GpuVendor::Intel, Some(128)),
            other("Microsoft Remote Display Adapter", GpuVendor::Other, None),
        ];
        let m = merge_adapters(smi, wmi.clone());
        assert_eq!(m.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["NVIDIA GeForce RTX 3060", "Intel(R) UHD Graphics"]);
        assert_eq!(m[0].cuda_version, Some((12, 4)));
        // no nvidia-smi: the WMI NVIDIA entry is kept (→ Vulkan route)
        let m = merge_adapters(vec![], wmi);
        assert_eq!(m.len(), 2);
        assert_eq!(auto(&m).variant, WIN_VULKAN);
        assert!(is_ignored_adapter("Microsoft Basic Render Driver"));
        assert!(is_ignored_adapter("VMware SVGA 3D"));
        assert!(!is_ignored_adapter("AMD Radeon RX 6700 XT"));
        assert_eq!(vendor_from_pci("0x10de\n"), Some(GpuVendor::Nvidia));
        assert_eq!(vendor_from_pci("0x1af4"), None);
    }

    #[test]
    fn acceleration_and_display() {
        assert_eq!(acceleration_for(WIN_CUDA12, false), Acceleration::Cuda);
        assert_eq!(acceleration_for(WIN_CUDA12, true), Acceleration::Cpu);
        assert_eq!(acceleration_for(WIN_VULKAN, false), Acceleration::Vulkan);
        assert_eq!(acceleration_for(LINUX_CPU, false), Acceleration::Cpu);
        let gpus = [other("Intel(R) UHD Graphics", GpuVendor::Intel, Some(128)), nv("NVIDIA GeForce RTX 3060", 12288, Some((12, 4)), None)];
        assert_eq!(adapter_for_variant(&gpus, WIN_CUDA12).unwrap().name, "NVIDIA GeForce RTX 3060");
        assert_eq!(adapter_for_variant(&gpus, WIN_VULKAN).unwrap().name, "NVIDIA GeForce RTX 3060");
        assert_eq!(adapter_for_variant(&gpus[..1], WIN_CPU).unwrap().name, "Intel(R) UHD Graphics");
        assert!(adapter_for_variant(&[], WIN_CPU).is_none());
    }

    #[test]
    fn sidecar_thread_policy() {
        // Chat: all physical cores, at most 8; the user's setting wins.
        assert_eq!(sidecar_threads(4, 0, false, false), 4);
        assert_eq!(sidecar_threads(4, 0, false, true), 4);
        assert_eq!(sidecar_threads(16, 0, false, false), 8);
        assert_eq!(sidecar_threads(4, 6, false, false), 6);
        // Background embedding on a 4-core laptop: one core left for the window, half on battery.
        assert_eq!(sidecar_threads(4, 0, true, false), 3);
        assert_eq!(sidecar_threads(4, 0, true, true), 2);
        assert_eq!(sidecar_threads(2, 0, true, false), 2);
        assert_eq!(sidecar_threads(2, 0, true, true), 1);
        assert_eq!(sidecar_threads(1, 0, true, true), 1);
        assert_eq!(sidecar_threads(16, 0, true, false), 8);
        assert_eq!(sidecar_threads(0, 0, true, false), 1);
        // Explicit setting: capped by cores and 8 for embedding.
        assert_eq!(sidecar_threads(4, 6, true, true), 4);
        assert_eq!(sidecar_threads(12, 12, true, false), 8);
    }
}
