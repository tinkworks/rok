//! What a process has used so far.

use std::mem::MaybeUninit;

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    /// CPU time of all threads, in microseconds.
    pub user: u64,
    pub system: u64,
    /// Memory in bytes. On macOS the physical footprint, which Activity Monitor shows: dirty and
    /// compressed pages and the process's page tables. On Linux `RssAnon`, without page tables.
    pub memory: u64,
}

pub fn usage() -> Usage {
    let mut raw = MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `raw` has room for the answer, and zeros are a valid one.
    let raw = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, raw.as_mut_ptr());
        raw.assume_init()
    };
    let micros = |t: libc::timeval| t.tv_sec.cast_unsigned() * 1_000_000 + u64::try_from(t.tv_usec).unwrap_or(0);
    Usage { user: micros(raw.ru_utime), system: micros(raw.ru_stime), memory: memory() }
}

#[cfg(target_os = "macos")]
fn memory() -> u64 {
    let mut info = MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the flavor matches the type, and zeros are a valid value of it.
    unsafe {
        let result = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, info.as_mut_ptr().cast());
        assert_eq!(result, 0, "proc_pid_rusage");
        info.assume_init().ri_phys_footprint
    }
}

#[cfg(target_os = "linux")]
fn memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc is mounted");
    let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:")).expect("RssAnon");
    line.trim().trim_end_matches(" kB").parse::<u64>().expect("a number") * 1024
}

/// The load average over the last minute.
pub fn load() -> f64 {
    let mut load = [0.0];
    // SAFETY: room for the one number asked for.
    unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
    load[0]
}
