//! Keeping the cache under its cap: whole packs go, those used longest ago first.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::files::{Files, Found};
use super::pack;

/// The file whose time says when the last sweep was.
const MARK: &str = "swept";
const EVERY: Duration = Duration::from_hours(1);
/// How old a file being written must be to be what a killed run left: a run takes milliseconds.
const LEFTOVER: Duration = Duration::from_hours(1);

fn older(found: &Found, than: Duration, now: SystemTime) -> bool {
    now.duration_since(found.used).is_ok_and(|age| age > than)
}

/// Sweeps, if nobody did in the last hour.
pub(super) fn if_due(files: &dyn Files, all: &Path, cap: u64) {
    let now = files.now();
    let Ok(found) = files.list(all) else { return };
    let mark = all.join(MARK);
    // First, so that others don't start one too. Two at once do no harm.
    let marked = match found.iter().find(|f| f.name == MARK) {
        // A time to come is from a clock that was wrong.
        Some(f) if !older(f, EVERY, now) && f.used <= now => return,
        Some(_) => files.touch(&mark, now),
        None => files.write_new(&mark, &[]),
    };
    if marked.is_ok() {
        sweep(files, all, &found, |total| if total > cap { cap - cap / 10 } else { total });
    }
}

/// Sweeps at once, because the disk is full, down to half of what is there: whatever else is being written needs the
/// room more.
pub(super) fn make_room(files: &dyn Files, all: &Path) {
    if let Ok(found) = files.list(all) {
        sweep(files, all, &found, |total| total / 2);
    }
}

/// Removes packs until all together are no more than `goal` says for their size, and what killed runs left. A
/// reader that has one open still reads it, or on a system where that can't be, the pack stays.
fn sweep(files: &dyn Files, all: &Path, found: &[Found], goal: impl Fn(u64) -> u64) {
    let now = files.now();
    let mut packs: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let folders: Vec<PathBuf> = found.iter().filter(|f| !f.is_file).map(|f| all.join(&f.name)).collect();
    for dir in &folders {
        for f in files.list(dir).unwrap_or_default().into_iter().filter(|f| f.is_file) {
            let path = dir.join(&f.name);
            if pack::is_file_name(&f.name) {
                packs.push((f.used, f.len, path));
            } else if pack::is_temporary(&f.name) && older(&f, LEFTOVER, now) {
                let _ = files.remove(&path);
            }
        }
    }
    let mut total = packs.iter().fold(0u64, |n, p| n.saturating_add(p.1));
    let goal = goal(total);
    packs.sort();
    for (_, len, path) in packs {
        if total <= goal {
            break;
        }
        if files.remove(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    // Fails for one with something in it. A writer makes its folder again.
    for dir in &folders {
        let _ = files.remove_dir(dir);
    }
}
