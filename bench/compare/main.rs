//! Times rok against rustc: `cargo bench --bench compare`. See README.md in this folder.

#[path = "mod.rs"]
mod compare;
mod tools;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use compare::machine::{Machine, commit, load};
use compare::process::{answer, output};
use compare::report::{Context, markdown, perf_report, samples_json};
use compare::{Gap, Plan, measure, programs};

struct Options {
    program: String,
    tool: String,
    runs: u16,
    warmups: u16,
    limit: u32,
    rok: Option<PathBuf>,
    out: PathBuf,
    sources: Option<PathBuf>,
}

impl Options {
    /// Reads the command line; a wrong one ends the program with 2.
    fn read() -> Self {
        let option =
            |name: &'static str, default: &'static str, help: &'static str| Arg::new(name).long(name).default_value(default).help(help);
        let matches = Command::new("compare")
            .about("Times rok against rustc on the same programs, and compares what they print")
            .arg(option("program", "", "Only the programs whose name contains this").hide_default_value(true))
            .arg(option("tool", "", "Only the compilers whose name contains this").hide_default_value(true))
            .arg(option("runs", "10", "Runs that count").value_parser(value_parser!(u16).range(1..)))
            .arg(option("warmups", "3", "Runs before them that don't").value_parser(value_parser!(u16)))
            .arg(option("limit", "300", "Seconds after which one command counts as hung").value_parser(value_parser!(u32)))
            .arg(
                Arg::new("rok")
                    .long("rok")
                    .value_name("PATH")
                    .value_parser(value_parser!(PathBuf))
                    .help("Another rok to time instead of the one that cargo built with this"),
            )
            .arg(
                option("out", concat!(env!("CARGO_TARGET_TMPDIR"), "/compare"), "The folder for results.md, samples.json and report.json")
                    .value_parser(value_parser!(PathBuf)),
            )
            .arg(
                Arg::new("sources")
                    .long("sources")
                    .value_name("DIR")
                    .value_parser(value_parser!(PathBuf))
                    .help("Only write the programs to this folder, in both languages and with their output, to time them by hand"),
            )
            // Cargo passes this to every benchmark.
            .arg(Arg::new("bench").long("bench").action(ArgAction::SetTrue).hide(true))
            .get_matches();
        Self {
            program: get(&matches, "program"),
            tool: get(&matches, "tool"),
            runs: get(&matches, "runs"),
            warmups: get(&matches, "warmups"),
            limit: get(&matches, "limit"),
            rok: matches.get_one("rok").cloned(),
            out: get(&matches, "out"),
            sources: matches.get_one("sources").cloned(),
        }
    }
}

fn get<T: Clone + Send + Sync + 'static>(matches: &ArgMatches, name: &str) -> T {
    matches.get_one::<T>(name).cloned().expect("it has a default")
}

fn main() -> ExitCode {
    match compare(&Options::read()) {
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
    if let Some(dir) = &options.sources {
        if programs.is_empty() {
            return Err("no program has that name".to_owned());
        }
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for path in programs::write(&programs, dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            println!("{}", path.display());
        }
        return Ok(true);
    }
    let mut tools = tools::all(options.rok.as_deref())?;
    tools.retain(|t| t.name.contains(&options.tool));
    if programs.is_empty() || tools.is_empty() {
        return Err("no program or no compiler has that name".to_owned());
    }
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-{}", std::process::id()));
    let limit = Duration::from_secs(options.limit.into());
    let plan = Plan { warmups: options.warmups.into(), runs: options.runs.into(), limit, work };
    let machine = Machine::read(Path::new(env!("CARGO_TARGET_TMPDIR")))?;
    let date = answer(&["date", "-u", "+%Y-%m-%d %H:%M UTC"]).ok_or("no date")?;

    let mut loads = Vec::new();
    let rows = measure(&plan, &programs, &tools, |name| {
        loads.extend(load());
        eprintln!("{name}: load {}", loads.last().map_or("unknown".to_owned(), |l| format!("{l:.1}")));
    })?;
    loads.extend(load());
    let range = loads.iter().copied().reduce(f64::min).zip(loads.iter().copied().reduce(f64::max));
    let commit = commit(|args| output(&[&["git", "-C", env!("CARGO_MANIFEST_DIR")], args].concat()));
    let context = Context { machine, date, commit, load: range, warmups: plan.warmups, runs: plan.runs };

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
