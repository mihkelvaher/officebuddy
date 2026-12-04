//! "Running on battery" check for the indexer (uses `llm::hardware::on_battery`, the app's one
//! battery check: macOS pmset, Windows GetSystemPowerStatus, Linux /sys) and background thread priority.

use std::time::{Duration, Instant};

pub struct BatteryCheck {
    last: Option<(Instant, bool)>,
}

impl BatteryCheck {
    pub fn new() -> Self {
        Self { last: None }
    }

    pub fn on_battery(&mut self) -> bool {
        if let Some((t, v)) = self.last {
            if t.elapsed() < Duration::from_secs(60) {
                return v;
            }
        }
        // One battery check for the whole app (llm uses it for thread counts too).
        let v = crate::llm::hardware::on_battery();
        self.last = Some((Instant::now(), v));
        v
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentThread() -> *mut c_void;
        pub fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    pub const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
}

/// Lower the calling thread's CPU priority so text extraction never competes with the UI,
/// search or the user's other programs (it still uses idle CPU fully). macOS: QoS "utility"
/// (also prefers efficiency cores and throttles its disk I/O a little); Windows: below normal.
/// The I/O priority is left alone on Windows: "background mode" would make the thread's disk
/// access so slow that it could hold the database write lock for long. Best effort.
pub fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    {
        const QOS_CLASS_UTILITY: u32 = 0x11;
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
        }
        // SAFETY: affects only the calling thread; returns an error code, never panics.
        let rc = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
        if rc != 0 {
            log::info!("indexer: couldn't lower thread priority ({rc})");
        }
    }
    #[cfg(windows)]
    {
        // SAFETY: the pseudo handle of the current thread needs no closing.
        let ok = unsafe { win::SetThreadPriority(win::GetCurrentThread(), win::THREAD_PRIORITY_BELOW_NORMAL) };
        if ok == 0 {
            log::info!("indexer: couldn't lower thread priority");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lowering_priority_is_harmless() {
        std::thread::spawn(super::lower_thread_priority).join().unwrap();
        let _ = super::BatteryCheck::new().on_battery();
    }
}
