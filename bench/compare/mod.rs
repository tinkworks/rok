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

use process::Done;
use programs::{Program, Version};

#[derive(Clone, Copy)]
pub(crate) enum Language {
    Rust,
    Rok,
}

/// Why there is no number. Never a number in its place.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Gap {
    /// It can't be done yet, by a compiler that is still being built.
    NotYet,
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
    /// It keeps something between builds, so a build after an edit is worth timing.
    pub(crate) incremental: bool,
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
    Edit,
    EditToOutput,
    Run,
    Size,
    Stripped,
    CompileMemory,
    RunMemory,
}

/// One program, one tool, one metric: every sample in the order taken, in ms or bytes.
pub(crate) struct Row {
    pub(crate) program: String,
    pub(crate) tool: usize,
    pub(crate) metric: Metric,
    pub(crate) samples: Result<Vec<f64>, Gap>,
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
    let mut rows = Vec::new();
    for program in programs {
        progress(&program.name);
        let mut jobs = Vec::new();
        for (i, tool) in tools.iter().enumerate() {
            let dir = plan.work.join(format!("{}-{i}", program.name.replace(' ', "-")));
            jobs.push(Job::new(&dir, tool, i, plan, &program.base).map_err(|e| format!("{}: {e}", dir.display()))?);
        }
        measure_program(plan, program, &mut jobs, &mut rows);
    }
    fs::remove_dir_all(&plan.work).map_err(|e| format!("{}: {e}", plan.work.display()))?;
    Ok(rows)
}

fn measure_program(plan: &Plan, program: &Program, jobs: &mut [Job], rows: &mut Vec<Row>) {
    let expected = &program.base.output;
    let mut add = |tool, metric, samples| rows.push(Row { program: program.name.clone(), tool, metric, samples });
    let count = plan.warmups + plan.runs;
    let mut all: Vec<&mut Job> = jobs.iter_mut().collect();

    for (tool, samples) in rounds(&mut all, count, |job, _| job.cold()) {
        add(tool, Metric::Compile, samples.map(|s| ms(&s[plan.warmups..])));
    }
    // The output is compared after every run, so a wrong binary gives no time at all.
    for (tool, samples) in rounds(&mut all, count, |job, _| job.run(expected)) {
        add(tool, Metric::Run, samples.map(|s| ms(&s[plan.warmups..])));
    }
    // If one of these fails, for want of `strip` or `/usr/bin/time`, only its own row is missing.
    for job in &all {
        let mut sample = |metric, count, f: &dyn Fn() -> Result<f64, Gap>| {
            add(job.index, metric, job.gap.clone().map_or_else(|| (0..count).map(|_| f()).collect(), Err));
        };
        sample(Metric::Size, 1, &|| file_size(&job.out));
        sample(Metric::Stripped, 1, &|| job.stripped_size());
        sample(Metric::RunMemory, MEMORY_RUNS, &|| job.memory(Metric::RunMemory));
        sample(Metric::CompileMemory, MEMORY_RUNS, &|| job.memory(Metric::CompileMemory));
    }
    let Some(edit) = &program.edit else { return };
    all.retain(|job| job.tool.incremental);
    let mut version = edit(0);
    let mut of = 0;
    let results = rounds(&mut all, count, |job, n| {
        if of != n {
            (of, version) = (n, edit(n));
        }
        job.write(&version).map_err(|e| failed(format!("the source: {e}")))?;
        let build = job.build(&job.command())?.elapsed;
        Ok((build, build + job.run(&version.output)?))
    });
    for (tool, samples) in results {
        let of = |pick: fn(&(Duration, Duration)) -> Duration| {
            samples.clone().map(|s| ms(&s[plan.warmups..].iter().map(pick).collect::<Vec<_>>()))
        };
        add(tool, Metric::Edit, of(|s| s.0));
        add(tool, Metric::EditToOutput, of(|s| s.1));
    }
}

fn ms(samples: &[Duration]) -> Vec<f64> {
    samples.iter().map(|s| s.as_secs_f64() * 1e3).collect()
}

/// Calls `f` for each job in turn, `count` times over, so that a busy minute falls on every tool alike, and
/// gives each tool's samples. A job's first failure is its answer, here and in every later step.
fn rounds<T>(jobs: &mut [&mut Job], count: usize, mut f: impl FnMut(&Job, usize) -> Result<T, Gap>) -> Vec<(usize, Result<Vec<T>, Gap>)> {
    let mut samples: Vec<Vec<T>> = jobs.iter().map(|_| Vec::new()).collect();
    for n in 0..count {
        for (job, samples) in jobs.iter_mut().zip(&mut samples) {
            if job.gap.is_none() {
                match f(job, n) {
                    Ok(sample) => samples.push(sample),
                    Err(gap) => job.gap = Some(gap),
                }
            }
        }
    }
    jobs.iter().zip(samples).map(|(job, samples)| (job.index, job.gap.clone().map_or(Ok(samples), Err))).collect()
}

/// One program with one tool, in a folder of its own.
struct Job<'t> {
    tool: &'t Tool,
    index: usize,
    limit: Duration,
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
    fn new(dir: &Path, tool: &'t Tool, index: usize, plan: &Plan, base: &Version) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let src = dir.join(match tool.language {
            Language::Rust => "main.rs",
            Language::Rok => "main.rok",
        });
        let job = Self { tool, index, limit: plan.limit, src, out: dir.join("out"), cache: dir.join("cache"), gap: tool.missing.clone() };
        job.write(base)?;
        Ok(job)
    }

    fn write(&self, version: &Version) -> io::Result<()> {
        fs::write(
            &self.src,
            match self.tool.language {
                Language::Rust => &version.rust,
                Language::Rok => &version.rok,
            },
        )
    }

    fn command(&self) -> Vec<String> {
        let path = |p: &Path| p.display().to_string();
        let fill =
            |arg: &str| arg.replace("{src}", &path(&self.src)).replace("{out}", &path(&self.out)).replace("{cache}", &path(&self.cache));
        let real = |arg: String| self.tool.hidden.iter().fold(arg, |arg, (name, path)| arg.replace(name, path));
        self.tool.compile.iter().map(|arg| fill(&real(arg.clone()))).collect()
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
        let done = process::run(command, self.limit).map_err(|e| failed(format!("compile: {e}")))?;
        if self.out.is_file() { Ok(done) } else { Err(failed("compile: it made no file")) }
    }

    fn run(&self, expected: &str) -> Result<Duration, Gap> {
        let done = process::run(&[self.out.display().to_string()], self.limit).map_err(|e| failed(format!("run: {e}")))?;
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
        process::run(&argv, self.limit).map_err(|e| failed(format!("strip: {e}")))?;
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
            process::run(&argv, self.limit).map_err(failed)?
        };
        process::peak_memory(&done.stderr).map(f64::from).ok_or_else(|| failed("no peak memory from /usr/bin/time"))
    }
}
