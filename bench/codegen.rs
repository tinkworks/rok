//! Times the machine layer of the back end (#6), and what a check costs the program: `cargo bench --bench codegen`.
//! See bench/README.md. The second part runs the programs it makes, so it needs a Mac with Apple silicon.
#![expect(clippy::wildcard_imports, reason = "it uses most of the instructions and registers")]

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin, SymbolId};
use rok::codegen::arm64::asm::{Asm, Int, Operand};
use rok::codegen::arm64::encode::*;
use rok::codegen::arm64::reg::*;
use rok::codegen::arm64::runtime::{self, Rt};
use rok::link::{DEFAULT_SPARE, Image, Options, write};
use rok::target::Target;

/// The functions of `program.rs`'s 100,000 lines, and about how many of the lines each has.
const FUNCTIONS: usize = 9211;
const LINES: usize = 8;
const RUNS: usize = 200;

fn rok(store: &mut Artifacts, name: &str) -> SymbolId {
    store.intern(name, Origin::Rok).expect("a name")
}

/// About what a line of source makes: two values out of the frame, a checked operation, one back into it, and now
/// and then a comparison and a branch, a bounds check or a constant.
fn body(a: &mut Asm, own: SymbolId, before: Option<SymbolId>, number: usize) {
    let slots: [_; 4] = std::array::from_fn(|_| a.slot(8, 8));
    a.save(X19);
    a.put(mov(W64, X19, X0));
    for s in slots {
        a.store(Store::B64, X0, SP, s.offset());
    }
    for line in 0..LINES {
        let (n, m, d) = (slots[line % 4], slots[(line + 1) % 4], slots[(line + 2) % 4]);
        a.mark(u32::try_from(line * 24).unwrap_or(0), own);
        a.load(Load::U64, X9, SP, n.offset());
        a.load(Load::U64, X10, SP, m.offset());
        match (line + number) % 4 {
            0 => a.add_checked(Int::I64, X9, X9, Operand::Reg(X10)),
            1 => a.sub_checked(Int::I64, X9, X9, Operand::Imm(3)),
            2 => {
                let skip = a.label();
                a.cmp(Int::I64, X9, Operand::Reg(X10));
                a.b_if(Cond::Lt, skip);
                a.constant(X9, 0x1_2345 + number as u64);
                a.bind(skip);
            }
            _ => a.check_bounds(X9, Operand::Reg(X10)),
        }
        a.store(Store::B64, X9, SP, d.offset());
    }
    if let Some(before) = before {
        a.put(mov(W64, X0, X19));
        a.call(before);
    }
    a.ret();
}

/// Makes every function. Without `keep` each is refused at its end, for an operand that doesn't fit: that leaves out
/// its prologue and its copy into the store.
fn functions(names: &[String], keep: bool) -> Artifacts {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store).expect("it can be made");
    let mut before = None;
    for (i, name) in names.iter().enumerate() {
        let own = rok(&mut store, name);
        let made = a.function(&mut store, own, |a, _| {
            body(a, own, before, i);
            if !keep {
                a.put_fitting(None);
            }
        });
        assert_eq!(made.is_ok(), keep);
        before = Some(own);
    }
    store
}

/// The best and the middle of `RUNS` runs, after a few to warm up.
fn sample<T>(mut f: impl FnMut() -> T) -> (Duration, Duration) {
    let mut one = || {
        let t = Instant::now();
        let out = black_box(f());
        let took = t.elapsed();
        drop(out);
        took
    };
    (0..10).for_each(|_| _ = one());
    let mut all: Vec<_> = (0..RUNS).map(|_| one()).collect();
    all.sort();
    (all[0], all[RUNS / 2])
}

#[expect(clippy::cast_precision_loss, reason = "for people to read")]
fn speed(what: &str, bytes: usize, (min, median): (Duration, Duration)) {
    let a_second = |t: Duration| bytes as f64 / t.as_secs_f64();
    println!(
        "  {what:<52} min {min:>8.1?}  median {median:>8.1?}: {:.2} GB/s, {:.0} million instructions/s",
        a_second(median) / 1e9,
        a_second(median) / 4e6
    );
}

fn throughput() {
    let names: Vec<String> = (0..FUNCTIONS).map(|i| format!("rok.program.f{i}")).collect();
    let store = functions(&names, true);
    let code: usize = store.iter().filter(|a| a.kind == ArtifactKind::Code).map(|a| a.bytes.len()).sum();
    let relocs: usize = store.iter().map(|a| a.relocs.len()).sum();
    println!("{} functions, {code} bytes, {relocs} relocations", store.len());
    speed("functions, from names to artifacts", code, sample(|| functions(&names, true)));

    speed("  the same without prologues and the store", code, sample(|| functions(&names, false)));

    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    speed("  the names alone, each there already", code, sample(|| names.iter().map(|n| rok(&mut store, n)).fold(0, |n, _| n + 1)));

    // The encoder alone, into memory that is there already.
    let count = code / 4;
    let mut out = vec![0u32; count];
    let mut encode = |f: fn(u32) -> Option<Inst>| {
        sample(|| {
            for (i, to) in (0u32..).zip(&mut out) {
                *to = f(black_box(i)).map_or(0, Inst::word);
            }
            out.len()
        })
    };
    speed("encoder alone: add of registers", code, encode(|i| Some(add(W64, any(i), any(i >> 4), any(i >> 8)))));
    speed(
        "encoder alone: load with an offset",
        code,
        encode(|i| load(Load::U64, any(i), Mem::Offset(any(i >> 4).into(), i64::from(i & 0xff8)))),
    );
    speed("encoder alone: and with a logical immediate", code, encode(|i| and_imm(W64, any(i), any(i >> 4), 0xff << (i & 31))));
}

fn any(i: u32) -> Reg {
    Reg::new(u8::try_from(i & 15).unwrap_or(0)).unwrap_or(X0)
}

/// How often a loop runs, and how many operations are in it.
const ROUNDS: u64 = 30_000_000;
const OPERATIONS: usize = 8;

/// A program that does one operation again and again: on its own result, or on eight results side by side.
fn program(operation: &dyn Fn(&mut Asm, Reg)) -> impl Fn(bool) -> Image {
    move |chain| {
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let mut a = Asm::new(&mut store).expect("it can be made");
        let main = rok(&mut store, "main");
        let own = |i: usize| [X0, X1, X2, X3, X4, X5, X6, X7][if chain { 0 } else { i }];
        let emit = |a: &mut Asm, _: &mut Artifacts| {
            let (again, array) = (a.label(), a.slot(64, 16));
            a.save(X19);
            a.constant(X19, ROUNDS);
            // What the operations use: 1, 0, 7, and the address of seven indices, each of the next to load.
            a.constant(X9, 1);
            a.constant(X10, 0);
            a.constant(X11, 7);
            a.slot_address(X12, array);
            for i in 0..7u8 {
                a.constant(X13, u64::from(i + 3) % 7);
                a.store(Store::B64, X13, X12, i64::from(i) * 8);
            }
            (0..8).for_each(|i| a.constant(own(i), 0));
            a.bind(again);
            (0..OPERATIONS).for_each(|i| operation(a, own(i)));
            a.put_fitting(subs_imm(W64, X19, X19, 1));
            a.b_if(Cond::Ne, again);
            a.ret();
        };
        a.function(&mut store, main, emit).expect("it is right");
        runtime::add_to(&mut store, main, a.used()).expect("they are right");
        let entry = rok(&mut store, Rt::Start.name());
        let ids: Vec<ArtifactId> = store.ids().collect();
        let options = Options { entry, identifier: "bench", spare: DEFAULT_SPARE, threads: 1 };
        Image::link(&[&store], &ids, &options).expect("it links").0
    }
}

/// The size of a function with this operation once, less one without.
fn size(operation: &dyn Fn(&mut Asm, Reg), times: usize) -> usize {
    let bytes = |times: usize| {
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let mut a = Asm::new(&mut store).expect("it can be made");
        let f = rok(&mut store, "f");
        let emit = |a: &mut Asm, _: &mut Artifacts| {
            for i in 0..times {
                a.mark(u32::try_from(i * 10).unwrap_or(0), f);
                operation(a, X0);
            }
            a.ret();
        };
        let id = a.function(&mut store, f, emit).expect("it is right");
        store.get(id).map_or(0, |a| a.bytes.len())
    };
    bytes(times) - bytes(times - 1)
}

/// The best of some runs.
fn run(path: &Path, image: &Image) -> Duration {
    write(path, image).expect("it is written");
    let one = || {
        let t = Instant::now();
        assert!(Command::new(path).status().expect("it starts").success());
        t.elapsed()
    };
    (0..7).map(|_| one()).min().unwrap_or_default()
}

#[expect(clippy::cast_precision_loss, reason = "for people to read")]
fn checks() {
    type Operation = Box<dyn Fn(&mut Asm, Reg)>;
    let index = |t: Reg| load(Load::U64, t, Mem::Index { base: X12.into(), index: t, extend: Extend::Uxtx, scaled: true });
    let int = Int::I64;
    let pairs: [(&str, Operation, Operation); 7] = [
        ("add", Box::new(|a, t| a.put(add(W64, t, t, X9))), Box::new(move |a, t| a.add_checked(int, t, t, Operand::Reg(X9)))),
        ("mul", Box::new(|a, t| a.put(mul(W64, t, t, X9))), Box::new(move |a, t| a.mul_checked(int, t, t, Operand::Reg(X9)))),
        ("mul, unsigned", Box::new(|a, t| a.put(mul(W64, t, t, X9))), Box::new(|a, t| a.mul_checked(Int::U64, t, t, Operand::Reg(X9)))),
        ("div", Box::new(|a, t| a.put(sdiv(W64, t, t, X9))), Box::new(move |a, t| a.div_checked(int, t, t, X9))),
        (
            "shift left by a register",
            Box::new(|a, t| a.put(lslv(W64, t, t, X9))),
            Box::new(|a, t| a.shift_checked(W64, Shift::Lsl, t, t, Operand::Reg(X9))),
        ),
        (
            "i64 to u64 (and an add)",
            Box::new(|a, t| a.put(add(W64, t, t, X9))),
            Box::new(|a, t| {
                a.put(add(W64, t, t, X9));
                a.check_sign_change(W64, t);
            }),
        ),
        (
            "load from an array",
            Box::new(move |a, t| a.put_fitting(index(t))),
            Box::new(move |a, t| {
                a.check_bounds(t, Operand::Reg(X11));
                a.put_fitting(index(t));
            }),
        ),
    ];
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-codegen");
    fs::create_dir_all(&folder).expect("the folder can be made");
    let path = folder.join("program");
    let nothing = program(&|_, _| {});
    let empty = run(&path, &nothing(true));
    println!("checks, {ROUNDS} rounds of {OPERATIONS}; an empty loop takes {empty:.1?}");
    let each = |t: Duration| t.saturating_sub(empty).as_secs_f64() * 1e9 / (ROUNDS as f64 * OPERATIONS as f64);
    for (what, plain, checked) in &pairs {
        let (small, one, more) = (size(plain, 2), size(checked, 1), size(checked, 2));
        let times: Vec<f64> =
            [true, false].into_iter().flat_map(|chain| [plain, checked].map(|o| each(run(&path, &program(&**o)(chain))))).collect();
        println!(
            "  {what:<26} {small:>2} bytes, checked {more:>2} (the first in a function {one:>2}); in a chain {:.2} ns, checked {:.2}; side by side {:.2} ns, checked {:.2}",
            times[0], times[1], times[2], times[3]
        );
    }
    fs::remove_dir_all(&folder).expect("the folder can be removed");
}

fn main() {
    throughput();
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        checks();
    }
}
