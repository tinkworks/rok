//! Work spread over threads, for as long as there is enough of it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How many definitions a thread takes at a time: enough that taking them costs nothing, few enough that
/// the last thread isn't left with much.
pub(super) const GRAIN: usize = 32;

/// How long the first thread runs queries before others start. Starting 15 threads takes longer than
/// an edit in one body leaves to do, so such an edit starts none, whatever the number of cores.
pub(super) const PATIENCE: Duration = Duration::from_micros(100);

/// Every thread's stack: as large as the main thread's usually is, so that how deep queries may
/// nest doesn't depend on which thread runs them.
const STACK: usize = 8 << 20;

/// Calls `work` for each index below `n`, `grain` at a time, on up to `threads` threads, this one
/// included, each with a state of its own. The others start once this one has spent `patience` on
/// grains in which `work` returned true: it did something, rather than find it done. If no thread
/// can be started, this one does it all. The order of the calls is not fixed.
pub(super) fn each<S>(
    threads: usize,
    n: usize,
    grain: usize,
    patience: Duration,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, usize) -> bool + Sync,
) {
    let next = AtomicUsize::new(0);
    let take = || {
        let start = next.fetch_add(grain, Ordering::Relaxed);
        (start < n).then(|| start..start.saturating_add(grain).min(n))
    };
    let helper = || {
        let mut s = state();
        while let Some(range) = take() {
            for i in range {
                work(&mut s, i);
            }
        }
    };
    std::thread::scope(|scope| {
        let mut s = state();
        let mut alone = threads > 1;
        let mut busy = Duration::ZERO;
        while let Some(range) = take() {
            let start = alone.then(Instant::now);
            let mut worked = false;
            let left = n.saturating_sub(range.end).div_ceil(grain);
            for i in range {
                worked |= work(&mut s, i);
            }
            if let Some(start) = start
                && worked
            {
                busy = busy.saturating_add(start.elapsed());
                if busy >= patience {
                    alone = false;
                    for _ in 0..left.min(threads.saturating_sub(1)) {
                        let builder = std::thread::Builder::new().stack_size(STACK);
                        if builder.spawn_scoped(scope, helper).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn every_index_is_worked_on_once_whatever_the_threads() {
        for threads in [1, 2, 8] {
            for n in [0, 1, 2, 7, 100] {
                for grain in [1, 3, 200] {
                    let seen = Mutex::new(Vec::new());
                    each(
                        threads,
                        n,
                        grain,
                        Duration::ZERO,
                        || (),
                        |(), i| {
                            seen.lock().unwrap().push(i);
                            true
                        },
                    );
                    let mut seen = seen.into_inner().unwrap();
                    seen.sort_unstable();
                    assert_eq!(seen, (0..n).collect::<Vec<_>>(), "{threads} threads, grain {grain}");
                }
            }
        }
    }

    #[test]
    fn others_start_only_for_work() {
        let ids = |worked: bool| {
            let ids = Mutex::new(HashSet::new());
            // Two at once: one thread alone would wait for ever, so it is let through when nothing works.
            let both = std::sync::Barrier::new(2);
            each(
                2,
                3,
                1,
                Duration::ZERO,
                || (),
                |(), i| {
                    ids.lock().unwrap().insert(std::thread::current().id());
                    if worked && i > 0 {
                        both.wait();
                    }
                    worked
                },
            );
            ids.into_inner().unwrap().len()
        };
        assert_eq!(ids(false), 1);
        assert_eq!(ids(true), 2);
    }
}
