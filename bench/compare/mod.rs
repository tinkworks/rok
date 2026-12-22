//! Times programs with several compilers and checks what they print. `main.rs` names the compilers;
//! `tests/compare.rs` runs this with fake ones.

pub(crate) mod machine;
pub(crate) mod process;
pub(crate) mod programs;
pub(crate) mod report;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use process::{Done, Runner};
use programs::{Program, Version};

#[derive(Clone, Copy)]
pub(crate) enum Language {
    Rust,
    Rok,
    /// No program is written in it yet: its compiler isn't released (docs/design.md).
    Blood,
}

/// Why there is no number. Never a number in its place.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Gap {
    /// It can't be done yet, by a compiler that is still being built, and what is missing.
    NotYet(&'static str),
    NotInstalled,
    /// It was tried and went wrong: the whole run then exits with an error.
    Failed(String),
}

/// A compiler with its flags: the whole interface that rok and rustc are timed through.
pub(crate) struct Tool {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) language: Language,
    /// "Compile this": the command, in which `{src}` is the program, `{out}` the file to make and `{cache}` a
    /// folder for what may be reused. "Edit and rebuild" is the same command with the cache kept, and "run
    /// that" is `{out}` itself.
    pub(crate) compile: Vec<String>,
    /// What its commands get in their environment besides `process::ENVIRONMENT`. `{cache}` is filled in here too.
    pub(crate) env: Vec<(&'static str, &'static str)>,
    /// It keeps something between builds, so a build after an edit is worth timing.
    pub(crate) incremental: bool,
    /// It only checks the program and makes nothing to run: it has no run, size or run memory, and an edit is
    /// judged by its exit status alone.
    pub(crate) checks_only: bool,
    /// What it does in the time it is timed for, linking above all, so that the columns are read like for like.
    pub(crate) does: String,
    pub(crate) missing: Option<Gap>,
    /// Names in `compile` that stand for paths of this machine, which don't belong in the results.
    pub(crate) hidden: Vec<(&'static str, String)>,
}

pub(crate) struct Plan {
    pub(crate) warmups: usize,
    pub(crate) runs: usize,
    /// A command that takes longer has hung.
    pub(crate) limit: Duration,
    /// An empty folder's path: made here, and removed at the end.
    pub(crate) work: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Metric {
    Compile,
    Warm,
    Edit,
    EditToOutput,
    Run,
    Size,
    Stripped,
    CompileMemory,
    RunMemory,
}

impl Tool {
    /// The command as people read it, with what it gets in its environment.
    pub(crate) fn shown(&self) -> String {
        let env = self.env.iter().map(|(name, value)| format!("{name}={value}"));
        env.chain(self.compile.iter().cloned()).collect::<Vec<_>>().join(" ")
    }
}

/// The linker in a command that `rustc --print link-args` printed, for people: the program it starts, and the linker that
/// one is told to use, if any. Words before it such as `LC_ALL="C"` set its environment, on macOS after
/// `env -u NAME`, which takes names out of it.
pub(crate) fn linker(link_args: &str) -> String {
    // Words are split at spaces outside quotes: a value in front may have spaces of its own.
    let mut words = vec![String::new()];
    let mut quoted = false;
    for c in link_args.trim().chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => words.push(String::new()),
            c => words.last_mut().expect("never empty").push(c),
        }
    }
    words.retain(|w| !w.is_empty());
    let mut words = &words[..];
    if words.first().is_some_and(|w| w == "env") {
        words = &words[1..];
        while let [option, _, rest @ ..] = words
            && option == "-u"
        {
            words = rest;
        }
    }
    let Some(driver) = words.iter().find(|w| !w.contains('=')) else { return "a linker that rustc didn't name".to_owned() };
    let driver = format!("`{}`", driver.rsplit('/').next().unwrap_or(driver));
    let rustc_lld = words.iter().any(|w| w.starts_with("-B") && w.ends_with("/gcc-ld"));
    match words.iter().find_map(|w| w.strip_prefix("-fuse-ld=")) {
        Some("lld") if rustc_lld => format!("{driver}, which starts rustc's own LLD"),
        Some(other) => format!("{driver}, which starts `{other}`"),
        None => format!("{driver} and the system's default linker"),
    }
}

/// One program, one tool, one metric: every sample in the order taken, in ms or bytes.
pub(crate) struct Row {
    pub(crate) program: String,
    pub(crate) tool: usize,
    pub(crate) metric: Metric,
    /// The runs that count, without those to warm up.
    pub(crate) samples: Result<Vec<f64>, Gap>,
    /// The very first run of a time, the first to warm up, which may differ from the rest. `None` without warm-ups.
    pub(crate) first: Option<f64>,
}

/// Peak memory hardly moves, and `/usr/bin/time` would add its own start to a time: a few runs of its own.
const MEMORY_RUNS: usize = 3;

/// The middle sample, or the mean of the middle two.
pub(crate) fn median(samples: &[f64]) -> Option<f64> {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let half = sorted.len() / 2;
    let upper = *sorted.get(half)?;
    Some(if sorted.len().is_multiple_of(2) { f64::midpoint(sorted[half - 1], upper) } else { upper })
}

/// Times every program with every tool. `progress` hears each program's name before it starts.
pub(crate) fn measure(plan: &Plan, programs: &[Program], tools: &[Tool], mut progress: impl FnMut(&str)) -> Result<Vec<Row>, String> {
    let runner = Runner::new(plan.limit, &plan.work)?;
    let mut rows = Vec::new();
    for program in programs {
        progress(&program.name);
        let mut jobs = Vec::new();
        for (i, tool) in tools.iter().enumerate() {
            let dir = plan.work.join(format!("{}-{i}", program.name.replace(' ', "-")));
            jobs.push(Job::new(&dir, tool, i, &runner, &program.base).map_err(|e| format!("{}: {e}", dir.display()))?);
        }
        let from = rows.len();
        measure_program(plan, program, &mut jobs, &mut rows);
        // Last, so that the first run of all is still a timed one.
        for job in jobs.iter().filter(|job| job.tool.checks_only && job.gap.is_none()) {
            if let Err(gap) = job.refuses_an_error() {
                for row in rows[from..].iter_mut().filter(|row| row.tool == job.index) {
                    (row.samples, row.first) = (Err(gap.clone()), None);
                }
            }
        }
    }
    fs::remove_dir_all(&plan.work).map_err(|e| format!("{}: {e}", plan.work.display()))?;
    Ok(rows)
}

fn measure_program(plan: &Plan, program: &Program, jobs: &mut [Job], rows: &mut Vec<Row>) {
    let expected = &program.base.output;
    let mut add = |tool, metric, (samples, first)| rows.push(Row { program: program.name.clone(), tool, metric, samples, first });
    let count = plan.warmups + plan.runs;
    // The runs that count, and the first of all apart.
    let timed = |samples: Result<Vec<Duration>, Gap>| {
        let first = samples.as_ref().ok().filter(|_| plan.warmups > 0).and_then(|s| s.first()).map(|s| ms(&[*s])[0]);
        (samples.map(|s| ms(&s[plan.warmups..])), first)
    };
    let mut all: Vec<&mut Job> = jobs.iter_mut().collect();

    for (tool, samples) in rounds(&mut all, count, |job, _| job.cold()) {
        add(tool, Metric::Compile, timed(samples));
    }
    // The output is compared after every run, so a wrong binary gives no time at all.
    let mut programs: Vec<&mut Job> = all.iter_mut().filter(|job| !job.tool.checks_only).map(|job| &mut **job).collect();
    for (tool, samples) in rounds(&mut programs, count, |job, _| job.run(expected)) {
        add(tool, Metric::Run, timed(samples));
    }
    // If one of these fails, for want of `strip` or `/usr/bin/time`, only its own row is missing.
    for job in &all {
        let mut sample = |metric, count, f: &dyn Fn() -> Result<f64, Gap>| {
            add(job.index, metric, (job.gap.clone().map_or_else(|| (0..count).map(|_| f()).collect(), Err), None));
        };
        if !job.tool.checks_only {
            sample(Metric::Size, 1, &|| file_size(&job.out));
            sample(Metric::Stripped, 1, &|| job.stripped_size());
            sample(Metric::RunMemory, MEMORY_RUNS, &|| job.memory(Metric::RunMemory));
        }
        sample(Metric::CompileMemory, MEMORY_RUNS, &|| job.memory(Metric::CompileMemory));
    }
    all.retain(|job| job.tool.incremental);
    // The last cold build has filled the cache, if the compiler keeps anything.
    let (mut keep, nothing): (Vec<&mut Job>, Vec<&mut Job>) =
        all.iter_mut().map(|job| &mut **job).partition(|job| job.gap.is_some() || job.kept());
    for job in nothing {
        add(job.index, Metric::Warm, (Err(Gap::NotYet("it keeps nothing between builds")), None));
    }
    for (tool, samples) in rounds(&mut keep, count, |job, _| Ok(job.build(&job.command())?.elapsed)) {
        add(tool, Metric::Warm, timed(samples));
    }
    let Some(edit) = &program.edit else { return };
    let checkers: Vec<usize> = all.iter().filter(|job| job.tool.checks_only).map(|job| job.index).collect();
    let mut version = edit(0);
    let mut of = 0;
    let results = rounds(&mut all, count, |job, n| {
        if of != n {
            (of, version) = (n, edit(n));
        }
        job.write(&version).map_err(|e| failed(format!("the source: {e}")))?;
        let build = job.build(&job.command())?.elapsed;
        Ok((build, if job.tool.checks_only { build } else { build + job.run(&version.output)? }))
    });
    for (tool, samples) in results {
        let of = |pick: fn(&(Duration, Duration)) -> Duration| timed(samples.clone().map(|s| s.iter().map(pick).collect()));
        add(tool, Metric::Edit, of(|s| s.0));
        if !checkers.contains(&tool) {
            add(tool, Metric::EditToOutput, of(|s| s.1));
        }
    }
}

fn ms(samples: &[Duration]) -> Vec<f64> {
    samples.iter().map(|s| s.as_secs_f64() * 1e3).collect()
}

/// The order in which `len` tools take turns in a round. Over `2 * len` rounds each comes equally often right after each
/// other one, and in each place, so that none always runs in the wake of the slowest.
pub(crate) fn order(round: usize, len: usize) -> Vec<usize> {
    // A Williams design: 0, 1, len - 1, 2, len - 2 and so on, moved on by one each round. An odd `len` also needs it backwards.
    let mut order: Vec<usize> =
        (0..len).map(|place| (round + if place % 2 == 1 { place.div_ceil(2) } else { len - place / 2 }) % len).collect();
    if (round / len.max(1)) % 2 == 1 {
        order.reverse();
    }
    order
}

/// Calls `f` for each job in turn, `count` times over, so that a busy minute falls on every tool alike, and
/// gives each tool's samples. A job's first failure is its answer, here and in every later step.
fn rounds<T>(jobs: &mut [&mut Job], count: usize, mut f: impl FnMut(&Job, usize) -> Result<T, Gap>) -> Vec<(usize, Result<Vec<T>, Gap>)> {
    let mut samples: Vec<Vec<T>> = jobs.iter().map(|_| Vec::new()).collect();
    for n in 0..count {
        let ready: Vec<usize> = (0..jobs.len()).filter(|&j| jobs[j].gap.is_none()).collect();
        for j in order(n, ready.len()).into_iter().map(|place| ready[place]) {
            match f(jobs[j], n) {
                Ok(sample) => samples[j].push(sample),
                Err(gap) => jobs[j].gap = Some(gap),
            }
        }
    }
    jobs.iter().zip(samples).map(|(job, samples)| (job.index, job.gap.clone().map_or(Ok(samples), Err))).collect()
}

/// One program with one tool, in a folder of its own.
struct Job<'t> {
    tool: &'t Tool,
    index: usize,
    runner: &'t Runner,
    dir: PathBuf,
    src: PathBuf,
    out: PathBuf,
    cache: PathBuf,
    gap: Option<Gap>,
}

fn failed(e: impl std::fmt::Display) -> Gap {
    Gap::Failed(e.to_string())
}

fn file_size(path: &Path) -> Result<f64, Gap> {
    let bytes = fs::metadata(path).map_err(failed)?.len();
    u32::try_from(bytes).map(f64::from).map_err(|_| failed("a file over 4 GiB"))
}

impl<'t> Job<'t> {
    fn new(dir: &Path, tool: &'t Tool, index: usize, runner: &'t Runner, base: &Version) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let src = dir.join(match tool.language {
            Language::Rust => "main.rs",
            Language::Rok => "main.rok",
            Language::Blood => "main.blood",
        });
        let job = Self {
            tool,
            index,
            runner,
            dir: dir.to_owned(),
            src,
            out: dir.join("out"),
            cache: dir.join("cache"),
            gap: tool.missing.clone(),
        };
        // A compiler that is missing gets no program, which may not exist in its language.
        if job.gap.is_none() {
            job.write(base)?;
        }
        Ok(job)
    }

    fn write(&self, version: &Version) -> io::Result<()> {
        fs::write(
            &self.src,
            match self.tool.language {
                Language::Rust => &version.rust,
                Language::Rok => &version.rok,
                Language::Blood => return Err(io::Error::other("no program is written in Blood yet")),
            },
        )
    }

    fn fill(&self, arg: &str) -> String {
        let path = |p: &Path| p.display().to_string();
        arg.replace("{src}", &path(&self.src)).replace("{out}", &path(&self.out)).replace("{cache}", &path(&self.cache))
    }

    fn command(&self) -> Vec<String> {
        let real = |arg: &String| self.tool.hidden.iter().fold(arg.clone(), |arg, (name, path)| arg.replace(name, path));
        self.tool.compile.iter().map(|arg| self.fill(&real(arg))).collect()
    }

    /// Whether the compiler has put anything in its cache.
    fn kept(&self) -> bool {
        fs::read_dir(&self.cache).is_ok_and(|mut files| files.next().is_some())
    }

    /// Runs a command. What it says when it fails goes in the results, so no path of this machine may be in it.
    fn start(&self, command: &[String]) -> Result<Done, String> {
        let env: Vec<_> = self.tool.env.iter().map(|&(name, value)| (name.to_owned(), self.fill(value))).collect();
        self.runner.run(command, &env).map_err(|e| {
            let e = e.replace(&self.dir.display().to_string(), "<work>");
            self.tool.hidden.iter().fold(e, |e, (name, path)| e.replace(path, name))
        })
    }

    /// Compiles from nothing: no output and an empty cache.
    fn cold(&self) -> Result<Duration, Gap> {
        Ok(self.cold_build(&self.command())?.elapsed)
    }

    fn cold_build(&self, command: &[String]) -> Result<Done, Gap> {
        for gone in [fs::remove_dir_all(&self.cache), fs::remove_file(&self.out)] {
            if let Err(e) = gone
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(failed(e));
            }
        }
        fs::create_dir(&self.cache).map_err(failed)?;
        self.build(command)
    }

    fn build(&self, command: &[String]) -> Result<Done, Gap> {
        let done = self.start(command).map_err(|e| failed(format!("compile: {e}")))?;
        if self.tool.checks_only || self.out.is_file() { Ok(done) } else { Err(failed("compile: it made no file")) }
    }

    /// A checker's answer is only its exit status, so it must also be seen to refuse a program: one that says yes to
    /// everything would be the fastest of all.
    fn refuses_an_error(&self) -> Result<(), Gap> {
        self.write(&programs::with_a_type_error()).map_err(|e| failed(format!("the source: {e}")))?;
        match self.start(&self.command()) {
            Ok(_) => Err(failed("check: it accepts a program with a type error")),
            Err(_) => Ok(()),
        }
    }

    fn run(&self, expected: &str) -> Result<Duration, Gap> {
        let done = self.start(&[self.out.display().to_string()]).map_err(|e| failed(format!("run: {e}")))?;
        if done.stdout == expected.as_bytes() {
            return Ok(done.elapsed);
        }
        let printed: String = String::from_utf8_lossy(&done.stdout).chars().take(40).collect();
        Err(failed(format!("wrong output: {printed:?} instead of {expected:?}")))
    }

    /// The size of the file without its symbols.
    fn stripped_size(&self) -> Result<f64, Gap> {
        let stripped = self.out.with_extension("stripped");
        let argv = ["strip", "-o", &stripped.display().to_string(), &self.out.display().to_string()].map(str::to_owned);
        self.start(&argv).map_err(|e| failed(format!("strip: {e}")))?;
        file_size(&stripped)
    }

    fn memory(&self, metric: Metric) -> Result<f64, Gap> {
        const TIME: &str = "/usr/bin/time";
        if !Path::new(TIME).exists() {
            return Err(Gap::NotInstalled);
        }
        let mut argv = vec![TIME.to_owned(), if cfg!(target_os = "macos") { "-l" } else { "-v" }.to_owned()];
        let done = if metric == Metric::CompileMemory {
            argv.extend(self.command());
            self.cold_build(&argv)?
        } else {
            argv.push(self.out.display().to_string());
            self.start(&argv).map_err(failed)?
        };
        process::peak_memory(&done.stderr).map(f64::from).ok_or_else(|| failed("no peak memory from /usr/bin/time"))
    }
}
