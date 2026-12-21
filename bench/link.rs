//! Links a program the size of `program.rs`'s 100,000 lines, and patches one function of it (#7):
//! `cargo bench --bench link`. See bench/README.md. The functions are hand-assembled until there is a back
//! end. It runs the linked and the patched program first, where it can.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[path = "../tests/program/mod.rs"]
#[expect(dead_code, clippy::unwrap_used, reason = "written for the linker's tests, which use the rest")]
mod program;

use program::{Program, Rng, Step};
use rok::artifact::{ArtifactId, Artifacts, Symbols};
use rok::link::{DEFAULT_SPARE, Image, Options, Times, write};
use rok::target::Target;

/// `program.rs`'s functions; the rest of its definitions are structs.
const FUNCTIONS: usize = 9211;
const RUNS: usize = 200;

/// About what the quick back end should make of `program.rs`'s functions: each has 58 to 82 instructions, with one
/// call to the function before, three checks that call the panic function and a load of a constant.
fn large() -> Program {
    let mut rng = Rng(7);
    let function = |i: usize| {
        let n = u16::try_from(i % 0xffff).unwrap_or(0);
        let mut steps = vec![Step::Check, Step::Load(i % 5), Step::Check];
        steps.extend((0..19 + rng.below(13)).map(|k| if k % 2 == 0 { Step::Add(5) } else { Step::Xor(n) }));
        steps.push(Step::Check);
        steps.extend(i.checked_sub(1).map(Step::Call));
        steps
    };
    let functions = (0..FUNCTIONS).map(function).collect();
    Program { functions, data: vec![3, 1, 4, 1, 5], message: "large\n".to_string() }
}

fn print(what: &str, mut samples: Vec<Duration>) {
    samples.sort();
    println!("  {what:<44} min {:>9.1?}  median {:>9.1?}", samples[0], samples[samples.len() / 2]);
}

/// `RUNS` results of `f`, after a few to warm up.
fn sample<T>(mut f: impl FnMut() -> T) -> Vec<T> {
    (0..10).for_each(|_| drop(f()));
    (0..RUNS).map(|_| f()).collect()
}

fn time<T>(f: impl FnOnce() -> T) -> (Duration, T) {
    let t = Instant::now();
    let out = black_box(f());
    (t.elapsed(), out)
}

fn run(path: &Path, p: &Program) -> Duration {
    let (took, out) = time(|| Command::new(path).output().expect("the program starts"));
    assert_eq!((out.stdout, out.status.code()), (p.expected().0, Some(p.expected().1)));
    took
}

/// Function `i` with these steps, alone.
fn one(p: &Program, i: usize, steps: Vec<Step>) -> (Program, Symbols, Artifacts, ArtifactId) {
    let mut p = p.clone();
    p.functions[i] = steps;
    let (mut symbols, mut artifacts) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
    let id = p.function(&mut symbols, &mut artifacts, i);
    (p, symbols, artifacts, id)
}

/// The functions made by `parts` threads, joined into one store.
fn join(p: &Program, parts: usize) {
    let part = |part: usize| {
        let (mut symbols, mut artifacts) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
        for i in p.functions.len() * part / parts..p.functions.len() * (part + 1) / parts {
            p.function(&mut symbols, &mut artifacts, i);
        }
        (symbols, artifacts)
    };
    let made: Vec<_> = (0..parts).map(part).collect();
    let join = || {
        let (mut symbols, mut all) = (Symbols::new(), Artifacts::new(Target::AARCH64_MACOS));
        for (theirs, part) in &made {
            all.append(&mut symbols, part, theirs).expect("they join");
        }
        (symbols, all)
    };
    print(&format!("joining the stores of {parts} threads"), sample(|| time(join).0));
}

fn main() {
    let runs_here = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-link");
    fs::create_dir_all(&folder).expect("the folder can be made");
    let path = folder.join("program");

    let p = large();
    let (symbols, artifacts, entry) = p.build();
    let ids: Vec<ArtifactId> = artifacts.ids().collect();
    let options = |threads| Options { entry, identifier: "large", spare: DEFAULT_SPARE, threads };
    let link = |threads| Image::link(&symbols, &artifacts, &ids, &options(threads)).expect("it links");
    let (image, _) = link(1);
    let code: usize = artifacts.iter().map(|a| a.bytes.len()).sum();
    let relocs: usize = artifacts.iter().map(|a| a.relocs.len()).sum();
    println!("{} artifacts, {code} bytes, {relocs} relocations; the file is {} bytes", artifacts.len(), image.bytes().len());

    write(&path, &image).expect("it is written");
    if runs_here {
        println!("  first run of a new file {:.1?}, second {:.1?}", run(&path, &p), run(&path, &p));
    }
    join(&p, 8);

    for threads in [1, 2, 4, 8] {
        println!("full link, {threads} threads:");
        let parts = sample(|| {
            let (link, (image, times)) = time(|| link(threads));
            let (file, ()) = time(|| write(&path, &image).expect("it is written"));
            (times, link, file)
        });
        let part = |what, f: fn(&Times) -> Duration| print(what, parts.iter().map(|(t, ..)| f(t)).collect());
        part("layout", |t| t.layout);
        part("contents: headers, code, symbols", |t| t.contents);
        part("relocations", |t| t.relocations);
        part("signing", |t| t.signing);
        part("reading the tables back", |t| t.reading);
        print("all of the link, in memory", parts.iter().map(|p| p.1).collect());
        print("file write and rename", parts.iter().map(|p| p.2).collect());
        print("link and file", parts.iter().map(|p| p.1 + p.2).collect());
    }

    // Function 5000 alternates between two bodies: of its size, or one that doesn't fit and stays moved.
    let same = p.functions[5000].clone();
    let mut edited = same.clone();
    edited[3] = Step::Add(77);
    let grown: Vec<Step> = same.iter().chain(&[Step::Add(1); 30]).copied().collect();
    let mut grown_too = grown.clone();
    grown_too[3] = Step::Add(77);
    for (what, a, b) in [("fits its place", &edited, &same), ("lives in the spare room", &grown, &grown_too)] {
        println!("patch of one function that {what}:");
        let bodies = [a, b].map(|steps| one(&p, 5000, steps.clone()));
        let (mut image, _) = link(1);
        let mut i = 0;
        let mut edit = || {
            let (program, symbols, artifacts, id) = &bodies[i % 2];
            i += 1;
            let (memory, change) = time(|| image.patch(symbols, artifacts, &[*id]).expect("it can be patched"));
            let (file, ()) = time(|| write(&path, &image).expect("it is written"));
            let (first, second) = if runs_here { (run(&path, program), run(&path, program)) } else { Default::default() };
            (memory, file, first, second, change)
        };
        let (first, .., change) = edit();
        println!("  the first, which indexes the names: {first:.1?}, {} pages hashed", change.pages);
        let times = sample(&mut edit);
        print("in memory, signing included", times.iter().map(|t| t.0).collect());
        print("file write and rename", times.iter().map(|t| t.1).collect());
        print("patch and file", times.iter().map(|t| t.0 + t.1).collect());
        if runs_here {
            print("first run, to its end", times.iter().map(|t| t.2).collect());
            print("second run", times.iter().map(|t| t.3).collect());
            print("edit to output: patch, file, first run", times.iter().map(|t| t.0 + t.1 + t.2).collect());
        }
        image.verify().expect("the signature is right");
        assert!(fs::read(&path).expect("it is there") == image.bytes());
    }
    println!("reading a file to patch it:");
    let read = || Image::parse(&Target::AARCH64_MACOS, fs::read(&path).expect("it is there")).expect("it is rok's");
    print("read and parse", sample(|| time(read).0));
    fs::remove_dir_all(&folder).expect("the folder can be removed");
}
