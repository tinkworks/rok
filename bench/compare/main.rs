//! Times rok against rustc: `cargo bench --bench compare`. See README.md in this folder.

#[path = "mod.rs"]
mod compare;
mod tools;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

use compare::machine::{Machine, load};
use compare::process::answer;
use compare::report::{Context, markdown, perf_report, samples_json};
use compare::{Gap, Plan, measure, programs};

/// Times rok against rustc on the same programs, and compares what they print.
#[derive(Parser)]
struct Options {
    /// Only the programs whose name contains this.
    #[arg(long, default_value = "")]
    program: String,
    /// Only the compilers whose name contains this.
    #[arg(long, default_value = "")]
    tool: String,
    #[arg(long, default_value_t = 9, value_parser = clap::value_parser!(u16).range(1..))]
    runs: u16,
    #[arg(long, default_value_t = 3)]
    warmups: u16,
    /// Seconds after which one command counts as hung.
    #[arg(long, default_value_t = 300)]
    limit: u32,
    /// The folder for results.md, samples.json and report.json.
    #[arg(long, default_value = concat!(env!("CARGO_TARGET_TMPDIR"), "/compare"))]
    out: PathBuf,
    /// Cargo passes this to every benchmark.
    #[arg(long, hide = true)]
    bench: bool,
}

fn main() -> ExitCode {
    match compare(&Options::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("compare: {e}");
            ExitCode::from(4)
        }
    }
}

/// False if something that should work failed.
fn compare(options: &Options) -> Result<bool, String> {
    let mut programs = programs::all();
    programs.retain(|p| p.name.contains(&options.program));
    let mut tools = tools::all()?;
    tools.retain(|t| t.name.contains(&options.tool));
    if programs.is_empty() || tools.is_empty() {
        return Err("no program or no compiler has that name".to_owned());
    }
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-{}", std::process::id()));
    let limit = Duration::from_secs(options.limit.into());
    let plan = Plan { warmups: options.warmups.into(), runs: options.runs.into(), limit, work };
    let machine = Machine::read()?;
    let date = answer(&["date", "-u", "+%Y-%m-%d %H:%M UTC"]).ok_or("no date")?;

    let mut loads = Vec::new();
    let rows = measure(&plan, &programs, &tools, |name| {
        loads.extend(load());
        eprintln!("{name}: load {}", loads.last().map_or("unknown".to_owned(), |l| format!("{l:.1}")));
    })?;
    loads.extend(load());
    let range = loads.iter().copied().reduce(f64::min).zip(loads.iter().copied().reduce(f64::max));
    let context = Context { machine, date, commit: commit(), load: range, warmups: plan.warmups, runs: plan.runs };

    let table = markdown(&context, &tools, &rows);
    print!("{table}");
    fs::create_dir_all(&options.out).map_err(|e| format!("{}: {e}", options.out.display()))?;
    let mut files = vec![("results.md", table), ("samples.json", samples_json(&context, &tools, &rows))];
    match perf_report(&context, &tools, &rows) {
        Some(report) => files.push(("report.json", report)),
        // An older run's must not pass for this one's.
        None => drop(fs::remove_file(options.out.join("report.json"))),
    }
    for (name, text) in files {
        let path = options.out.join(name);
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("wrote {}", path.display());
    }
    if let Some(warning) = context.warning() {
        eprintln!("{warning}");
    }
    Ok(!rows.iter().any(|r| matches!(r.samples, Err(Gap::Failed(_)))))
}

/// The commit of rok that was measured, and whether the files differ from it.
fn commit() -> String {
    let git = |args: &[&str]| answer(&[&["git", "-C", env!("CARGO_MANIFEST_DIR")], args].concat());
    let changed = if git(&["status", "--porcelain"]).is_some() { " with changes" } else { "" };
    git(&["rev-parse", "--short=12", "HEAD"]).map_or("unknown".to_owned(), |c| format!("{c}{changed}"))
}
