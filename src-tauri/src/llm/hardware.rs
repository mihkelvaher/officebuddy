//! Hardware detection: RAM, CPU, GPU acceleration and free disk, in plain language.

use once_cell::sync::OnceCell;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Acceleration {
    Metal,
    Vulkan,
    Cuda,
    Cpu,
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

/// NVIDIA GPU name via `nvidia-smi` (Windows/Linux only; cached, best effort).
fn nvidia_gpu() -> Option<String> {
    static CACHE: OnceCell<Option<String>> = OnceCell::new();
    CACHE
        .get_or_init(|| {
            if cfg!(target_os = "macos") {
                return None;
            }
            let mut cmd = std::process::Command::new("nvidia-smi");
            cmd.args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let out = cmd.output().ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let line = text.lines().next()?.trim();
            let mut parts = line.split(',').map(|s| s.trim());
            let name = parts.next().filter(|s| !s.is_empty())?.to_string();
            let mem_mb: Option<f64> = parts.next().and_then(|m| m.parse().ok());
            Some(match mem_mb {
                Some(mb) => format!("{name} ({} GB)", (mb / 1024.0).round()),
                None => name,
            })
        })
        .clone()
}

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

/// `runtime_variant`: installed llama.cpp build ("win-x64-vulkan" switches Windows to GPU).
pub fn detect(data_dir: &Path, runtime_variant: Option<&str>) -> Hardware {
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

    let (gpu, acceleration) = if is_apple_silicon() {
        (Some(format!("{cpu_name} (Metal)")), Acceleration::Metal)
    } else {
        let nv = nvidia_gpu();
        let acc = match runtime_variant {
            Some(v) if v.contains("vulkan") => Acceleration::Vulkan,
            Some(v) if v.contains("cuda") => Acceleration::Cuda,
            _ => Acceleration::Cpu,
        };
        (nv, acc)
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
            Some(g) => format!("{cpu} · {cores} cores · {mem} · {g} graphics card (not used yet)"),
            None => format!("{cpu} · {cores} cores · {mem}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_metal() {
        assert_eq!(
            summarize("Apple M2", 8, 16.0, Some("Apple M2 (Metal)"), Acceleration::Metal),
            "Apple M2, accelerated with Metal · 16 GB memory"
        );
        assert_eq!(summarize("Intel i5", 4, 7.8, None, Acceleration::Cpu), "Intel i5 · 4 cores · 8 GB memory");
    }
}
