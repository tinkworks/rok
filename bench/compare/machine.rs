//! What the numbers were taken on.

use std::fs;
use std::thread::available_parallelism;

use super::process::answer;

pub(crate) struct Machine {
    pub(crate) cpu: String,
    pub(crate) cpus: usize,
    pub(crate) memory_gib: u64,
    /// The system and its version, for people.
    pub(crate) system: String,
}

impl Machine {
    pub(crate) fn read() -> Result<Self, String> {
        let (cpu, bytes) = if cfg!(target_os = "macos") {
            let bytes = answer(&["/usr/sbin/sysctl", "-n", "hw.memsize"]).and_then(|b| b.parse::<u64>().ok());
            (answer(&["/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string"]), bytes)
        } else {
            let field = |file: &str, name: &str| {
                let text = fs::read_to_string(file).ok()?;
                let line = text.lines().find(|l| l.starts_with(name))?;
                Some(line.split_once(':')?.1.trim().to_owned())
            };
            let kib = field("/proc/meminfo", "MemTotal").and_then(|m| m.trim_end_matches(" kB").parse::<u64>().ok());
            (field("/proc/cpuinfo", "model name"), kib.map(|k| k * 1024))
        };
        let system = if cfg!(target_os = "macos") {
            answer(&["sw_vers", "-productVersion"]).map(|v| format!("macOS {v}"))
        } else {
            answer(&["uname", "-sr"])
        };
        Ok(Self {
            // An arm64 Linux names no model.
            cpu: cpu.unwrap_or_else(|| std::env::consts::ARCH.to_owned()),
            cpus: available_parallelism().map_err(|e| format!("the number of cores: {e}"))?.get(),
            memory_gib: (bytes.ok_or("the size of the memory is unknown")? + (1 << 29)) >> 30,
            system: system.unwrap_or_else(|| std::env::consts::OS.to_owned()),
        })
    }
}

/// The 1-minute load average.
pub(crate) fn load() -> Option<f64> {
    parse_load(&answer(&["uptime"])?)
}

/// From `load averages: 9.13 9.64 8.88` on macOS, or `load average: 0.52, 0.58, 0.59` on Linux.
pub(crate) fn parse_load(uptime: &str) -> Option<f64> {
    let (_, loads) = uptime.rsplit_once("load average")?;
    loads.trim_start_matches(['s', ':', ' ']).split([' ', ',']).next()?.parse().ok()
}

/// The commit of rok that was measured, and whether the files differ from it, from what `git` prints for some
/// arguments, or `None` if it fails.
pub(crate) fn commit(git: impl Fn(&[&str]) -> Option<String>) -> String {
    let Some(head) = git(&["rev-parse", "--short=12", "HEAD"]) else { return "unknown".to_owned() };
    match git(&["status", "--porcelain"]).as_deref() {
        Some("") => head,
        Some(_) => format!("{head} with changes"),
        None => format!("{head}, perhaps with changes: git status failed"),
    }
}
