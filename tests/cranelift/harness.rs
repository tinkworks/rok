//! What the tests of the Cranelift back end share, in tests/cranelift.rs and in src/codegen/cranelift/tests.rs: a
//! runtime in C, an ELF object of a store, linking by the system's `cc`, and running a program here and in the
//! interpreter. It takes what it uses from the module that includes it.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use object::write::{Object, Relocation, StandardSection, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope, elf};

use super::{
    ArtifactId, ArtifactKind, Artifacts, Cranelift, DataRef, DefId, Error, Limits, Origin, Program, Stop, Why, X86_64_LINUX, parse, run,
};

/// The runtime of these tests: what `quick`'s arm64 runtime does, in C, under the same names.
const RUNTIME: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void out(int fd, const char *p, size_t n) {
    while (n > 0) {
        ssize_t w = write(fd, p, n);
        if (w <= 0) _exit(74);
        p += w;
        n -= (size_t)w;
    }
}

void rt_print(const char *p, int64_t n) __asm__("rok.rt.print");
void rt_print(const char *p, int64_t n) { out(1, p, (size_t)n); out(1, "\n", 1); }

void rt_print_i64(int64_t x) __asm__("rok.rt.print_i64");
void rt_print_i64(int64_t x) {
    char text[32];
    int n = snprintf(text, sizeof text, "%lld\n", (long long)x);
    out(1, text, (size_t)n);
}

void *rt_alloc_array(int64_t count, int64_t size) __asm__("rok.rt.alloc_array");
void *rt_alloc_array(int64_t count, int64_t size) {
    return calloc(count > 0 ? (size_t)count : 1, size > 0 ? (size_t)size : 1);
}

static void panic(const char *why, const uint8_t *name, int64_t node) {
    uint32_t len;
    memcpy(&len, name, 4);
    char text[256];
    int n = snprintf(text, sizeof text, "panic: %s at node %lld of %.*s\n", why, (long long)node, (int)len, (const char *)name + 4);
    out(2, text, (size_t)n);
    __builtin_trap();
}

#define PANIC(kind, why) \
    void rt_panic_##kind(const uint8_t *name, int64_t node) __asm__("rok.rt.panic." #kind); \
    void rt_panic_##kind(const uint8_t *name, int64_t node) { panic(why, name, node); }
PANIC(bounds, "index out of bounds")
PANIC(overflow, "integer overflow")
PANIC(divide, "division by zero")
PANIC(divide_overflow, "smallest number divided by -1")
PANIC(shift, "shift by too many bits")
PANIC(convert, "number doesn't fit the type it is converted to")
PANIC(memory, "no memory for an array this large")
"#;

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

/// The signal of `__builtin_trap`.
pub(crate) const TRAPPED: i32 = -4;

/// The program as a release build runs it: overflow of `+ - *`, negation and shifts wraps.
fn released(p: &Program) -> Program {
    let mut text = p.print();
    for op in ["add", "sub", "mul", "neg", "shl", "shr"] {
        text = text.replace(&format!("checked_{op} "), &format!("wrapping_{op} "));
    }
    parse(&text).unwrap()
}

/// How the interpreter ends a release build of it, if the program itself ends it. `prefix` starts each name.
pub(crate) fn interpreted(p: &Program, prefix: &str) -> Option<Ended> {
    let p = released(p);
    let limits = Limits { steps: 5_000_000, memory: 64 << 20 };
    let ran = run(&p, &X86_64_LINUX, limits, p.def("main").unwrap(), &[]);
    let output = String::from_utf8(ran.output).unwrap();
    match ran.result {
        Ok(_) => Some(Ended { output, errors: String::new(), how: 0 }),
        Err(Stop::Panic { why, def, node }) => {
            let errors = format!("panic: {} at node {} of {prefix}{}\n", said(why), node.0, p.names[def.0 as usize]);
            Some(Ended { output, errors, how: TRAPPED })
        }
        Err(_) => None,
    }
}

/// The programs' functions in one store, each name after its prefix, and what the artifacts can't hold.
fn compiled(programs: &[(String, &Program)]) -> Result<(Artifacts, HashMap<ArtifactId, Vec<DataRef>>), Error> {
    let mut store = Artifacts::new(X86_64_LINUX);
    let mut back = Cranelift::new(&store)?;
    let mut data = HashMap::new();
    for (prefix, p) in programs {
        let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(&format!("{prefix}{}", p.names[def.0 as usize]), Origin::Rok);
        for (def, body) in &p.bodies {
            let made = back.function(&mut store, symbols, *def, body)?;
            data.insert(made.id, made.data);
        }
    }
    Ok((store, data))
}

/// An ELF object of everything in the store.
fn object(store: &Artifacts, data: &HashMap<ArtifactId, Vec<DataRef>>) -> Vec<u8> {
    let mut obj = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    let (text, rodata) = (obj.section_id(StandardSection::Text), obj.section_id(StandardSection::ReadOnlyData));
    let mut symbols = HashMap::new();
    let mut placed = Vec::new();
    for id in store.ids() {
        let a = store.get(id).unwrap();
        let (section, kind) = if a.kind == ArtifactKind::Code { (text, SymbolKind::Text) } else { (rodata, SymbolKind::Data) };
        let at = obj.append_section_data(section, a.bytes, u64::from(a.align));
        let symbol = obj.add_symbol(Symbol {
            name: store.name(a.symbol).as_bytes().to_vec(),
            value: at,
            size: a.bytes.len() as u64,
            kind,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        symbols.insert(a.symbol, symbol);
        placed.push((id, section, at));
    }
    let mut symbol = |obj: &mut Object<'_>, s| {
        *symbols.entry(s).or_insert_with(|| {
            obj.add_symbol(Symbol {
                name: store.name(s).as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Unknown,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            })
        })
    };
    for (id, section, at) in placed {
        let a = store.get(id).unwrap();
        for r in a.relocs {
            let s = symbol(&mut obj, r.target);
            let flags = RelocationFlags::Elf { r_type: elf::R_X86_64_PLT32 };
            obj.add_relocation(section, Relocation { offset: at + u64::from(r.offset), symbol: s, addend: -4, flags }).unwrap();
        }
        for r in data.get(&id).into_iter().flatten() {
            let s = symbol(&mut obj, r.target);
            let flags = RelocationFlags::Elf { r_type: elf::R_X86_64_PC32 };
            obj.add_relocation(section, Relocation { offset: at + u64::from(r.offset), symbol: s, addend: r.addend.into(), flags })
                .unwrap();
        }
    }
    obj.write().unwrap()
}

/// Where the files go: `cranelift` in `CARGO_TARGET_TMPDIR`, which the module that includes this sets.
pub(crate) fn folder() -> PathBuf {
    let dir = super::tmp().join("cranelift");
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cc(args: &[&Path], out: &Path, compile_only: bool) {
    let mut c = Command::new("cc");
    c.args(["-O1", "-w"]);
    if compile_only {
        c.arg("-c");
    }
    let status = c.args(args).arg("-o").arg(out).status().expect("the system's C compiler, cc");
    assert!(status.success(), "cc failed for {}", out.display());
}

/// The runtime, compiled once in each process. nextest runs each test in a process of its own, several at once, so the
/// files are named by the process: one test never reads another's half written.
fn runtime() -> &'static Path {
    static MADE: OnceLock<PathBuf> = OnceLock::new();
    MADE.get_or_init(|| {
        let (dir, id) = (folder(), std::process::id());
        let (c, o) = (dir.join(format!("runtime-{id}.c")), dir.join(format!("runtime-{id}.o")));
        fs::write(&c, RUNTIME).unwrap();
        cc(&[&c], &o, true);
        o
    })
}

/// Links programs into one executable, which runs the one whose number it is given.
pub(crate) fn linked(name: &str, programs: &[(String, &Program)]) -> Result<PathBuf, Error> {
    let (store, data) = compiled(programs)?;
    let dir = folder();
    let (obj, main, exe) = (dir.join(format!("{name}.o")), dir.join(format!("{name}.c")), dir.join(name));
    fs::write(&obj, object(&store, &data)).unwrap();
    let mut driver = String::from("#include <stdlib.h>\n");
    for (i, (prefix, _)) in programs.iter().enumerate() {
        writeln!(driver, "void p{i}(void) __asm__(\"{prefix}main\");").unwrap();
    }
    driver.push_str("static void (*const mains[])(void) = {");
    for i in 0..programs.len() {
        write!(driver, "p{i}, ").unwrap();
    }
    driver.push_str("};\nint main(int argc, char **argv) { mains[atoi(argv[1])](); return 0; }\n");
    fs::write(&main, driver).unwrap();
    cc(&[&main, &obj, runtime()], &exe, false);
    Ok(exe)
}

pub(crate) fn executed(exe: &Path, i: usize) -> Ended {
    let done = Command::new(exe).arg(i.to_string()).output().unwrap();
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
}

/// Runs each program here and in the interpreter.
pub(crate) fn differences(name: &str, programs: &[Program]) -> Compared {
    let named: Vec<_> = programs.iter().enumerate().map(|(i, p)| (format!("p{i}."), p)).collect();
    let exe = linked(name, &named).unwrap_or_else(|e| panic!("{e}"));
    let mut found = Compared::default();
    for (i, (prefix, p)) in named.iter().enumerate() {
        let Some(expected) = interpreted(p, prefix) else { continue };
        *(if expected.how == 0 { &mut found.returned } else { &mut found.stopped }) += 1;
        let ended = executed(&exe, i);
        if ended != expected {
            found.wrong.push(format!("{ended:?}, not {expected:?}\n{}", p.print()));
        }
    }
    found
}
