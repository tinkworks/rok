//! The benchmark harness of bench/compare/, with shell scripts for compilers: nothing here is timed for real.

#[path = "../bench/compare/mod.rs"]
mod compare;
#[path = "../bench/compare/tools.rs"]
mod tools;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::yield_now;
use std::time::{Duration, Instant};

use compare::machine::{Machine, commit, file_system, load, parse_load};
use compare::process::{ENVIRONMENT, GUARD, Runner, answer, output, peak_memory};
use compare::programs::{Program, Version, all, generated, write};
use compare::report::{Context, markdown, perf_report, quote, samples_json};
use compare::{Gap, Language, Metric, Plan, Row, Tool, linker, measure, median, order};

/// Writes a shell script that can be started.
fn executable(path: &Path, script: &str) {
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// An empty folder for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-test-{name}"));
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir(&dir).unwrap();
    dir
}

fn plan(dir: &Path) -> Plan {
    Plan { warmups: 2, runs: 3, limit: Duration::from_secs(20), work: dir.join("work") }
}

/// A fake compiler: a shell script that gets the source as `$1`, the output as `$2` and the cache as `$3`.
fn tool(name: &str, script: &str) -> Tool {
    Tool {
        name: name.to_owned(),
        version: "1.0".to_owned(),
        language: Language::Rust,
        compile: ["sh", "-c", script, "sh", "{src}", "{out}", "{cache}"].map(str::to_owned).to_vec(),
        env: vec![],
        incremental: false,
        checks_only: false,
        does: "copies".to_owned(),
        missing: None,
        hidden: vec![],
    }
}

/// The fake programs are shell scripts too, so copying one compiles it.
const COPY: &str = "cp \"$1\" \"$2\" && chmod +x \"$2\"";

fn version(output: &str) -> Version {
    Version { rust: format!("#!/bin/sh\necho {output}\n"), rok: "not a script".to_owned(), output: format!("{output}\n") }
}

fn program(edits: bool) -> Program {
    let edit = |n: usize| version(&format!("edit {n}"));
    Program { name: "fake".to_owned(), base: version("42"), edit: edits.then(|| Box::new(edit) as Box<_>) }
}

fn samples(rows: &[Row], tool: usize, metric: Metric) -> &Result<Vec<f64>, Gap> {
    let mut found = rows.iter().filter(|r| r.tool == tool && r.metric == metric);
    let row = found.next().unwrap_or_else(|| panic!("no {metric:?} for {tool}"));
    assert!(found.next().is_none(), "{metric:?} twice for {tool}");
    &row.samples
}

/// The one failure of a tool, which every metric of it must give.
fn failure(dir: &Path, script: &str, limit: Duration) -> String {
    let tools = [tool("broken", script), tool("good", COPY)];
    let rows = measure(&Plan { limit, ..plan(dir) }, &[program(true)], &tools, |_| {}).unwrap();
    let Err(Gap::Failed(why)) = samples(&rows, 0, Metric::Run) else { panic!("it has a run time") };
    assert!(rows.iter().filter(|r| r.tool == 0 && r.metric != Metric::Compile).all(|r| r.samples == Err(Gap::Failed(why.clone()))));
    // The compiler beside it is timed all the same.
    assert_eq!(samples(&rows, 1, Metric::Run).as_ref().unwrap().len(), 3);
    why.clone()
}

#[test]
fn median_is_the_middle_sample_or_the_mean_of_two() {
    assert_eq!(median(&[]), None);
    assert_eq!(median(&[5.0]), Some(5.0));
    assert_eq!(median(&[9.0, 1.0, 100.0]), Some(9.0));
    assert_eq!(median(&[4.0, 1.0, 100.0, 2.0]), Some(3.0));
}

#[test]
fn every_rok_program_parses_and_the_written_ones_are_formatted() {
    let programs = all();
    assert_eq!(
        programs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["hello", "fib", "sieve", "structs", "1k lines", "10k lines", "100k lines"]
    );
    for program in &programs {
        let edited = program.edit.as_ref().map(|edit| edit(3).rok);
        for text in edited.iter().chain([&program.base.rok]) {
            let tree = rok::syntax::parse(text).unwrap();
            assert!(tree.diagnostics().is_empty(), "{}: {:?}", program.name, tree.diagnostics().first());
            assert!(rok::fmt::format(text).unwrap() == *text, "{} is not formatted", program.name);
        }
    }
}

#[test]
fn sieve_and_structs_are_the_same_text_in_both_languages() {
    let programs = all();
    let (sieve, structs) = (&programs[2].base, &programs[3].base);
    // Both get memory that is zero already.
    let rust = sieve.rok.replace("alloc_array(n + 1)", "&mut vec![false; n + 1]").replace("print_i64(c)", "println!(\"{c}\")");
    assert_eq!(rust, sieve.rust);
    assert_eq!(structs.rok.replace("print_i64(pull)", "println!(\"{pull}\")"), structs.rust);
}

#[test]
fn a_generated_program_has_its_lines_and_an_edit_changes_one_function() {
    let program = generated("10k", 10_000);
    assert_eq!(program.base.rok.lines().count(), 10_000);
    assert_eq!(program.base.rust, generated("again", 10_000).base.rust, "two calls gave two programs");
    let edit = program.edit.unwrap();
    let mut outputs = vec![program.base.output];
    for n in 0..12 {
        let edited = edit(n);
        for (before, after) in [(&program.base.rust, &edited.rust), (&program.base.rok, &edited.rok)] {
            assert_eq!(before.lines().count(), after.lines().count());
            let changed: Vec<usize> = before.lines().zip(after.lines()).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
            let (first, last) = (changed[0], changed[changed.len() - 1]);
            let between: Vec<&str> = after.lines().skip(first).take(last - first).collect();
            assert!(!between.iter().any(|l| l.contains("fn ")), "more than one body changed");
        }
        assert!(!outputs.contains(&edited.output), "edit {n} doesn't show in the output");
        outputs.push(edited.output);
    }
}

#[test]
fn warm_ups_are_dropped_and_only_an_edit_finds_the_cache() {
    let dir = scratch("counts");
    let log = dir.join("log");
    // Says whether the cache was empty, and whether there was an output already.
    let script = format!(
        "{{ ls \"$3\" | grep -q used && printf kept || printf empty; test -e \"$2\" && echo ' old' || echo ' none'; }} >> '{}'; touch \"$3/used\"; {COPY}",
        log.display()
    );
    let tools = [Tool { incremental: true, ..tool("fake", &script) }, tool("plain", COPY)];
    let mut heard = Vec::new();
    let rows = measure(&plan(&dir), &[program(true)], &tools, |name| heard.push(name.to_owned())).unwrap();
    assert_eq!(heard, ["fake"]);
    for metric in [Metric::Compile, Metric::Run, Metric::Warm, Metric::Edit, Metric::EditToOutput] {
        let samples = samples(&rows, 0, metric).as_ref().unwrap();
        assert_eq!(samples.len(), 3, "{metric:?}");
        assert!(samples.iter().all(|&s| s > 0.0));
    }
    let size = f64::from(u32::try_from(program(false).base.rust.len()).unwrap());
    assert_eq!(samples(&rows, 0, Metric::Size), &Ok(vec![size]));
    let [edit, to_output] = [Metric::Edit, Metric::EditToOutput].map(|m| samples(&rows, 0, m).as_ref().unwrap());
    assert!(edit.iter().zip(to_output).all(|(edit, output)| edit < output));
    assert!(!rows.iter().any(|r| r.tool == 1 && r.metric == Metric::Edit), "an edit was timed without a cache");

    let log = fs::read_to_string(log).unwrap();
    let memory = if Path::new("/usr/bin/time").exists() { 3 } else { 0 };
    assert_eq!(log, "empty none\n".repeat(5 + memory) + &"kept old\n".repeat(5 + 5));
    assert!(!dir.join("work").exists(), "the work folder was left behind");
}

#[test]
fn a_wrong_output_gives_no_time() {
    let script = "printf '#!/bin/sh\\necho 41\\n' > \"$2\"; chmod +x \"$2\"";
    let why = failure(&scratch("wrong"), script, Duration::from_secs(20));
    assert_eq!(why, r#"wrong output: "41\n" instead of "42\n""#);
}

#[test]
fn an_edit_that_changes_nothing_gives_no_time() {
    let dir = scratch("stale");
    // A compiler that never builds a second time.
    let script = format!("test -e \"$2\" || {{ {COPY}; }}");
    let tools = [Tool { incremental: true, ..tool("stale", &script) }];
    let rows = measure(&plan(&dir), &[program(true)], &tools, |_| {}).unwrap();
    assert_eq!(samples(&rows, 0, Metric::Warm), &Err(Gap::NotYet("it keeps nothing between builds")));
    assert!(samples(&rows, 0, Metric::Run).is_ok());
    let wrong = Err(Gap::Failed(r#"wrong output: "42\n" instead of "edit 0\n""#.to_owned()));
    assert_eq!(samples(&rows, 0, Metric::Edit), &wrong);
    assert_eq!(samples(&rows, 0, Metric::EditToOutput), &wrong);
}

#[test]
fn a_compiler_that_fails_says_why() {
    let limit = Duration::from_secs(20);
    let why = failure(&scratch("fails"), "echo 'warning: x' >&2; echo 'error: no such thing' >&2; exit 3", limit);
    assert_eq!(why, "compile: exit status 3: error: no such thing");
    assert_eq!(failure(&scratch("names"), "echo \"error: in $1\" >&2; exit 1", limit), "compile: exit status 1: error: in <work>/main.rs");
    assert_eq!(failure(&scratch("signal"), "kill -KILL $$", limit), "compile: signal 9");
    assert_eq!(failure(&scratch("nothing"), "exit 0", limit), "compile: it made no file");
}

#[test]
fn a_command_that_hangs_is_stopped_with_what_it_started() {
    let runner = Runner::new(Duration::from_millis(200), &scratch("hangs").join("work")).unwrap();
    // The process in the background holds the output open: if it were left alive, `run` would say so.
    let argv = ["sh", "-c", "sleep 1000 & sleep 1000"].map(str::to_owned);
    assert_eq!(runner.run(&argv, &[]).err().unwrap(), "still running after 200ms");
}

/// Set for `measures_a_compiler_that_hangs` by the test that starts it.
const HANG_IN: &str = "ROK_COMPARE_TEST_HANG_IN";

#[test]
#[ignore = "started by an_interrupted_run_leaves_nothing_behind"]
fn measures_a_compiler_that_hangs() {
    let Some(dir) = std::env::var_os(HANG_IN).map(PathBuf::from) else { return };
    let script = format!("sleep 1000 & echo $$ > '{0}/new' && mv '{0}/new' '{0}/group'; wait", dir.display());
    let _ = measure(&plan(&dir), &[program(false)], &[tool("hangs", &script)], |_| {});
}

#[test]
fn an_interrupted_run_leaves_nothing_behind() {
    let dir = scratch("interrupted");
    let mut harness = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "measures_a_compiler_that_hangs", "--ignored"])
        .env(HANG_IN, &dir)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let wait_until = |what: &str, done: &dyn Fn() -> bool| {
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(15), "{what}");
            yield_now();
        }
    };
    wait_until("the compiler never started", &|| dir.join("group").exists());
    let group = format!("-{}", fs::read_to_string(dir.join("group")).unwrap().trim());
    let alive = || output(&["/bin/kill", "-0", "--", &group]).is_some();
    assert!(alive() && dir.join("work").exists());
    // What Ctrl-C does: the compiler is in another group, so the terminal doesn't reach it.
    assert!(output(&["/bin/kill", "-INT", &harness.id().to_string()]).is_some());
    assert!(!harness.wait().unwrap().success());
    wait_until("the compiler lives on", &|| !alive());
    wait_until("the work folder is still there", &|| !dir.join("work").exists());
}

#[test]
fn the_guard_works_in_every_shell_that_may_be_sh() {
    // Linux has dash as /bin/sh, macOS has both.
    for shell in ["/bin/sh", "/bin/dash", "/bin/bash"].into_iter().filter(|s| Path::new(s).exists()) {
        let work = scratch("guard").join("work");
        fs::create_dir(&work).unwrap();
        let mut hung = Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
        let mut guard = Command::new(shell).args(["-c", GUARD, "sh"]).arg(&work).stdin(Stdio::piped()).spawn().unwrap();
        writeln!(guard.stdin.take().unwrap(), "{}", hung.id()).unwrap();
        // Its input ended there, as it does when the harness is stopped.
        assert_eq!(hung.wait().unwrap().signal(), Some(9), "{shell}");
        assert!(guard.wait().unwrap().success() && !work.exists(), "{shell}");
    }
}

#[test]
fn a_timed_command_sees_only_the_named_part_of_the_environment() {
    // Cargo sets this for every test, as a build queue sets MAKEFLAGS.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let runner = Runner::new(Duration::from_secs(20), &scratch("environment").join("work")).unwrap();
    let done = runner.run(&["/usr/bin/env".to_owned()], &[("MORE".to_owned(), "1".to_owned())]).unwrap();
    let seen = String::from_utf8(done.stdout).unwrap();
    let names: Vec<&str> = seen.lines().filter_map(|l| Some(l.split_once('=')?.0)).collect();
    assert!(names.contains(&"PATH") && names.contains(&"MORE"), "{seen}");
    assert!(names.iter().all(|n| ENVIRONMENT.contains(n) || *n == "MORE" || n.starts_with("__CF")), "{seen}");
}

#[test]
fn every_tool_follows_every_other_equally_often() {
    assert_eq!(order(3, 0), [] as [usize; 0]);
    for len in 1..7 {
        let mut after = vec![vec![0; len]; len];
        let mut places = vec![vec![0; len]; len];
        for round in 0..2 * len {
            let order = order(round, len);
            order.windows(2).for_each(|w| after[w[0]][w[1]] += 1);
            order.iter().enumerate().for_each(|(place, &tool)| places[tool][place] += 1);
        }
        for (tool, (after, places)) in after.iter().zip(&places).enumerate() {
            assert!(after.iter().enumerate().all(|(next, &n)| n == if next == tool { 0 } else { 2 }), "{len}: {after:?}");
            assert!(places.iter().all(|&n| n == 2), "{len}: {places:?}");
        }
    }
}

#[test]
fn a_commit_is_only_called_unchanged_when_git_says_so() {
    let with = |status: Option<&str>| commit(|args| if args[0] == "status" { status.map(str::to_owned) } else { Some("abc".to_owned()) });
    assert_eq!(with(Some("")), "abc");
    assert_eq!(with(Some(" M x")), "abc with changes");
    assert_eq!(with(None), "abc, perhaps with changes: git status failed");
    assert_eq!(commit(|_| None), "unknown");
}

#[test]
fn a_missing_compiler_is_never_started() {
    let dir = scratch("missing");
    let marker = dir.join("started");
    let script = format!("touch '{}'", marker.display());
    let missing = |gap, language| Tool { incremental: true, missing: Some(gap), language, ..tool("none", &script) };
    // Blood has no programs to write.
    let tools = [missing(Gap::NotYet("no x"), Language::Blood), missing(Gap::NotInstalled, Language::Rok)];
    let rows = measure(&plan(&dir), &[program(true)], &tools, |_| {}).unwrap();
    assert_eq!(rows.len(), 18);
    assert!(rows.iter().all(|r| r.samples == Err(if r.tool == 0 { Gap::NotYet("no x") } else { Gap::NotInstalled })));
    assert!(!marker.exists());
}

fn context(high: f64) -> Context {
    let machine = Machine {
        cpu: "Fast \"1\"".to_owned(),
        cpus: 16,
        memory_gib: 128,
        system: "Ubuntu 1".to_owned(),
        kernel: "Linux 1".to_owned(),
        virtualized: Some(true),
        file_system: "ext4".to_owned(),
    };
    Context { machine, date: "today".to_owned(), commit: "abc".to_owned(), load: Some((1.0, high)), warmups: 3, runs: 3 }
}

#[test]
fn reports_hold_every_sample_and_no_number_for_a_gap() {
    let row = |tool, metric, samples| Row { program: "fib".to_owned(), tool, metric, samples, first: None };
    let tools = [tool("a", COPY), tool("b", COPY)];
    let rows = [
        row(0, Metric::Compile, Ok(vec![90.0, 85.06, 100.4])),
        row(1, Metric::Compile, Err(Gap::NotYet("no x"))),
        row(0, Metric::Size, Ok(vec![497_000.0])),
        row(1, Metric::Size, Err(Gap::Failed("a | b".to_owned()))),
        row(1, Metric::Edit, Err(Gap::NotInstalled)),
    ];
    let table = markdown(&context(1.5), &tools, &rows);
    assert!(table.contains("| Program | a | b |\n|---|---|---|\n| fib | 90.0 ms (85.1 to 100, 17%) | not yet: no x |\n"), "{table}");
    assert!(table.contains("- a: `sh -c cp \"$1\" \"$2\" && chmod +x \"$2\" sh {src} {out} {cache}`, 1.0. It copies.\n"), "{table}");
    assert!(table.contains("Ubuntu 1 (Linux 1, a virtual machine), file system ext4"), "{table}");
    assert!(table.contains("| fib | 497 kB | failed: a \\| b |\n"), "{table}");
    assert!(table.contains("| Program | b |\n|---|---|\n| fib | not installed |\n"), "{table}");

    let json = samples_json(&context(1.5), &tools, &rows);
    assert!(json.contains(r#"{ "name": "fib / a / compile", "unit": "ms", "samples": [90.0000, 85.0600, 100.4000] }"#), "{json}");
    assert!(json.contains(r#"{ "name": "fib / b / compile", "unit": "ms", "missing": "not yet: no x" }"#), "{json}");

    assert!(
        json.contains(r#""command": "sh -c cp \"$1\" \"$2\" && chmod +x \"$2\" sh {src} {out} {cache}", "does": "copies" }"#),
        "{json}"
    );
    assert!(
        json.contains(
            r#""kernel": "Linux 1",
  "virtual_machine": true,
  "file_system": "ext4","#
        ),
        "{json}"
    );
    let could_use = r#""compiler": { "cpus": 16, "jobserver": null, "environment": ["DEVELOPER_DIR", "HOME", "PATH", "TMPDIR"] }"#;
    assert!(json.contains(could_use), "{json}");

    let report = perf_report(&context(1.5), &tools, &rows).unwrap();
    let expected = format!(
        r#"{{
  "version": 1,
  "machine": {{ "os": "{}", "arch": "{}", "cpu": "Fast \"1\"", "cpus": 16, "memory_gib": 128, "label": "abc; up to 16 cores, no jobserver" }},
  "metrics": [
    {{ "name": "fib / a / compile", "value": 90, "unit": "ms", "better": "lower" }},
    {{ "name": "fib / a / size", "value": 497000, "unit": "bytes", "better": "lower" }}
  ]
}}
"#,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    assert_eq!(report, expected);
    assert_eq!(perf_report(&context(1.5), &tools, &rows[1..2]), None);
    assert_eq!(quote("a\"\\\n"), r#""a\"\\\u000a""#);
}

#[test]
fn a_high_load_is_warned_about() {
    let tools = [tool("a", COPY)];
    assert_eq!(context(4.0).warning(), None);
    assert!(!markdown(&context(4.0), &tools, &[]).contains("**"));
    assert!(markdown(&context(4.1), &tools, &[]).contains("**The load was high** (over 4 on 16 cores)"));
    assert!(Context { load: None, ..context(1.0) }.warning().unwrap().contains("unknown"));
}

#[test]
fn facts_about_the_machine_are_read_from_what_its_commands_print() {
    assert_eq!(parse_load("17:06  up 1 day, 18:52, 1 user, load averages: 9.13 9.64 8.88"), Some(9.13));
    assert_eq!(parse_load("10:00:00 up 1 min,  0 users,  load average: 0.52, 0.58, 0.59"), Some(0.52));
    assert_eq!(parse_load("up 1 day"), None);
    assert_eq!(peak_memory("0.01 real\n   1654784  maximum resident set size\n   0  average shared memory size\n"), Some(1_654_784));
    assert_eq!(peak_memory("\tMaximum resident set size (kbytes): 2048\n\tPage size (bytes): 4096\n"), Some(2_097_152));
    assert_eq!(peak_memory("error"), None);
    assert_eq!(answer(&["false"]), None);
    let machine = Machine::read(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
    assert!(machine.cpus > 0 && machine.memory_gib > 0 && !machine.cpu.is_empty() && !machine.system.is_empty());
    assert!(machine.kernel != "unknown" && machine.file_system != "unknown", "{}", machine.describe());
    assert!(load().is_some());
}

#[test]
fn the_file_system_is_that_of_the_nearest_mount() {
    let linux = "sysfs /sys sysfs rw 0 0\n/dev/vda / ext4 rw,relatime 0 0\ntmpfs /tmp tmpfs rw 0 0\n/dev/vdb /my\\040disk xfs rw 0 0\n";
    assert_eq!(file_system(linux, Path::new("/tmp/x")).as_deref(), Some("tmpfs"));
    assert_eq!(file_system(linux, Path::new("/tmpx/y")).as_deref(), Some("ext4"));
    assert_eq!(file_system(linux, Path::new("/my disk/target")).as_deref(), Some("xfs"));
    let macos = "/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)\n\
                 devfs on /dev (devfs, local, nobrowse)\n\
                 /dev/disk3s5 on /System/Volumes/Data (apfs, local, journaled, nobrowse)\n\
                 /dev/disk5s1 on /Volumes/Build (hfs, local, nodev, nosuid, journaled)\n";
    assert_eq!(file_system(macos, Path::new("/System/Volumes/Data/some/folder")).as_deref(), Some("apfs"));
    assert_eq!(file_system(macos, Path::new("/Volumes/Build/rok")).as_deref(), Some("hfs"));
    assert_eq!(file_system("", Path::new("/x")), None);
}

#[test]
fn the_linker_is_read_from_the_command_rustc_prints() {
    let linux = r#"LC_ALL="C" PATH="/a:/b" VSLANG="1033" "cc" "-m64" "/tmp/x.o" "-B/r/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld" "-fuse-ld=lld" "-o" "h""#;
    assert_eq!(linker(linux), "`cc`, which starts rustc's own LLD");
    let macos = r#"LC_ALL="C" PATH="/a b/bin:/c" VSLANG="1033" ZERO_AR_DATE="1" "/usr/bin/cc" "-arch" "arm64" "/tmp/x.o" "-o" "h""#;
    assert_eq!(linker(macos), "`cc` and the system's default linker");
    // As rustc 1.100.1 prints it on macOS.
    let unset = r#"env -u IPHONEOS_DEPLOYMENT_TARGET -u TVOS_DEPLOYMENT_TARGET -u XROS_DEPLOYMENT_TARGET LC_ALL="C" PATH="/a b:/c" VSLANG="1033" "cc" "-arch" "arm64" "-o" "h""#;
    assert_eq!(linker(unset), "`cc` and the system's default linker");
    assert_eq!(linker("env -u A"), "a linker that rustc didn't name");
    assert_eq!(linker(r#""cc" "-fuse-ld=mold" "-o" "h""#), "`cc`, which starts `mold`");
    assert_eq!(linker("A=1"), "a linker that rustc didn't name");
}

#[test]
fn a_tool_that_only_checks_has_no_run_and_its_failure_is_one() {
    let dir = scratch("checks");
    let checks = |script: &str| Tool { incremental: true, checks_only: true, ..tool("check", script) };
    // Makes no file, as a checker doesn't.
    let tools = [checks("grep -q echo \"$1\""), checks("echo 'error: wrong' >&2; exit 3")];
    let rows = measure(&plan(&dir), &[program(true)], &tools, |_| {}).unwrap();
    for metric in [Metric::Compile, Metric::Edit] {
        assert_eq!(samples(&rows, 0, metric).as_ref().unwrap().len(), 3, "{metric:?}");
        assert_eq!(samples(&rows, 1, metric), &Err(Gap::Failed("compile: exit status 3: error: wrong".to_owned())));
    }
    assert_eq!(samples(&rows, 0, Metric::Warm), &Err(Gap::NotYet("it keeps nothing between builds")));
    // One that says yes to everything has checked nothing.
    let accepting = measure(&plan(&dir), &[program(true)], &[checks("exit 0"), tool("good", COPY)], |_| {}).unwrap();
    let accepts = Err(Gap::Failed("check: it accepts a program with a type error".to_owned()));
    assert!(accepting.iter().filter(|r| r.tool == 0).all(|r| r.samples == accepts && r.first.is_none()));
    assert!(samples(&accepting, 1, Metric::Compile).is_ok());
    for metric in [Metric::Run, Metric::Size, Metric::Stripped, Metric::RunMemory, Metric::EditToOutput] {
        assert!(!rows.iter().any(|r| r.metric == metric), "{metric:?} for a checker");
    }
}

#[test]
fn the_first_run_is_kept_apart_and_shown_where_it_differs() {
    let dir = scratch("first");
    // The first compile waits, as one that reads its files for the first time.
    let script = format!("test -e '{0}/once' || {{ touch '{0}/once'; sleep 0.5; }}; {COPY}", dir.display());
    let tools = [tool("slow at first", &script)];
    let rows = measure(&plan(&dir), &[program(false)], &tools, |_| {}).unwrap();
    let compile = rows.iter().find(|r| r.metric == Metric::Compile).unwrap();
    let counted = compile.samples.as_ref().unwrap();
    assert_eq!(counted.len(), 3);
    let first = compile.first.unwrap();
    assert!(counted.iter().all(|&s| s < 400.0) && first >= 500.0, "{first} and {counted:?}");
    let table = markdown(&context(1.0), &tools, &rows);
    assert!(table.contains(&format!("; first {first:.0} |")), "{table}");
    // Without warm-ups no run is set apart, and one within the others isn't shown.
    let rows = measure(&Plan { warmups: 0, ..plan(&dir) }, &[program(false)], &tools, |_| {}).unwrap();
    assert!(rows.iter().all(|r| r.first.is_none()));
    let row = Row { program: "p".to_owned(), tool: 0, metric: Metric::Run, samples: Ok(vec![1.0, 3.0]), first: Some(2.0) };
    assert!(!markdown(&context(1.0), &tools, &[row]).contains("first 2"));
}

#[test]
fn the_programs_are_written_for_timing_by_hand() {
    let dir = scratch("sources");
    let programs: Vec<Program> = all().into_iter().filter(|p| p.name.starts_with("1k")).collect();
    let written = write(&programs, &dir).unwrap();
    let names: Vec<String> = written.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["1k-lines.rs", "1k-lines.rok", "1k-lines.out"]);
    assert_eq!(fs::read_to_string(&written[1]).unwrap(), programs[0].base.rok);
    assert_eq!(fs::read_to_string(&written[1]).unwrap().lines().count(), 1_000);
    assert_eq!(fs::read_to_string(&written[2]).unwrap(), programs[0].base.output);
}

#[test]
fn the_noise_script_sums_up_runs_and_a_failed_run_is_an_error() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/compare/noise.sh");
    let run = |args: &[&str]| {
        let done = Command::new(script).args(args).env_remove("PATH").env("PATH", "/usr/bin:/bin").output().unwrap();
        (done.status.code(), String::from_utf8(done.stdout).unwrap())
    };
    let (code, out) = run(&["3", "true"]);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(out.lines().filter(|l| l.starts_with(|c: char| c.is_ascii_digit())).count(), 3, "{out}");
    assert!(out.contains("\nmeasure\tmedian\tlowest\thighest\trange\nms\t"), "{out}");
    assert_eq!(run(&["2", "false"]).0, Some(1));
    assert_eq!(run(&["0", "true"]).0, Some(2));
    assert_eq!(run(&["2", "no-such-command-here"]).0, Some(4));
}

#[test]
fn the_noise_script_never_reports_a_measure_it_did_not_take() {
    let dir = scratch("noise");
    let noise = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/compare/noise.sh");
    let command = dir.join("command");
    // Its last line has no end, and it prints what the script looks for in the reports.
    executable(&command, r"printf 'elapsed 5\nI refs: 7\nTotal: 7\noops' >&2");
    let run = |valgrind: &str| {
        executable(&dir.join("valgrind"), valgrind);
        let path = format!("{}:/usr/bin:/bin", dir.display());
        let done = Command::new(noise).arg("3").arg(&command).env("PATH", path).output().unwrap();
        (done.status.code(), String::from_utf8(done.stdout).unwrap(), String::from_utf8(done.stderr).unwrap())
    };
    let report = r#"for a; do case $a in --log-file=*) echo "$REPORT" >"${a#*=}" ;; esac; done"#;
    let (code, out, err) = run(&format!("REPORT='==1== I   refs:      1,234\n==1== Total:     56 bytes in 2 blocks'\n{report}"));
    assert_eq!(code, Some(0), "{err}");
    assert!(out.ends_with("instructions\t1234\t1234\t1234\t0.00%\nallocated_bytes\t56\t56\t56\t0.00%\n"), "{out}");
    for line in out.lines().skip(1).take(3) {
        let ms = line.split('\t').nth(1).unwrap();
        assert!(ms != "5" && ms.parse::<f64>().unwrap() > 0.0, "{out}");
    }

    let one = format!("REPORT='I refs: 9'\n{report}");
    for (valgrind, missing) in [("exit 0", "run 1: no instructions"), (one.as_str(), "run 1: no allocated_bytes")] {
        let (code, out, err) = run(valgrind);
        assert_eq!(code, Some(1), "{out}");
        assert!(err.contains(missing) && !out.contains("median"), "{err}{out}");
    }
}

#[test]
fn each_kind_of_rok_build_is_timed_where_it_works() {
    let rok = scratch("kinds").join("rok");
    // The exit codes of a dev and a release build, and what the help says.
    let gaps = |dev: i32, release: i32, help: &str| {
        executable(
            &rok,
            &format!(
                "case \"$*\" in --version) echo 'rok 1' ;; 'help build') echo '{help}' ;; *--release*) exit {release} ;; build*) exit {dev} ;; esac"
            ),
        );
        let tools = tools::all(Some(&rok)).unwrap();
        // What the real rustc says, on whichever system this is.
        let rustc = tools.iter().find(|t| t.name == "rustc -O0").unwrap();
        assert!(rustc.does.contains("through `cc`"), "{}", rustc.does);
        ["rok", "rok release"].map(|name| tools.iter().find(|t| t.name == name).unwrap().missing.clone())
    };
    let none_here = Some(Gap::NotYet("no back end here for this kind of build"));
    let help = "rok build [--release] <PATHS>...";
    assert_eq!(gaps(0, 5, help), [None, none_here.clone()]);
    assert_eq!(gaps(5, 0, help), [none_here.clone(), None]);
    assert_eq!(gaps(5, 5, help), [none_here.clone(), none_here]);
    // Another failure is no gap: it is timed, and its rows say what failed.
    assert_eq!(gaps(0, 1, help), [None, None]);
    // A rok from before `--release`, for which that is a wrong command line.
    assert_eq!(gaps(0, 2, "rok build <PATHS>..."), [None, Some(Gap::NotYet("no release build"))]);
}
