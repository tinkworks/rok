//! What the tests of the Cranelift back end share, in tests/cranelift.rs and in src/codegen/cranelift/tests.rs: a
//! program built as `rok build --release` builds it, with rok's runtime and linker, and run here and in the
//! interpreter. It takes what it uses from the module that includes it.

use std::fs;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Body, DefId, Failed, Limits, Parts, Program, Stop, Why, X86_64_LINUX, executable, parse, run};

/// What the runtime says for a reason to stop, as `quick`'s does.
fn said(why: Why) -> &'static str {
    match why {
        Why::Overflow => "integer overflow",
        Why::DivideByZero => "division by zero",
        Why::DivideOverflow => "smallest number divided by -1",
        Why::Shift => "shift by too many bits",
        Why::Conversion => "number doesn't fit the type it is converted to",
        Why::Bounds { .. } => "index out of bounds",
        Why::ArrayLength => "no memory for an array this large",
    }
}

/// How a program ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ended {
    pub(crate) output: String,
    pub(crate) errors: String,
    /// The exit code, or the signal that stopped it as a negative number.
    pub(crate) how: i32,
}

/// The signal of `int3`, which a panic ends with, as `brk` does on arm64: `SIGTRAP`.
pub(crate) const TRAPPED: i32 = -5;

/// The program as a release build runs it: overflow of `+ - *`, negation and shifts wraps.
fn released(p: &Program) -> Program {
    let mut text = p.print();
    for op in ["add", "sub", "mul", "neg", "shl", "shr"] {
        text = text.replace(&format!("checked_{op} "), &format!("wrapping_{op} "));
    }
    parse(&text).unwrap()
}

/// How the interpreter ends a release build of it, if the program itself ends it.
pub(crate) fn interpreted(p: &Program) -> Option<Ended> {
    let p = released(p);
    let limits = Limits { steps: 5_000_000, memory: 64 << 20 };
    let ran = run(&p, &X86_64_LINUX, limits, p.def("main").unwrap(), &[]);
    let output = String::from_utf8(ran.output).unwrap();
    match ran.result {
        Ok(_) => Some(Ended { output, errors: String::new(), how: 0 }),
        Err(Stop::Panic { why, def, node }) => {
            let errors = format!("panic: {} at node {} of {}\n", said(why), node.0, p.names[def.0 as usize]);
            Some(Ended { output, errors, how: TRAPPED })
        }
        Err(_) => None,
    }
}

/// The executable of a program whose `main` returns nothing, on up to `threads` threads.
pub(crate) fn built(p: &Program, threads: usize) -> Result<Vec<u8>, Failed> {
    let functions: Vec<(DefId, &Body)> = p.bodies.iter().map(|(def, body)| (*def, body)).collect();
    let name = |def: DefId| p.names[def.0 as usize].clone();
    executable(Parts { functions: &functions, name: &name, main: p.def("main").unwrap(), number: None }, threads)
}

/// Where the files go: `cranelift` in `CARGO_TARGET_TMPDIR`, which the module that includes this sets.
pub(crate) fn folder() -> PathBuf {
    let dir = super::tmp().join("cranelift");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes the program's executable as `name`. nextest runs each test in a process of its own, several at once, so the
/// files are named by the process: one test never runs another's half written.
pub(crate) fn linked(name: &str, p: &Program) -> Result<PathBuf, Failed> {
    let exe = folder().join(format!("{name}-{}", std::process::id()));
    write_executable(&exe, &built(p, 2)?);
    Ok(exe)
}

/// A new file, so that no process has the old one open, made executable.
pub(crate) fn write_executable(path: &Path, bytes: &[u8]) {
    let _ = fs::remove_file(path);
    fs::write(path, bytes).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    fs::set_permissions(path, permissions).unwrap();
}

pub(crate) fn executed(exe: &Path) -> Ended {
    let done = Command::new(exe).output().unwrap();
    let how = done.status.code().unwrap_or_else(|| -done.status.signal().unwrap_or(0));
    Ended { output: String::from_utf8(done.stdout).unwrap(), errors: String::from_utf8(done.stderr).unwrap(), how }
}

/// What running programs here and in the interpreter found.
#[derive(Debug, Default)]
pub(crate) struct Compared {
    /// Those that end otherwise here, with how each ended in both.
    pub(crate) wrong: Vec<String>,
    /// How many returned, and how many stopped, in the interpreter. Those that reach one of its limits aren't run.
    pub(crate) returned: usize,
    pub(crate) stopped: usize,
    /// How each ended here, by its place in the list.
    pub(crate) ended: Vec<Option<Ended>>,
}

/// Runs each program here and in the interpreter.
pub(crate) fn differences(name: &str, programs: &[Program]) -> Compared {
    let mut found = Compared::default();
    for (i, p) in programs.iter().enumerate() {
        found.ended.push(None);
        let Some(expected) = interpreted(p) else { continue };
        *(if expected.how == 0 { &mut found.returned } else { &mut found.stopped }) += 1;
        let exe = linked(&format!("{name}-{i}"), p).unwrap_or_else(|e| panic!("{e}\n{}", p.print()));
        let ended = executed(&exe);
        let _ = fs::remove_file(&exe);
        if ended != expected {
            found.wrong.push(format!("{ended:?}, not {expected:?}\n{}", p.print()));
        }
        found.ended[i] = Some(ended);
    }
    found
}
