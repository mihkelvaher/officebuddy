//! Orphan cleanup for `llama-server` sidecars. The app kills its servers on exit, but a crash
//! or force-quit leaves them running (holding GBs of RAM). Child PIDs are recorded in
//! `runtime/pids.json`; at the next start every recorded PID whose process still looks like
//! llama-server is killed and the file is cleared.
//!
//! Windows Job Objects (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE) would make the OS kill children
//! with the app, but need `windows-sys` (not a dependency) or hand-written FFI that cannot be
//! compile-checked here, so they are not used; this file-based cleanup covers all platforms.

use parking_lot::Mutex;
use std::path::{Path, PathBuf};

static LOCK: Mutex<()> = Mutex::new(());

fn file(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("pids.json")
}

fn read(runtime_dir: &Path) -> Vec<u32> {
    std::fs::read(file(runtime_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write(runtime_dir: &Path, pids: &[u32]) {
    let p = file(runtime_dir);
    if pids.is_empty() {
        let _ = std::fs::remove_file(p);
        return;
    }
    let _ = std::fs::create_dir_all(runtime_dir);
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(pids).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

pub fn record(runtime_dir: &Path, pid: u32) {
    let _g = LOCK.lock();
    let mut v = read(runtime_dir);
    if !v.contains(&pid) {
        v.push(pid);
        write(runtime_dir, &v);
    }
}

pub fn forget(runtime_dir: &Path, pid: u32) {
    let _g = LOCK.lock();
    let mut v = read(runtime_dir);
    let n = v.len();
    v.retain(|p| *p != pid);
    if v.len() != n {
        write(runtime_dir, &v);
    }
}

/// Does this process look like a llama-server (command line, name or executable)?
fn is_llama_server(p: &sysinfo::Process) -> bool {
    let has = |s: &str| s.to_lowercase().contains("llama-server");
    p.cmd().iter().take(2).any(|c| has(&c.to_string_lossy())) // binary, or a script run via a shell
        || has(&p.name().to_string_lossy())
        || p.exe().is_some_and(|e| has(&e.to_string_lossy()))
}

/// Kill recorded llama-server processes left over from an earlier run; clears the record.
/// Returns how many processes were killed.
pub fn cleanup_orphans(runtime_dir: &Path) -> usize {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let _g = LOCK.lock();
    let pids = read(runtime_dir);
    if pids.is_empty() {
        return 0;
    }
    let ids: Vec<Pid> = pids.iter().map(|p| Pid::from_u32(*p)).collect();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always).with_exe(UpdateKind::Always),
    );
    let mut killed = 0;
    for id in ids {
        if id.as_u32() == std::process::id() {
            continue;
        }
        if let Some(p) = sys.process(id) {
            if is_llama_server(p) && p.kill() {
                log::info!("killed orphaned llama-server (pid {})", id.as_u32());
                killed += 1;
            }
        }
    }
    write(runtime_dir, &[]);
    killed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_forget_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("ob-pids-{}", uuid::Uuid::new_v4()));
        record(&dir, 11);
        record(&dir, 12);
        record(&dir, 11);
        assert_eq!(read(&dir), vec![11, 12]);
        forget(&dir, 11);
        assert_eq!(read(&dir), vec![12]);
        // An unrelated live process (this test binary) is never killed, the record is cleared.
        record(&dir, std::process::id());
        assert_eq!(cleanup_orphans(&dir), 0);
        assert!(read(&dir).is_empty() && !file(&dir).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn kills_a_recorded_llama_server() {
        let dir = std::env::temp_dir().join(format!("ob-pids-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // a stand-in "llama-server": a shell script under that name (a copied /bin/sleep
        // can be killed by macOS code-signing checks before the test sees it)
        let fake = dir.join("llama-server");
        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        let mut child = std::process::Command::new("/bin/sh").arg(&fake).spawn().unwrap();
        // an unrelated process with a recorded PID survives
        let mut other = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        record(&dir, child.id());
        record(&dir, other.id());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(cleanup_orphans(&dir), 1);
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert!(other.try_wait().unwrap().is_none(), "unrelated process left alone");
        let _ = other.kill();
        let _ = other.wait();
        let _ = std::fs::remove_dir_all(dir);
    }
}
