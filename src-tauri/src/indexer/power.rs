//! Best-effort "running on battery" check (cached for 60 s).
//! macOS: `pmset -g batt` says "Battery Power". Windows: not detected yet (needs
//! GetSystemPowerStatus via windows-sys) — always reports AC power.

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
        let v = query();
        self.last = Some((Instant::now(), v));
        v
    }
}

#[cfg(target_os = "macos")]
fn query() -> bool {
    std::process::Command::new("pmset")
        .args(["-g", "batt"])
        .output()
        .map(|o| parse_pmset(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn query() -> bool {
    false
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_pmset(out: &str) -> bool {
    out.contains("Battery Power")
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_pmset() {
        assert!(super::parse_pmset("Now drawing from 'Battery Power'\n -InternalBattery-0 80%"));
        assert!(!super::parse_pmset("Now drawing from 'AC Power'"));
    }
}
