//! The results as a table to read, as a file with every sample, and as a report for perf-report.

use std::fmt::Write as _;

use super::machine::Machine;
use super::process::ENVIRONMENT;
use super::{Gap, Metric, Row, Tool, median};

/// Everything about a run but its rows.
pub(crate) struct Context {
    pub(crate) machine: Machine,
    /// UTC.
    pub(crate) date: String,
    pub(crate) commit: String,
    /// The lowest and highest 1-minute load average seen: before each program and at the end.
    pub(crate) load: Option<(f64, f64)>,
    pub(crate) warmups: usize,
    pub(crate) runs: usize,
}

impl Metric {
    const ALL: [Self; 9] = [
        Self::Compile,
        Self::Warm,
        Self::Edit,
        Self::EditToOutput,
        Self::Run,
        Self::Size,
        Self::Stripped,
        Self::CompileMemory,
        Self::RunMemory,
    ];

    /// Its heading, its name in the files, and its unit there.
    fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Compile => ("Cold compile to a runnable file, or a cold check for the checkers", "compile", "ms"),
            Self::Warm => ("The same command again, nothing changed", "warm", "ms"),
            Self::Edit => ("Compile after editing one function's body", "edit", "ms"),
            Self::EditToOutput => ("The same, and the new program's first run to its end", "edit to output", "ms"),
            Self::Run => ("Run (for `hello`, this is start-up)", "run", "ms"),
            Self::Size => ("File size", "size", "bytes"),
            Self::Stripped => ("File size, stripped", "stripped size", "bytes"),
            Self::CompileMemory => ("Peak memory of the compile", "compile memory", "bytes"),
            Self::RunMemory => ("Peak memory of the run", "run memory", "bytes"),
        }
    }
}

impl Context {
    /// A line of warning if other work was in the way: more than a quarter of the cores were busy.
    pub(crate) fn warning(&self) -> Option<String> {
        let cpus = self.machine.cpus;
        let Some((_, high)) = self.load else { return Some("**The load average is unknown.**".to_owned()) };
        let limit = f64::from(u32::try_from(cpus).unwrap_or(u32::MAX)) / 4.0;
        (high > limit)
            .then(|| format!("**The load was high** (over {limit} on {cpus} cores): other work made these times longer and noisier."))
    }

    /// What a compiler could use. The load says how much of it other work took.
    fn allowance(&self) -> String {
        format!("up to {} cores, no jobserver", self.machine.cpus)
    }

    fn load_text(&self) -> String {
        self.load.map_or_else(|| "unknown".to_owned(), |(low, high)| format!("{low:.1} to {high:.1}"))
    }
}

fn gap(gap: &Gap) -> String {
    match gap {
        Gap::NotYet(why) => format!("not yet: {why}"),
        Gap::NotInstalled => "not installed".to_owned(),
        Gap::Failed(why) => format!("failed: {}", why.replace('|', "\\|").replace('\n', " ")),
    }
}

/// Three digits or so: `4.12`, `85.1`, `655`.
fn short(value: f64) -> String {
    let digits = match value {
        v if v < 9.995 => 2,
        v if v < 99.95 => 1,
        _ => 0,
    };
    format!("{value:.digits$}")
}

fn cell(row: &Row) -> String {
    let samples = match &row.samples {
        Ok(samples) => samples,
        Err(why) => return gap(why),
    };
    let Some(middle) = median(samples) else { return "no sample".to_owned() };
    let (scale, unit) = match row.metric.names().2 {
        "ms" => (1.0, "ms"),
        _ if middle < 1e6 => (1e3, "kB"),
        _ => (1e6, "MB"),
    };
    let low = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let high = samples.iter().copied().fold(0.0, f64::max);
    let range = if samples.len() > 1 {
        let spread = if middle > 0.0 { format!(", {:.0}%", (high - low) / middle * 100.0) } else { String::new() };
        format!(" ({} to {}{spread})", short(low / scale), short(high / scale))
    } else {
        String::new()
    };
    // The first run is shown when it lies outside the others.
    let first = row.first.filter(|&f| f < low || f > high).map_or_else(String::new, |f| format!("; first {}", short(f / scale)));
    format!("{} {unit}{range}{first}", short(middle / scale))
}

/// One table for each metric: programs down, tools across.
pub(crate) fn markdown(context: &Context, tools: &[Tool], rows: &[Row]) -> String {
    let Context { machine, date, commit, warmups, runs, .. } = context;
    let mut out = format!(
        "{date}, {} ({} cores, {} GiB), {}, 1-minute load {}, commit {commit}. The median of {runs} runs after {warmups} \
         to warm up, and in brackets the fastest, the slowest and the range between them as a share of the median. \
         \"First\" is the first run of all, the first to warm up, where it lies outside that range. Every run's output was \
         compared; a checker's answer is only its exit status, and one that accepts a type error has failed. A compiler could use {}; of the environment it saw {}.\n\n",
        machine.cpu,
        machine.cpus,
        machine.memory_gib,
        machine.describe(),
        context.load_text(),
        context.allowance(),
        ENVIRONMENT.join(", "),
    );
    if let Some(warning) = context.warning() {
        writeln!(out, "{warning}\n").expect("a String");
    }
    for tool in tools {
        writeln!(out, "- {}: `{}`, {}. It {}.", tool.name, tool.shown(), tool.version, tool.does).expect("a String");
    }
    for metric in Metric::ALL {
        let of: Vec<&Row> = rows.iter().filter(|r| r.metric == metric).collect();
        // Only the tools that this is timed for.
        let across: Vec<usize> = (0..tools.len()).filter(|&t| of.iter().any(|r| r.tool == t)).collect();
        if across.is_empty() {
            continue;
        }
        let names: Vec<&str> = across.iter().map(|&t| tools[t].name.as_str()).collect();
        writeln!(out, "\n### {}\n\n| Program | {} |\n|---|{}", metric.names().0, names.join(" | "), "---|".repeat(names.len()))
            .expect("a String");
        let mut programs: Vec<&str> = of.iter().map(|r| r.program.as_str()).collect();
        programs.dedup();
        for program in programs {
            let cells =
                across.iter().map(|&t| of.iter().find(|r| r.tool == t && r.program == program).map_or_else(String::new, |r| cell(r)));
            writeln!(out, "| {program} | {} |", cells.collect::<Vec<_>>().join(" | ")).expect("a String");
        }
    }
    out
}

/// A JSON string.
pub(crate) fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => write!(out, "\\u{:04x}", u32::from(c)).expect("a String"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn metric_name(tools: &[Tool], row: &Row) -> String {
    quote(&format!("{} / {} / {}", row.program, tools[row.tool].name, row.metric.names().1))
}

/// Every sample, one metric a line, with what was run on what.
pub(crate) fn samples_json(context: &Context, tools: &[Tool], rows: &[Row]) -> String {
    let Context { machine, date, commit, warmups, runs, load } = context;
    let load = load.map_or_else(|| "null".to_owned(), |(low, high)| format!("[{low}, {high}]"));
    let tools_json = tools.iter().map(|t| {
        let [name, version, command, does] = [&t.name, &t.version, &t.shown(), &t.does].map(|text| quote(text));
        format!("    {{ \"name\": {name}, \"version\": {version}, \"command\": {command}, \"does\": {does} }}")
    });
    let rows_json = rows.iter().map(|row| {
        let unit = row.metric.names().2;
        let result = match &row.samples {
            Ok(samples) => {
                let digits = if unit == "ms" { 4 } else { 0 };
                let samples: Vec<String> = samples.iter().map(|s| format!("{s:.digits$}")).collect();
                format!("\"samples\": [{}]", samples.join(", "))
            }
            Err(why) => format!("\"missing\": {}", quote(&gap(why))),
        };
        let first = row.first.map_or_else(String::new, |f| format!(", \"first\": {f:.4}"));
        format!("    {{ \"name\": {}, \"unit\": \"{unit}\", {result}{first} }}", metric_name(tools, row))
    });
    format!(
        "{{\n  \"date\": {},\n  \"commit\": {},\n  \"machine\": {},\n  \"system\": {},\n  \"kernel\": {},\n  \"virtual_machine\": {},\n  \"file_system\": {},\n  \"load\": {load},\n  \"compiler\": {{ \"cpus\": {}, \"jobserver\": null, \"environment\": [{}] }},\n  \"warmups\": {warmups},\n  \
         \"runs\": {runs},\n  \"tools\": [\n{}\n  ],\n  \"metrics\": [\n{}\n  ]\n}}\n",
        quote(date),
        quote(commit),
        machine_json(machine, None),
        quote(&machine.system),
        quote(&machine.kernel),
        machine.virtualized.map_or_else(|| "null".to_owned(), |v| v.to_string()),
        quote(&machine.file_system),
        machine.cpus,
        ENVIRONMENT.iter().map(|name| quote(name)).collect::<Vec<_>>().join(", "),
        tools_json.collect::<Vec<_>>().join(",\n"),
        rows_json.collect::<Vec<_>>().join(",\n"),
    )
}

fn machine_json(machine: &Machine, label: Option<&str>) -> String {
    let label = label.map_or_else(String::new, |l| format!(", \"label\": {}", quote(l)));
    format!(
        "{{ \"os\": {}, \"arch\": {}, \"cpu\": {}, \"cpus\": {}, \"memory_gib\": {}{label} }}",
        quote(std::env::consts::OS),
        quote(std::env::consts::ARCH),
        quote(&machine.cpu),
        machine.cpus,
        machine.memory_gib,
    )
}

/// One run's report as perf-report reads it: a median for each metric that has one. It refuses an empty
/// list, so without any number there is none.
pub(crate) fn perf_report(context: &Context, tools: &[Tool], rows: &[Row]) -> Option<String> {
    let metrics: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let value = median(row.samples.as_ref().ok()?)?;
            let (name, unit) = (metric_name(tools, row), row.metric.names().2);
            Some(format!("    {{ \"name\": {name}, \"value\": {value}, \"unit\": \"{unit}\", \"better\": \"lower\" }}"))
        })
        .collect();
    let machine = machine_json(&context.machine, Some(&format!("{}; {}", context.commit, context.allowance())));
    (!metrics.is_empty())
        .then(|| format!("{{\n  \"version\": 1,\n  \"machine\": {machine},\n  \"metrics\": [\n{}\n  ]\n}}\n", metrics.join(",\n")))
}
