//! What the numbers were taken on.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread::available_parallelism;

use super::process::answer;

pub(crate) struct Machine {
    pub(crate) cpu: String,
    pub(crate) cpus: usize,
    pub(crate) memory_gib: u64,
    /// The system and its version, for people.
    pub(crate) system: String,
    /// The kernel's name and release, as `uname -sr` prints them.
    pub(crate) kernel: String,
    /// Whether it runs in a virtual machine, as the system says, if it says.
    pub(crate) virtual_machine: Option<bool>,
    /// The kind of file system the programs are compiled in, such as `ext4` or `apfs`.
    pub(crate) file_system: String,
}

impl Machine {
    /// The machine, with the file system that holds `work`.
    pub(crate) fn read(work: &Path) -> Result<Self, String> {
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
            let release = fs::read_to_string("/etc/os-release").ok();
            release.as_deref().and_then(|r| r.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))).map(|n| n.trim_matches('"').to_owned())
        };
        let virtual_machine = if cfg!(target_os = "macos") {
            answer(&["/usr/sbin/sysctl", "-n", "kern.hv_vmm_present"]).map(|v| v == "1")
        } else {
            let flags = fs::read_to_string("/proc/cpuinfo").ok();
            flags
                .as_deref()
                .and_then(|f| f.lines().find(|l| l.starts_with("flags")))
                .map(|l| l.split_whitespace().any(|w| w == "hypervisor"))
        };
        let mounts = if cfg!(target_os = "macos") { answer(&["/sbin/mount"]) } else { fs::read_to_string("/proc/self/mounts").ok() };
        let work = work.canonicalize().map_err(|e| format!("{}: {e}", work.display()))?;
        Ok(Self {
            // An arm64 Linux names no model.
            cpu: cpu.unwrap_or_else(|| std::env::consts::ARCH.to_owned()),
            cpus: available_parallelism().map_err(|e| format!("the number of cores: {e}"))?.get(),
            memory_gib: (bytes.ok_or("the size of the memory is unknown")? + (1 << 29)) >> 30,
            system: system.unwrap_or_else(|| std::env::consts::OS.to_owned()),
            kernel: answer(&["uname", "-sr"]).unwrap_or_else(|| "unknown".to_owned()),
            virtual_machine,
            file_system: mounts.and_then(|m| file_system(&m, &work)).unwrap_or_else(|| "unknown".to_owned()),
        })
    }
}

impl Machine {
    /// The system, the kernel, whether it is virtual and the file system, for people.
    pub(crate) fn describe(&self) -> String {
        let kind = match self.virtual_machine {
            Some(true) => ", a virtual machine",
            Some(false) => "",
            None => ", perhaps a virtual machine",
        };
        format!("{} ({}{kind}), file system {}", self.system, self.kernel, self.file_system)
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

/// The kind of file system that `path` is on, from the table of mounts: `/proc/self/mounts` on Linux
/// (`/dev/vda / ext4 rw 0 0`), or what `mount` prints on macOS (`/dev/disk3s5 on /System/Volumes/Data (apfs, local)`).
/// The mount nearest to `path` decides, which must be absolute and have no links.
pub(crate) fn file_system(mounts: &str, path: &Path) -> Option<String> {
    let mount = |line: &str| -> Option<(PathBuf, String)> {
        if let Some((_, rest)) = line.split_once(" on ")
            && let Some((point, kind)) = rest.rsplit_once(" (")
        {
            return Some((point.into(), kind.split([',', ')']).next()?.trim().to_owned()));
        }
        let mut words = line.split_whitespace().skip(1);
        // Linux writes a space in a path as `\040`.
        Some((words.next()?.replace("\\040", " ").into(), words.next()?.to_owned()))
    };
    let found = mounts.lines().filter_map(mount).filter(|(point, _)| path.starts_with(point));
    found.max_by_key(|(point, _)| point.components().count()).map(|(_, kind)| kind)
}
