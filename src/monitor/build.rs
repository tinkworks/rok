//! What one build did: the time of each phase, the counters of each kind of query, and the parts of the link.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use super::{json_list, nanos};
use crate::link::Times;
use crate::query::{QueryKind, QueryStats, Stats};

/// The phases of a build, one after the other on the thread that runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Reading the source files.
    Read,
    /// `Db::sync`: parsing what changed, and the table of definitions.
    Parse,
    /// The queries: every stage from a definition's tree to its code.
    Check,
    Link,
    /// Writing the output.
    Write,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Read => "read",
            Phase::Parse => "parse",
            Phase::Check => "check",
            Phase::Link => "link",
            Phase::Write => "write",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseTime {
    pub phase: Phase,
    pub time: Duration,
}

/// One build, finished.
#[derive(Clone, Debug, Default)]
pub struct BuildRecord {
    pub total: Duration,
    /// In the order they first ran; one that ran again has the time of all its runs.
    pub phases: Vec<PhaseTime>,
    /// The parts of [`Phase::Link`].
    pub link: Option<Times>,
    /// What each kind of query did in this build, without the kinds nobody asked.
    pub queries: Vec<(QueryKind, QueryStats)>,
    /// Counts by name, such as the number of definitions.
    pub counts: Vec<(&'static str, u64)>,
    /// Why others could not see the build while it ran, if it was to be seen.
    pub not_published: Option<String>,
}

fn link_parts(t: &Times) -> [(&'static str, Duration); 6] {
    [
        ("names", t.names),
        ("layout", t.layout),
        ("contents", t.contents),
        ("relocations", t.relocations),
        ("signing", t.signing),
        ("reading", t.reading),
    ]
}

impl BuildRecord {
    /// The time in no phase.
    pub fn other(&self) -> Duration {
        self.phases.iter().fold(self.total, |left, p| left.saturating_sub(p.time))
    }

    /// For people: a table of phases and one of queries.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let share = |d: Duration| 100.0 * d.as_secs_f64() / self.total.as_secs_f64().max(f64::MIN_POSITIVE);
        let mut line = |indent: &str, name: &str, d: Duration| {
            let _ = writeln!(out, "{:<16}{:>10}{:>7.1}%", format!("{indent}{name}"), format!("{d:.2?}"), share(d));
        };
        line("", "build", self.total);
        for p in &self.phases {
            line("  ", p.phase.name(), p.time);
            if let (Phase::Link, Some(t)) = (p.phase, &self.link) {
                for (name, d) in link_parts(t) {
                    line("    ", name, d);
                }
            }
        }
        line("  ", "other", self.other());
        for (name, n) in &self.counts {
            let _ = writeln!(out, "{name:<16}{n:>10}");
        }
        if !self.queries.is_empty() {
            let _ = writeln!(out, "{:<16}{:>10}{:>8}{:>10}{:>10}{:>12}", "query", "asked", "reused", "ran", "cut off", "run time");
        }
        for (kind, s) in &self.queries {
            let time = if s.timed == 0 { "-".to_string() } else { format!("~{:.2?}", s.estimated_time()) };
            let reused = percent(s.reused(), asked(s));
            let _ = writeln!(out, "  {:<14}{:>10}{reused:>8}{:>10}{:>10}{time:>12}", kind.name(), asked(s), s.executed, s.cut_off);
        }
        if let Some(why) = &self.not_published {
            let _ = writeln!(out, "not shown live: {why}");
        }
        out
    }

    /// One JSON object, times in nanoseconds. A query's `estimated_ns` is null when no run was timed.
    pub fn json(&self) -> String {
        let mut out = format!("{{\"format\":1,\"total_ns\":{},\"phases\":", nanos(self.total));
        let time = |out: &mut String, (name, d): (&str, Duration)| {
            let _ = write!(out, "{{\"name\":\"{name}\",\"ns\":{}}}", nanos(d));
        };
        json_list(&mut out, self.phases.iter().map(|p| (p.phase.name(), p.time)), time);
        out.push_str(",\"link\":");
        json_list(&mut out, self.link.iter().flat_map(link_parts), time);
        out.push_str(",\"counts\":");
        json_list(&mut out, &self.counts, |out, (name, n)| {
            let _ = write!(out, "{{\"name\":\"{name}\",\"value\":{n}}}");
        });
        out.push_str(",\"queries\":");
        json_list(&mut out, &self.queries, |out, (kind, s)| {
            let estimated = if s.timed == 0 { "null".to_string() } else { nanos(s.estimated_time()).to_string() };
            let _ = write!(
                out,
                "{{\"name\":\"{}\",\"hits\":{},\"verified\":{},\"loaded\":{},\"executed\":{},\"cut_off\":{},\
                 \"timed\":{},\"timed_ns\":{},\"estimated_ns\":{estimated}}}",
                kind.name(),
                s.hits,
                s.verified,
                s.loaded,
                s.executed,
                s.cut_off,
                s.timed,
                s.timed_nanos
            );
        });
        out.push_str(",\"not_published\":");
        match &self.not_published {
            Some(why) => super::json_string(&mut out, why),
            None => out.push_str("null"),
        }
        out.push('}');
        out
    }
}

fn asked(s: &QueryStats) -> u64 {
    s.reused().saturating_add(s.executed)
}

/// Rounded down, so that 100% means all.
fn percent(part: u64, of: u64) -> String {
    let tenths = u128::from(part).saturating_mul(1000).checked_div(u128::from(of)).unwrap_or(0);
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// Records one build. Two clock reads a phase, and nothing for each definition: the queries count and sample by
/// themselves (docs/query.md).
#[derive(Debug)]
pub struct Recorder {
    start: Instant,
    record: BuildRecord,
    #[cfg(unix)]
    live: Option<live::Live>,
}

impl Recorder {
    pub fn start() -> Self {
        Recorder {
            start: Instant::now(),
            record: BuildRecord::default(),
            #[cfg(unix)]
            live: None,
        }
    }

    /// Also shows the build to other processes of this user in `folder`, once it has run for 50 ms: nobody can look
    /// at a shorter one, so it touches no file. A build that can't be shown goes on, and its record says why.
    #[cfg(unix)]
    pub fn start_live(folder: std::path::PathBuf) -> Self {
        Self::start_live_after(folder, live::AFTER, live::EVERY)
    }

    #[cfg(unix)]
    fn start_live_after(folder: std::path::PathBuf, after: Duration, every: Duration) -> Self {
        let mut recorder = Self::start();
        match live::Live::start(folder, recorder.start, after, every) {
            Ok(live) => recorder.live = Some(live),
            Err(e) => recorder.record.not_published = Some(e.to_string()),
        }
        recorder
    }

    /// Runs one phase and times it.
    pub fn phase<T>(&mut self, phase: Phase, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        #[cfg(unix)]
        if let Some(live) = &self.live {
            live.enter(phase.name(), start);
        }
        let out = work();
        let end = Instant::now();
        let time = end.saturating_duration_since(start);
        match self.record.phases.iter_mut().find(|p| p.phase == phase) {
            Some(p) => p.time = p.time.saturating_add(time),
            None => self.record.phases.push(PhaseTime { phase, time }),
        }
        #[cfg(unix)]
        if let Some(live) = &self.live {
            live.enter("", end);
            live.show(&self.record);
        }
        out
    }

    /// What the queries did in this build: a database that lives longer counts on, so `before` is its counters
    /// when the build started.
    pub fn queries(&mut self, before: &Stats, after: &Stats) {
        let delta = after.iter().map(|(kind, s)| (kind, s - before.get(kind)));
        self.record.queries = delta.filter(|(_, s)| asked(s) > 0).collect();
        self.show();
    }

    pub fn link(&mut self, times: Times) {
        self.record.link = Some(times);
        self.show();
    }

    /// Sets a count of the whole build. The name is the compiler's own, never the program's.
    pub fn count(&mut self, name: &'static str, n: u64) {
        match self.record.counts.iter_mut().find(|(known, _)| *known == name) {
            Some(count) => count.1 = n,
            None => self.record.counts.push((name, n)),
        }
        self.show();
    }

    fn show(&self) {
        #[cfg(unix)]
        if let Some(live) = &self.live {
            live.show(&self.record);
        }
    }

    /// Ends the build. Others no longer see it. The time it takes to stop showing it counts, as part of `other`; that
    /// is at most 100 ms, even if the disk hangs.
    pub fn finish(self) -> BuildRecord {
        let mut record = self.record;
        #[cfg(unix)]
        if let Some(live) = self.live
            && let Err(e) = live.stop()
        {
            record.not_published = Some(e.to_string());
        }
        record.total = self.start.elapsed();
        record
    }
}

/// A build seen from outside while it runs. A thread of its own writes the file, so that a slow disk doesn't stop
/// the build, and a phase that takes minutes is seen from its first tick.
#[cfg(unix)]
mod live {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    use super::{BuildRecord, link_parts};
    use crate::monitor::snapshot::now;
    use crate::monitor::{Process, Publisher, Row, Snapshot, Unit, nanos};

    pub(super) const AFTER: Duration = Duration::from_millis(50);
    pub(super) const EVERY: Duration = Duration::from_millis(100);
    /// How long the end of a build waits for a write that has begun, and for the file to go: a thousand times what they
    /// take. Then the thread is left behind, and what it wrote is a dead process's file once this one ends.
    pub(super) const PATIENCE: Duration = Duration::from_millis(100);

    #[derive(Debug)]
    struct State {
        done: bool,
        /// The thread has a file, or is making it.
        publishing: bool,
        phase: &'static str,
        since: Instant,
        rows: Vec<Row>,
    }

    #[derive(Debug)]
    struct Shared {
        state: Mutex<State>,
        stopped: Condvar,
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    #[derive(Debug)]
    pub(super) struct Live {
        shared: Arc<Shared>,
        /// What came of it, once the thread has removed its file.
        ended: Option<Receiver<io::Result<()>>>,
    }

    impl Live {
        pub(super) fn start(folder: PathBuf, start: Instant, after: Duration, every: Duration) -> io::Result<Self> {
            let state = State { done: false, publishing: false, phase: "", since: start, rows: Vec::new() };
            let shared = Arc::new(Shared { state: Mutex::new(state), stopped: Condvar::new() });
            let theirs = Arc::clone(&shared);
            let (tell, ended) = sync_channel(1);
            std::thread::Builder::new().name("rok-live".into()).spawn(move || {
                // Nobody listens after a short build.
                let _ = tell.send(publish(&theirs, &folder, start, after, every));
            })?;
            Ok(Live { shared, ended: Some(ended) })
        }

        pub(super) fn enter(&self, phase: &'static str, at: Instant) {
            let mut state = self.shared.lock();
            (state.phase, state.since) = (phase, at);
        }

        pub(super) fn show(&self, record: &BuildRecord) {
            let rows = rows(record);
            self.shared.lock().rows = rows;
        }

        #[cfg(test)]
        pub(super) fn is_finished(&self) -> bool {
            // The thread holds the other.
            Arc::strong_count(&self.shared) == 1
        }

        /// One whose thread never comes back from a write.
        #[cfg(test)]
        pub(super) fn stuck() -> (Self, std::sync::mpsc::SyncSender<io::Result<()>>) {
            let state = State { done: false, publishing: true, phase: "", since: Instant::now(), rows: Vec::new() };
            let (tell, ended) = sync_channel(1);
            (Live { shared: Arc::new(Shared { state: Mutex::new(state), stopped: Condvar::new() }), ended: Some(ended) }, tell)
        }

        pub(super) fn stop(mut self) -> io::Result<()> {
            self.end()
        }

        fn end(&mut self) -> io::Result<()> {
            let Some(ended) = self.ended.take() else { return Ok(()) };
            let publishing = {
                let mut state = self.shared.lock();
                state.done = true;
                state.publishing
            };
            self.shared.stopped.notify_one();
            if !publishing {
                // It has nothing to tidy up and ends by itself: a short build doesn't wait for it to be scheduled.
                return Ok(());
            }
            match ended.recv_timeout(PATIENCE) {
                Ok(result) => result,
                Err(RecvTimeoutError::Timeout) => Err(io::Error::new(io::ErrorKind::TimedOut, "the disk took too long")),
                Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("the thread that shows it panicked")),
            }
        }
    }

    /// A build that ends early, with an error, stops the thread too.
    impl Drop for Live {
        fn drop(&mut self) {
            let _ = self.end();
        }
    }

    fn rows(record: &BuildRecord) -> Vec<Row> {
        let time = |name: String, d: Duration| Row { name, unit: Unit::Nanoseconds, value: nanos(d) };
        let count = |name: String, value: u64| Row { name, unit: Unit::Count, value };
        let mut rows: Vec<Row> = record.phases.iter().map(|p| time(p.phase.name().to_string(), p.time)).collect();
        rows.extend(record.link.iter().flat_map(link_parts).map(|(name, d)| time(format!("link.{name}"), d)));
        rows.extend(record.counts.iter().map(|&(name, n)| count(name.to_string(), n)));
        for (kind, s) in &record.queries {
            rows.push(count(format!("query.{}.reused", kind.name()), s.reused()));
            rows.push(count(format!("query.{}.ran", kind.name()), s.executed));
        }
        rows
    }

    fn publish(shared: &Shared, folder: &Path, start: Instant, after: Duration, every: Duration) -> io::Result<()> {
        let started = now();
        let mut publisher = None;
        let mut wait = after;
        loop {
            let (mut state, _) =
                shared.stopped.wait_timeout_while(shared.lock(), wait, |s| !s.done).unwrap_or_else(PoisonError::into_inner);
            if state.done {
                return Ok(());
            }
            state.publishing = true;
            let snapshot = Snapshot {
                pid: 0,
                process: Process::Compiler,
                phase: state.phase.to_string(),
                started,
                taken: now(),
                elapsed: start.elapsed(),
                in_phase: state.since.elapsed(),
                rows: state.rows.clone(),
                left_out: 0,
            };
            drop(state);
            let to = match &mut publisher {
                Some(to) => to,
                none => none.insert(Publisher::open(folder)?),
            };
            to.publish(&snapshot)?;
            wait = every;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Db;

    /// A build of two definitions, then one of an edit in the second.
    fn builds() -> [BuildRecord; 2] {
        let mut db = Db::new();
        db.set_threads(1);
        db.set_sample_every(1);
        ["fn a() {}\nfn b() {}\n", "fn a() {}\nfn b() { let x = 1; }\n"].map(|text| {
            let before = db.stats();
            let mut r = Recorder::start();
            r.phase(Phase::Read, || db.set_source("a.rok", text.into()).unwrap());
            let view = r.phase(Phase::Parse, || db.sync());
            let n = r.phase(Phase::Check, || view.check());
            r.count("definitions", 0);
            r.count("definitions", n as u64);
            r.queries(&before, &view.stats());
            r.finish()
        })
    }

    #[test]
    fn a_build_is_recorded_apart_from_the_one_before_it() {
        let [cold, edit] = builds();
        let query = |r: &BuildRecord, kind| r.queries.iter().find(|(k, _)| *k == kind).unwrap().1;
        assert_eq!((query(&cold, QueryKind::BorrowCheck).executed, query(&cold, QueryKind::BorrowCheck).reused()), (2, 0));
        assert_eq!((query(&edit, QueryKind::BorrowCheck).executed, query(&edit, QueryKind::BorrowCheck).reused()), (1, 1));
        assert_eq!(edit.counts, [("definitions", 2)]);
        for r in [&cold, &edit] {
            assert_eq!(r.phases.iter().map(|p| p.phase).collect::<Vec<_>>(), [Phase::Read, Phase::Parse, Phase::Check]);
            assert_eq!(r.phases.iter().map(|p| p.time).sum::<Duration>() + r.other(), r.total);
        }
        assert!(edit.text().contains("type_check"), "{}", edit.text());
    }

    #[test]
    fn text_and_json() {
        let ms = Duration::from_millis;
        let resolve = QueryStats { hits: 2, verified: 1996, executed: 2, timed: 1, timed_nanos: 500, cut_off: 1, loaded: 0 };
        let record = BuildRecord {
            total: ms(10),
            phases: vec![PhaseTime { phase: Phase::Parse, time: ms(4) }, PhaseTime { phase: Phase::Link, time: ms(5) }],
            link: Some(Times { layout: ms(1), ..Times::default() }),
            queries: vec![(QueryKind::Resolve, resolve)],
            counts: vec![("definitions", 3)],
            not_published: Some("no \"room\"".into()),
        };
        let text = "\
build              10.00ms  100.0%
  parse             4.00ms   40.0%
  link              5.00ms   50.0%
    names           0.00ns    0.0%
    layout          1.00ms   10.0%
    contents        0.00ns    0.0%
    relocations     0.00ns    0.0%
    signing         0.00ns    0.0%
    reading         0.00ns    0.0%
  other             1.00ms   10.0%
definitions              3
query                asked  reused       ran   cut off    run time
  resolve             2000   99.9%         2         1     ~1.00µs
not shown live: no \"room\"
";
        assert_eq!(record.text(), text);
        let json = concat!(
            r#"{"format":1,"total_ns":10000000,"phases":[{"name":"parse","ns":4000000},{"name":"link","ns":5000000}],"#,
            r#""link":[{"name":"names","ns":0},{"name":"layout","ns":1000000},{"name":"contents","ns":0},"#,
            r#"{"name":"relocations","ns":0},{"name":"signing","ns":0},{"name":"reading","ns":0}],"#,
            r#""counts":[{"name":"definitions","value":3}],"queries":[{"name":"resolve","hits":2,"verified":1996,"#,
            r#""loaded":0,"executed":2,"cut_off":1,"timed":1,"timed_ns":500,"estimated_ns":1000}],"#,
            r#""not_published":"no \"room\""}"#
        );
        assert_eq!(record.json(), json);
        let untimed = QueryStats { timed: 0, timed_nanos: 0, ..resolve };
        let record = BuildRecord { queries: vec![(QueryKind::Resolve, untimed)], ..record };
        assert!(record.json().contains(r#""estimated_ns":null"#));
        assert!(record.text().contains("  -\n"));
    }

    #[cfg(unix)]
    mod live {
        use super::*;
        use crate::monitor::{Snapshot, list};
        use std::path::{Path, PathBuf};

        fn folder(test: &str) -> PathBuf {
            // Unit tests get no CARGO_TARGET_TMPDIR; this is inside the target folder too.
            let path = std::env::current_exe().unwrap().with_file_name(format!("monitor-{test}"));
            let _ = std::fs::remove_dir_all(&path);
            path
        }

        /// Looks until this process is seen in `phase`.
        fn seen(folder: &Path, phase: &str) -> Snapshot {
            let start = Instant::now();
            loop {
                let found = list(folder).unwrap().running.pop();
                if let Some(s) = found.filter(|s| s.phase == phase) {
                    return s;
                }
                assert!(start.elapsed() < Duration::from_mins(1), "never seen in {phase}");
                std::thread::yield_now();
            }
        }

        #[test]
        fn a_build_is_seen_while_it_runs_and_not_after() {
            let folder = folder("seen");
            let mut r = Recorder::start_live_after(folder.clone(), Duration::ZERO, Duration::from_millis(1));
            r.phase(Phase::Parse, || seen(&folder, "parse"));
            let s = r.phase(Phase::Check, || seen(&folder, "check"));
            assert_eq!((s.pid, &*s.rows[0].name), (std::process::id(), "parse"), "the phase before is a counter now");
            assert_eq!(r.finish().not_published, None);
            assert_eq!(list(&folder).unwrap().running, []);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        }

        #[test]
        fn a_short_build_touches_no_file_and_an_abandoned_one_ends() {
            let folder = folder("short");
            let r = Recorder::start_live_after(folder.clone(), Duration::from_hours(1), Duration::from_hours(1));
            drop(r);
            assert!(!folder.exists());
        }

        #[test]
        fn a_disk_that_hangs_holds_the_end_up_only_so_long_and_that_counts() {
            let mut r = Recorder::start();
            let (live, _never) = crate::monitor::build::live::Live::stuck();
            r.live = Some(live);
            let start = Instant::now();
            let record = r.finish();
            assert!(start.elapsed() < Duration::from_mins(1));
            assert!(record.total >= crate::monitor::build::live::PATIENCE, "{:?}", record.total);
            assert_eq!(record.not_published.unwrap(), "the disk took too long");
        }

        #[test]
        fn a_build_that_cannot_be_shown_goes_on_and_says_so() {
            let folder = folder("refused");
            std::fs::write(&folder, "a file").unwrap();
            let mut r = Recorder::start_live_after(folder.clone(), Duration::ZERO, Duration::ZERO);
            // Until the thread has given up.
            while !r.live.as_ref().unwrap().is_finished() {
                std::thread::yield_now();
            }
            assert_eq!(r.phase(Phase::Check, || 3), 3);
            assert!(r.finish().not_published.unwrap().contains("only its owner"));
        }
    }
}
