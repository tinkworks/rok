//! Counters per query kind, always on, and durations sampled (#15). See docs/query.md.
//!
//! Every lookup adds one to a counter; one execution in `sample_every` of each kind is timed. A query's
//! time includes the queries it calls.

use std::ops::Sub;
use std::time::Duration;

use super::db::QueryKind;

/// What one kind of query did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryStats {
    /// Already checked in this revision: answered from the memo.
    pub hits: u64,
    /// Checked again after an edit, with nothing it read changed: answered from the memo.
    pub verified: u64,
    /// Run.
    pub executed: u64,
    /// Run, and the result was the same as before, so what reads it need not run (early cutoff).
    pub cut_off: u64,
    /// Runs that were timed, and their time in nanoseconds.
    pub timed: u64,
    pub timed_nanos: u64,
}

impl QueryStats {
    /// Of the lookups, those answered without running.
    pub fn reused(&self) -> u64 {
        self.hits.saturating_add(self.verified)
    }

    /// The time of all runs, estimated from the timed ones.
    pub fn estimated_time(&self) -> Duration {
        if self.timed == 0 {
            return Duration::ZERO;
        }
        let per = u128::from(self.timed_nanos) / u128::from(self.timed);
        Duration::from_nanos(u64::try_from(per.saturating_mul(u128::from(self.executed))).unwrap_or(u64::MAX))
    }
}

impl Sub for QueryStats {
    type Output = QueryStats;

    fn sub(self, o: QueryStats) -> QueryStats {
        QueryStats {
            hits: self.hits.saturating_sub(o.hits),
            verified: self.verified.saturating_sub(o.verified),
            executed: self.executed.saturating_sub(o.executed),
            cut_off: self.cut_off.saturating_sub(o.cut_off),
            timed: self.timed.saturating_sub(o.timed),
            timed_nanos: self.timed_nanos.saturating_sub(o.timed_nanos),
        }
    }
}

/// The counters of every kind of query.
#[derive(Clone, Debug)]
pub struct Stats {
    kinds: Vec<QueryStats>,
    /// Time one run in this many of each kind; 0 times none.
    pub(super) sample_every: u64,
}

/// One run in 64 is timed: reading the clock costs about 20 ns, and a run of the cheapest query about
/// a microsecond.
pub const DEFAULT_SAMPLE_EVERY: u64 = 64;

impl Default for Stats {
    fn default() -> Self {
        Stats { kinds: vec![QueryStats::default(); QueryKind::ALL.len()], sample_every: DEFAULT_SAMPLE_EVERY }
    }
}

impl Stats {
    pub fn get(&self, kind: QueryKind) -> QueryStats {
        self.kinds.get(kind as usize).copied().unwrap_or_default()
    }

    /// Every kind with its counters, in the order of [`QueryKind::ALL`].
    pub fn iter(&self) -> impl Iterator<Item = (QueryKind, QueryStats)> + '_ {
        QueryKind::ALL.iter().map(|&k| (k, self.get(k)))
    }

    pub(super) fn kind(&mut self, kind: QueryKind) -> &mut QueryStats {
        // `kinds` has one entry per kind from the start.
        &mut self.kinds[kind as usize]
    }

    /// Whether the next run of `kind` is to be timed.
    #[inline]
    pub(super) fn should_time(&self, kind: QueryKind) -> bool {
        self.sample_every != 0 && self.get(kind).executed.is_multiple_of(self.sample_every)
    }
}
