//! The assembler and the runtime (docs/codegen.md) through the linker: each program here runs in the emulator on any
//! host, and on a Mac on the processor too, where the last tests compare the two.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

mod crashes;
#[expect(dead_code, reason = "the linker's tests use the rest")]
mod emulator;
#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;

use crashes::Crashes;
use emulator::{Ended, How, Writes};
use program::Rng;
use rok::artifact::{ArtifactId, ArtifactKind, Artifacts, Origin, SymbolId};
use rok::codegen::arm64::asm::{Asm, AsmError, Int, Operand, Slot, Trap};
use rok::codegen::arm64::encode::*;
use rok::codegen::arm64::reg::*;
use rok::codegen::arm64::runtime::{self, Rt, WRITE_FAILED};
use rok::link::{DEFAULT_SPARE, Image, Options};
use rok::target::Target;

type Body<'a> = &'a dyn Fn(&mut Asm, &mut Artifacts);
type OwnBody = Box<dyn Fn(&mut Asm, &mut Artifacts)>;

/// A linked program and the artifacts in it.
struct Built {
    store: Artifacts,
    image: Image,
}

/// Links the functions, by name, and what they use of the runtime. One of them is `main`.
fn build(functions: &[(&str, Body<'_>)]) -> Built {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store).unwrap();
    for (name, body) in functions {
        let symbol = rok(&mut store, name);
        a.function(&mut store, symbol, |a, store| body(a, store)).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    let main = rok(&mut store, "main");
    runtime::add_to(&mut store, main, a.used()).unwrap();
    let entry = rok(&mut store, Rt::Start.name());
    let ids: Vec<ArtifactId> = store.ids().collect();
    let options = Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 1 };
    let (image, _) = Image::link(&[&store], &ids, &options).unwrap();
    Built { store, image }
}

fn rok(store: &mut Artifacts, name: &str) -> SymbolId {
    store.intern(name, Origin::Rok).unwrap()
}

/// Makes one function alone, for its bytes or its error.
fn one(body: impl Fn(&mut Asm, &mut Artifacts)) -> Result<(Artifacts, ArtifactId), AsmError> {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store)?;
    let f = rok(&mut store, "f");
    let id = a.function(&mut store, f, body)?;
    Ok((store, id))
}

fn call(a: &mut Asm, store: &mut Artifacts, name: &str) {
    a.call(rok(store, name));
}

fn print(a: &mut Asm) {
    a.call_runtime(Rt::PrintI64);
}

/// One in a line, as the runtime prints them.
fn lines(numbers: impl Iterator<Item = i64>) -> String {
    numbers.fold(String::new(), |all, n| all + &format!("{n}\n"))
}

fn ok(output: &str) -> Ended {
    Ended { output: output.into(), errors: Vec::new(), how: How::Exit(0) }
}

/// Stopped by a check, after some output.
fn stopped(output: &str, why: &str) -> Ended {
    Ended { output: output.into(), errors: format!("panic: {why}\n").into(), how: How::Trap(1) }
}

/// Runs it, and checks at every instruction that frames are as the artifacts say they are.
fn run(built: &Built) -> Ended {
    let functions: Vec<_> = {
        let listed = emulator::symbols(built.image.bytes());
        let code = built.store.iter().filter(|a| a.kind == ArtifactKind::Code);
        let at = |name: &str| listed.iter().find(|s| s.name == name).unwrap().at.unwrap();
        code.map(|a| ((1u64 << 32) + at(built.store.name(a.symbol)) as u64, a)).collect()
    };
    let mut calls: Vec<(u64, [u64; 32])> = Vec::new();
    emulator::execute(built.image.bytes(), Writes::ALL, |pc, cpu| {
        let Some((start, a)) = functions.iter().find(|(start, a)| (*start..start + a.bytes.len() as u64).contains(&pc)) else { return };
        if pc == *start {
            calls.push((pc, cpu.x));
        }
        let (own, entered) = calls.last().unwrap();
        assert_eq!(own, start, "{}", built.store.name(a.symbol));
        let (offset, p) = (u32::try_from(pc - start).unwrap(), a.prologue.unwrap());
        let [fp, lr, sp] = [cpu.x[29], cpu.x[30], cpu.x[31]];
        let leaving = a.epilogues.iter().find(|e| (e.start..e.end).contains(&offset));
        if offset < p.frame_at || leaving.is_some() {
            assert_eq!((fp, lr), (entered[29], entered[30]));
        } else {
            assert_eq!((cpu.load(fp), cpu.load(fp + 8), fp + 16), (entered[29], entered[30], entered[31]));
            for (k, i) in (0..5).filter(|i| p.saved >> i & 1 == 1).enumerate() {
                let below = fp - 16 * k as u64;
                assert_eq!((cpu.load(below - 8), cpu.load(below - 16)), (entered[19 + 2 * i], entered[20 + 2 * i]));
            }
            if offset >= p.end && !a.epilogues.iter().any(|e| (e.start.saturating_sub(8)..e.end).contains(&offset)) {
                assert_eq!(sp, fp + 16 - u64::from(a.frame_size));
            }
        }
        if leaving.is_some_and(|e| offset + 4 == e.end) {
            assert_eq!((sp, &cpu.x[19..29]), (entered[31], &entered[19..29]), "what a call keeps");
            calls.pop();
        }
    })
}

// The programs. Each comes with how it ends.

/// `n!`, by recursion, with checks.
fn factorial(a: &mut Asm, store: &mut Artifacts) {
    let f = rok(store, "factorial");
    let more = a.label();
    a.save(X19);
    a.cmp(Int::I64, X0, Operand::Imm(2));
    a.b_if(Cond::Ge, more);
    a.constant(X0, 1);
    a.ret();
    a.bind(more);
    a.put(mov(W64, X19, X0));
    a.mark(41, f);
    a.sub_checked(Int::I64, X0, X0, Operand::Imm(1));
    a.call(f);
    a.mark(57, f);
    a.mul_checked(Int::I64, X0, X19, Operand::Reg(X0));
    a.ret();
}

fn factorials() -> (Built, Ended) {
    let main = |a: &mut Asm, store: &mut Artifacts| {
        for n in [0, 1, 5, 20, 21, 22] {
            a.constant(X0, n);
            call(a, store, "factorial");
            print(a);
        }
        a.ret();
    };
    (
        build(&[("main", &main), ("factorial", &factorial)]),
        stopped("1\n1\n120\n2432902008176640000\n", "integer overflow at node 57 of factorial"),
    )
}

/// Loops, and calls inside of them, with values kept across.
fn loops() -> (Built, Ended) {
    let sum = |a: &mut Asm, _: &mut Artifacts| {
        let (top, done) = (a.label(), a.label());
        a.constant(X9, 0);
        a.bind(top);
        a.cbz(W64, X0, done);
        a.add_checked(Int::I64, X9, X9, Operand::Reg(X0));
        a.sub_checked(Int::I64, X0, X0, Operand::Imm(1));
        a.b(top);
        a.bind(done);
        a.put(mov(W64, X0, X9));
        a.ret();
    };
    let nested = |a: &mut Asm, store: &mut Artifacts| {
        let top = a.label();
        for r in [X19, X20, X28] {
            a.save(r);
        }
        a.put(mov(W64, X19, X0));
        a.constant(X20, 0);
        a.constant(X28, 7);
        a.bind(top);
        a.put(mov(W64, X0, X19));
        call(a, store, "sum");
        a.put(madd(W64, X20, X0, X28, X20));
        a.put_fitting(subs_imm(W64, X19, X19, 1));
        a.b_if(Cond::Ne, top);
        a.put(mov(W64, X0, X20));
        a.ret();
    };
    let main = |a: &mut Asm, store: &mut Artifacts| {
        a.constant(X0, 100);
        call(a, store, "nested");
        print(a);
        a.ret();
    };
    let expected: i64 = (1..=100).map(|n| 7 * (1..=n).sum::<i64>()).sum();
    (build(&[("main", &main), ("nested", &nested), ("sum", &sum)]), ok(&format!("{expected}\n")))
}

const FRAMES: [u32; 14] = [0, 8, 0x1000, 0x3bf0, 0x3c00, 0x3c08, 0x4000, 0x4010, 0x7bf8, 0x7ff0, 0x8000, 0xc008, 0x1_0000, 0x5_0008];

/// A function for each size of frame, which writes to both ends of it and calls the next.
fn large_frames() -> (Built, Ended) {
    let bodies: Vec<(String, OwnBody)> = FRAMES
        .iter()
        .enumerate()
        .map(|(i, &size)| {
            let body = move |a: &mut Asm, store: &mut Artifacts| {
                let (low, room, high) = (a.slot(8, 8), a.slot(size, 1), a.slot(8, 8));
                [X19, X21, X23, X25, X27].iter().take(i % 6).for_each(|r| {
                    a.save(*r);
                    a.constant(*r, 9);
                });
                a.store(Store::B64, X0, SP, low.offset());
                a.store(Store::B64, X0, SP, high.offset());
                assert!(room.offset() == 8 && high.offset() >= 8 + i64::from(size));
                a.put_fitting(add_imm(W64, X0, X0, 1));
                if i + 1 < FRAMES.len() {
                    call(a, store, &format!("frame{}", i + 1));
                }
                a.load(Load::U64, X1, SP, low.offset());
                a.slot_address(X2, high);
                a.put_fitting(load(Load::U64, X2, Mem::Offset(X2.into(), 0)));
                a.put(madd(W64, X0, X1, X2, X0));
                a.ret();
            };
            (format!("frame{i}"), Box::new(body) as OwnBody)
        })
        .collect();
    let main = |a: &mut Asm, store: &mut Artifacts| {
        a.constant(X0, 3);
        call(a, store, "frame0");
        print(a);
        a.ret();
    };
    let mut functions: Vec<(&str, Body<'_>)> = vec![("main", &main)];
    functions.extend(bodies.iter().map(|(name, body)| (name.as_str(), &**body as Body<'_>)));
    let n = FRAMES.len() as u64;
    let expected = 3 + n + (3..3 + n).map(|i| i * i).sum::<u64>();
    (build(&functions), ok(&format!("{expected}\n")))
}

/// Frames of about a page that their functions never write to, one below the other. The emulator refuses a write
/// that is more than a page below the last, as the next function's first would be without the prologues' care.
fn untouched_frames() -> (Built, Ended) {
    let sizes = [0x3bf0, 0x3c00, 0x3c10, 0x3ff0, 0x4000, 0x7bf0, 0x7c10, 0x8000, 0x1_3ff0, 0x1_4000];
    let bodies: Vec<(String, OwnBody)> = (0..sizes.len())
        .map(|i| {
            let body = move |a: &mut Asm, store: &mut Artifacts| {
                a.slot(sizes[i], 16);
                [X19, X21, X23, X25, X27].into_iter().take(i % 6).for_each(|r| a.save(r));
                if i + 1 < sizes.len() {
                    call(a, store, &format!("frame{}", i + 1));
                }
                a.ret();
            };
            (format!("frame{i}"), Box::new(body) as OwnBody)
        })
        .collect();
    let main = |a: &mut Asm, store: &mut Artifacts| {
        call(a, store, "frame0");
        a.ret();
    };
    let mut functions: Vec<(&str, Body<'_>)> = vec![("main", &main)];
    functions.extend(bodies.iter().map(|(name, body)| (name.as_str(), &**body as Body<'_>)));
    (build(&functions), ok(""))
}

const TEXTS: [&str; 5] = ["Hello, world!", "", "\0", "Grüße, 世界", "a \"quote\"\n\tand more"];

fn hello() -> (Built, Ended) {
    let main = |a: &mut Asm, store: &mut Artifacts| {
        for text in TEXTS {
            let (string, _) = store.constant(text.as_bytes(), 1).unwrap();
            a.address(X0, string, 0);
            a.constant(X1, text.len() as u64);
            a.call_runtime(Rt::Print);
        }
        a.ret();
    };
    (build(&[("main", &main)]), ok(&TEXTS.map(|t| format!("{t}\n")).concat()))
}

fn numbers() -> (Built, Ended) {
    let tens = (0..19).map(|n| 10i64.pow(n));
    let all: Vec<i64> = [0, i64::MIN, i64::MIN + 1, i64::MAX].into_iter().chain(tens.flat_map(|n| [n, -n, n - 1, 1 - n])).collect();
    let main = |a: &mut Asm, _: &mut Artifacts| {
        for n in &all {
            a.constant(X0, n.cast_unsigned());
            print(a);
        }
        a.ret();
    };
    (build(&[("main", &main)]), ok(&lines(all.iter().copied())))
}

/// An operation that checks, and what it should do: the number, or why it stops.
#[derive(Clone, Copy, Debug)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
}

const OPS: [Op; 7] = [Op::Add, Op::Sub, Op::Mul, Op::Div, Op::Rem, Op::Shl, Op::Shr];

const OVERFLOW: &str = "integer overflow";
const DIVIDE_OVERFLOW: &str = "smallest number divided by -1";

impl Op {
    fn emit(self, a: &mut Asm, int: Int, d: Reg, n: Reg, m: Operand) {
        let right = if int.signed { Shift::Asr } else { Shift::Lsr };
        match (self, m) {
            (Self::Add, _) => a.add_checked(int, d, n, m),
            (Self::Sub, _) => a.sub_checked(int, d, n, m),
            (Self::Mul, _) => a.mul_checked(int, d, n, m),
            (Self::Shl, _) => a.shift_checked(int.width, Shift::Lsl, d, n, m),
            (Self::Shr, _) => a.shift_checked(int.width, right, d, n, m),
            (Self::Div, Operand::Reg(m)) => a.div_checked(int, d, n, m),
            (Self::Rem, Operand::Reg(m)) => a.rem_checked(int, d, n, m),
            (Self::Div | Self::Rem, Operand::Imm(_)) => unreachable!(),
        }
    }

    /// In numbers wide enough for all of them.
    fn expected(self, int: Int, n: i128, m: i128) -> Result<i128, &'static str> {
        let bits = int.width.bits();
        let (least, most) = if int.signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
        let value = match self {
            Self::Add => n + m,
            Self::Sub => n - m,
            Self::Mul => n.checked_mul(m).ok_or(OVERFLOW)?,
            Self::Div | Self::Rem if m == 0 => return Err("division by zero"),
            // Not an overflow: it has no answer, and stops in every build. As in Rust, `rem` stops too, though the
            // remainder itself, 0, would fit.
            Self::Div | Self::Rem if n / m > most => return Err(DIVIDE_OVERFLOW),
            Self::Div => n / m,
            Self::Rem => n % m,
            Self::Shl | Self::Shr if !(0..i128::from(bits)).contains(&m) => return Err("shift by too many bits"),
            Self::Shr => n >> m,
            // What goes out of the type at the top is lost.
            Self::Shl => {
                let kept = (n << m) & ((1 << bits) - 1);
                if kept > most { kept - (1 << bits) } else { kept }
            }
        };
        if (least..=most).contains(&value) { Ok(value) } else { Err(OVERFLOW) }
    }
}

const INTS: [Int; 4] = [Int::I32, Int::U32, Int::I64, Int::U64];

/// Numbers around the ends of the type, and what makes products that just fit.
fn edges(int: Int) -> Vec<i128> {
    let bits = int.width.bits();
    let half = 1i128 << (bits - 1);
    let root = 1i128 << (bits / 2);
    if int.signed {
        vec![0, 1, -1, 2, -2, 7, -10, 31, 63, 64, 4096, -4096, root, 1 - root, half - 1, -half, 1 - half, half / 2, -half / 2]
    } else {
        vec![0, 1, 2, 7, 31, 32, 63, 64, 4095, 0x12_3456, root, root - 1, half, half - 1, 2 * half - 1, 2 * half - 2]
    }
}

/// The register's 64 bits for a number, with nonsense above a narrow one: no operation may use that.
fn dirty(int: Int, n: i128) -> u64 {
    let bits = u64::try_from(n & i128::from(u64::MAX)).unwrap();
    if int.width == W32 { bits & 0xffff_ffff | 0x5a5a_5a5a << 32 } else { bits }
}

/// One operation on two numbers, that leaves the result in x0 as an i64.
fn operation(a: &mut Asm, op: Op, int: Int, n: i128, m: i128, form: usize) {
    // The result may go where an operand was, and one operand may be a number in the instruction.
    let (d, rn, rm) = [(X9, X10, X11), (X10, X10, X11), (X11, X10, X11), (X9, X10, X11)][form];
    a.constant(rn, dirty(int, n));
    let m = if form == 3 && !matches!(op, Op::Div | Op::Rem) {
        Operand::Imm(u64::try_from(m & i128::from(u64::MAX)).unwrap())
    } else {
        a.constant(rm, dirty(int, m));
        Operand::Reg(rm)
    };
    op.emit(a, int, d, rn, m);
    match (int.width, int.signed) {
        (W64, _) => a.put(mov(W64, X0, d)),
        (W32, true) => a.put(sxtw(X0, d)),
        (W32, false) => a.put(mov(W32, X0, d)),
    }
}

/// Every operation on every pair of edges that is a number, printed in one program, and those that stop.
fn arithmetic() -> ((Built, Ended), Vec<(Built, Ended)>) {
    let (mut fine, mut stops) = (Vec::new(), Vec::new());
    for (int, op) in INTS.into_iter().flat_map(|int| OPS.map(|op| (int, op))) {
        for (i, n) in edges(int).into_iter().enumerate() {
            for (k, m) in edges(int).into_iter().enumerate() {
                let case = (op, int, n, m, (i + k) % 4);
                match op.expected(int, n, m) {
                    Ok(value) => fine.push((case, value)),
                    Err(why) => stops.push((case, why)),
                }
            }
        }
    }
    let emit = |a: &mut Asm, (op, int, n, m, form)| operation(a, op, int, n, m, form);
    let main = |a: &mut Asm, _: &mut Artifacts| {
        for (case, _) in &fine {
            emit(a, *case);
            print(a);
        }
        a.ret();
    };
    let shown = |value: i128| u64::try_from(value & i128::from(u64::MAX)).unwrap().cast_signed();
    let all = (build(&[("main", &main)]), ok(&lines(fine.iter().map(|(_, value)| shown(*value)))));
    let stops = stops.into_iter().map(|(case, why)| {
        let main = |a: &mut Asm, store: &mut Artifacts| {
            a.mark(1234, rok(store, "main"));
            emit(a, case);
            print(a);
            a.ret();
        };
        (build(&[("main", &main)]), stopped("", &format!("{why} at node 1234 of main")))
    });
    (all, stops.collect())
}

const OFFSETS: [i64; 20] =
    [0, 1, -1, 7, 8, 255, 256, -256, -257, 4095, 4096, -4096, 32760, 32761, 32768, 65535, 0xff_ffff, 0x100_0000, -0x100_0001, 0x1234_5678];

/// Operands that take more than one instruction, and those that just don't.
fn wide_operands() -> (Built, Ended) {
    let mut out = String::new();
    let body = |a: &mut Asm, out: &mut String| {
        let base = 0x1111_2222_3333_4444_i64;
        for by in OFFSETS.into_iter().chain([i64::MAX, i64::MIN, i64::from(i32::MIN), i64::from(u32::MAX)]) {
            a.constant(X1, base.cast_unsigned());
            a.add_imm(W64, X0, X1, by);
            print(a);
            *out += &format!("{}\n", base.wrapping_add(by));
            if let Ok(narrow) = i32::try_from(by).or_else(|_| u32::try_from(by).map(u32::cast_signed)) {
                a.constant(X1, base.cast_unsigned());
                a.add_imm(W32, X0, X1, by);
                print(a);
                *out += &format!("{}\n", 0x3333_4444i32.wrapping_add(narrow).cast_unsigned());
            }
        }
        // The stack pointer as an operand, for the distance alone.
        for by in [16, 4096, 0x1_2340, 0x1234_5670] {
            a.add_imm(W64, X1, SP, by);
            a.add_imm(W64, X2, SP, -by);
            a.put(sub(W64, X0, X1, X2));
            print(a);
            *out += &format!("{}\n", 2 * by);
        }
        for value in [0, 1, 0xff, 5, 0x1234_5678, u64::MAX, 0xffff_ffff_0000_1234] {
            for (op, expected) in [
                (Asm::and_imm as fn(&mut Asm, Width, Reg, Reg, u64), base.cast_unsigned() & value),
                (Asm::orr_imm, base.cast_unsigned() | value),
                (Asm::eor_imm, base.cast_unsigned() ^ value),
            ] {
                a.constant(X1, base.cast_unsigned());
                op(a, W64, X0, X1, value);
                print(a);
                *out += &format!("{}\n", expected.cast_signed());
            }
        }
        for int in INTS {
            for (n, m) in edges(int).into_iter().flat_map(|n| edges(int).into_iter().map(move |m| (n, m))) {
                a.constant(X1, dirty(int, n));
                a.cmp(int, X1, Operand::Imm(u64::try_from(m & i128::from(u64::MAX)).unwrap()));
                let (less, most) = if int.signed { (Cond::Lt, Cond::Le) } else { (Cond::Lo, Cond::Ls) };
                a.put(cset(W64, X2, less));
                a.put(cset(W64, X3, most));
                a.put(cset(W64, X4, Cond::Eq));
                a.put_fitting(add(W64, X0, X4, X3).shifted(Shift::Lsl, 1));
                a.put_fitting(add(W64, X0, X0, X2).shifted(Shift::Lsl, 2));
                print(a);
                *out += &format!("{}\n", u8::from(n == m) + 2 * u8::from(n <= m) + 4 * u8::from(n < m));
            }
        }
    };
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store).unwrap();
    let f = rok(&mut store, "main");
    // Once for the text, and once more for the program.
    a.function(&mut store, f, |a, _| {
        out.clear();
        body(a, &mut out);
        a.ret();
    })
    .unwrap();
    let main = |a: &mut Asm, _: &mut Artifacts| {
        body(a, &mut String::new());
        a.ret();
    };
    (build(&[("main", &main)]), ok(&out))
}

/// A load, the bytes it reads, and what of a number there it gives.
type Read = (Load, u32, fn(u64) -> u64);

/// Loads and stores of every size at every distance, into an array of its own.
fn memory() -> (Built, Ended) {
    let mut expected = String::new();
    let offsets: Vec<i64> = OFFSETS.into_iter().chain([0xff_0001]).filter(|by| (0..0xff_ffff).contains(by)).collect();
    let value = 0x8182_8384_8586_8788_u64;
    let stores = [(Store::B8, 1u32), (Store::B16, 2), (Store::B32, 4), (Store::B64, 8)];
    let loads: [Read; 9] = [
        (Load::U8, 1, |x| x & 0xff),
        (Load::U16, 2, |x| x & 0xffff),
        (Load::U32, 4, |x| x & 0xffff_ffff),
        (Load::U64, 8, |x| x),
        (Load::I8To32, 1, |x| (x << 56).cast_signed().wrapping_shr(56).cast_unsigned() & 0xffff_ffff),
        (Load::I16To32, 2, |x| (x << 48).cast_signed().wrapping_shr(48).cast_unsigned() & 0xffff_ffff),
        (Load::I8To64, 1, |x| (x << 56).cast_signed().wrapping_shr(56).cast_unsigned()),
        (Load::I16To64, 2, |x| (x << 48).cast_signed().wrapping_shr(48).cast_unsigned()),
        (Load::I32To64, 4, |x| (x << 32).cast_signed().wrapping_shr(32).cast_unsigned()),
    ];
    let main = |a: &mut Asm, _: &mut Artifacts| {
        a.save(X19);
        a.constant(X0, 0x20_0000);
        a.constant(X1, 8);
        a.alloc_array();
        a.put(mov(W64, X19, X0));
        // Fresh memory is zeros.
        a.load(Load::U64, X0, X19, 0xff_fff8);
        print(a);
        for &by in &offsets {
            for (what, size) in stores {
                a.store(Store::B64, ZR, X19, by);
                a.constant(X1, value);
                a.store(what, X1, X19, by);
                for (what, _, _) in loads.iter().filter(|(_, wide, _)| *wide == size) {
                    a.load(*what, X0, X19, by);
                    print(a);
                }
                a.load(Load::U64, X0, X19, by);
                print(a);
            }
        }
        a.ret();
    };
    expected += "0\n";
    for _ in &offsets {
        for (_, size) in stores {
            for (_, _, read) in loads.iter().filter(|(_, wide, _)| *wide == size) {
                expected += &format!("{}\n", read(value).cast_signed());
            }
            expected += &format!("{}\n", (value & u64::MAX >> (64 - 8 * size)).cast_signed());
        }
    }
    (build(&[("main", &main)]), ok(&expected))
}

/// Ten arguments, of which two go on the stack, and a call through a register.
fn stack_arguments() -> (Built, Ended) {
    let ten = |a: &mut Asm, _: &mut Artifacts| {
        a.load(Load::U64, X9, FP, 16);
        a.load(Load::U64, X10, FP, 24);
        a.put(sub(W64, X0, X10, X9));
        a.put_fitting(add(W64, X0, X7, X0).shifted(Shift::Lsl, 4));
        a.ret();
    };
    let main = |a: &mut Asm, store: &mut Artifacts| {
        a.outgoing(16);
        let kept = a.slot(8, 8);
        a.constant(X9, 5);
        a.store(Store::B64, X9, SP, kept.offset());
        a.constant(X9, 100);
        a.constant(X10, 103);
        a.put_fitting(stp(W64, X9, X10, Mem::Offset(SP, 0)));
        a.constant(X7, 7);
        a.address(X8, rok(store, "ten"), 0);
        a.call_register(X8);
        print(a);
        a.load(Load::U64, X0, SP, kept.offset());
        print(a);
        a.ret();
    };
    (build(&[("main", &main), ("ten", &ten)]), ok("55\n5\n"))
}

/// Two hundred blocks in random order, that jump to each other in another by every kind of branch, over distances
/// on both sides of what each reaches.
fn jumps(rng: &mut Rng, filler: usize) -> (Built, Ended) {
    const BLOCKS: usize = 200;
    let mut shuffle = || {
        let mut order: Vec<usize> = (0..BLOCKS).collect();
        (1..BLOCKS).rev().for_each(|i| order.swap(i, rng.below(i + 1)));
        order
    };
    let (layout, visits) = (shuffle(), shuffle());
    let kinds: Vec<(usize, usize)> = (0..BLOCKS).map(|_| (rng.below(7), rng.below(filler + 1))).collect();
    let main = |a: &mut Asm, _: &mut Artifacts| {
        let labels: Vec<_> = (0..BLOCKS).map(|_| a.label()).collect();
        let bad = a.label();
        a.constant(X9, 0);
        a.constant(X10, 1);
        a.b(labels[visits[0]]);
        for &block in &layout {
            a.bind(labels[block]);
            a.add_imm(W64, X9, X9, i64::try_from(block).unwrap());
            a.put(eor(W64, X9, X9, X10).shifted(Shift::Lsl, 7).unwrap());
            a.put(eor(W64, X9, X9, X9).shifted(Shift::Ror, 9).unwrap());
            let at = visits.iter().position(|b| *b == block).unwrap();
            if at + 1 == BLOCKS {
                a.put(mov(W64, X0, X9));
                print(a);
                a.ret();
                continue;
            }
            let next = labels[visits[at + 1]];
            // x10 is 1, always.
            a.cmp(Int::I64, X10, Operand::Imm(0));
            match kinds[block].0 {
                0 => a.b(next),
                1 => a.b_if(Cond::Gt, next),
                2 => a.cbnz(W32, X10, next),
                3 => a.tbz(X10, 40, next),
                4 => a.tbnz(X10, 0, next),
                // The branch that isn't taken is over one that is.
                5 => {
                    a.b_if(Cond::Le, bad);
                    a.b(next);
                }
                _ => {
                    a.cbz(W64, X10, bad);
                    a.tbz(X10, 1, next);
                }
            }
            a.put(brk(7));
            (0..kinds[block].1).for_each(|_| a.put(nop()));
        }
        a.bind(bad);
        a.put(brk(8));
    };
    let expected = visits.iter().fold(0u64, |x, block| {
        let x = x.wrapping_add(*block as u64) ^ 1 << 7;
        x ^ x.rotate_right(9)
    });
    (build(&[("main", &main)]), ok(&format!("{}\n", expected.cast_signed())))
}

/// Each failure that isn't arithmetic, and one in a body that was inlined.
fn failures() -> Vec<(Built, Ended)> {
    let case = |main: Body<'_>, output: &str, why: &str| (build(&[("main", main)]), stopped(output, why));
    let index = |index: u64| {
        move |a: &mut Asm, store: &mut Artifacts| {
            let main = rok(store, "main");
            for (i, source) in [(0, 10), (4, 70_000), (index, 90_000)] {
                a.mark(source, main);
                a.constant(X9, i);
                a.check_bounds(X9, Operand::Imm(5));
                a.put(mov(W64, X0, X9));
                print(a);
            }
            a.ret();
        }
    };
    let array = |count: u64, size: u64| {
        move |a: &mut Asm, store: &mut Artifacts| {
            a.mark(8, rok(store, "main"));
            a.constant(X0, count);
            a.constant(X1, size);
            a.alloc_array();
            a.ret();
        }
    };
    let convert = |a: &mut Asm, store: &mut Artifacts| {
        a.mark(3, rok(store, "main"));
        for n in [0, i64::MAX.cast_unsigned(), 1 << 63] {
            a.constant(X0, n);
            a.check_sign_change(W64, X0);
            print(a);
        }
        a.ret();
    };
    let negate = |a: &mut Asm, store: &mut Artifacts| {
        a.mark(4, rok(store, "main"));
        for n in [5, i64::MIN + 1, i64::MIN] {
            a.constant(X9, n.cast_unsigned());
            a.neg_checked(W64, X0, X9);
            print(a);
        }
        a.ret();
    };
    let message = |a: &mut Asm, store: &mut Artifacts| {
        a.mark(9, rok(store, "main"));
        let (text, _) = store.constant("Grüße".as_bytes(), 1).unwrap();
        a.address(X0, text, 0);
        a.constant(X1, 7);
        a.trap(Trap::Message);
    };
    let inlined = |a: &mut Asm, store: &mut Artifacts| {
        let (main, callee) = (rok(store, "main"), rok(store, "geometry.area"));
        a.constant(X9, 1);
        a.constant(X10, 0);
        a.mark(5, main);
        a.div_checked(Int::U64, X0, X9, X9);
        a.mark(6, callee);
        a.div_checked(Int::U64, X0, X9, X10);
        a.ret();
    };
    vec![
        case(&index(5), "0\n4\n", "index out of bounds at node 90000 of main"),
        case(&index(u64::MAX), "0\n4\n", "index out of bounds at node 90000 of main"),
        case(&array(1 << 61, 8), "", "no memory for an array this large at node 8 of main"),
        case(&array(u64::MAX, u64::MAX), "", "no memory for an array this large at node 8 of main"),
        case(&array(1 << 59, 8), "", "no memory for an array this large at node 8 of main"),
        case(&convert, "0\n9223372036854775807\n", "number doesn't fit the type it is converted to at node 3 of main"),
        case(&negate, "-5\n9223372036854775807\n", "integer overflow at node 4 of main"),
        case(&message, "", "Grüße at node 9 of main"),
        case(&inlined, "", "division by zero at node 6 of geometry.area"),
    ]
}

/// Every program but the many small ones that stop at an operation.
fn programs() -> Vec<(Built, Ended)> {
    let mut rng = Rng(6);
    let mut all = vec![
        factorials(),
        loops(),
        large_frames(),
        untouched_frames(),
        hello(),
        numbers(),
        arithmetic().0,
        wide_operands(),
        memory(),
        stack_arguments(),
    ];
    all.extend([0, 20, 200, 3000].map(|filler| jumps(&mut rng, filler)));
    all.extend(failures());
    all
}

#[test]
fn programs_end_as_they_should_with_the_frames_they_say() {
    for (i, (built, expected)) in programs().iter().enumerate() {
        built.image.verify().unwrap();
        assert_eq!(run(built), *expected, "program {i}");
    }
}

#[test]
fn an_operation_whose_result_does_not_fit_stops_the_program_at_its_place() {
    let (_, stops) = arithmetic();
    assert!(stops.len() > 500, "{}", stops.len());
    for (built, expected) in &stops {
        assert_eq!(emulator::execute(built.image.bytes(), Writes::ALL, |_, _| {}), *expected);
    }
}

#[test]
fn printing_goes_on_after_a_part_and_stops_the_program_when_it_fails() {
    for (built, expected) in [hello(), numbers()] {
        let run = |writes| emulator::execute(built.image.bytes(), writes, |_, _| {});
        for most in [1, 2, 7] {
            assert_eq!(run(Writes { most, ..Writes::ALL }), expected);
        }
        // An error, and a write of nothing, which would go on for ever.
        for then in [-1, 0] {
            for works in [0, 1, 2, 5] {
                let ended = run(Writes { most: 3, works, then, errors: None });
                assert_eq!(ended.how, How::Exit(WRITE_FAILED.into()));
                assert_eq!(ended.errors, b"error: the program's output can't be written\n");
                assert_eq!(ended.output, expected.output[..ended.output.len()]);
            }
        }
    }
}

#[test]
fn a_program_holds_the_functions_of_the_runtime_it_uses_and_no_others() {
    let names = |built: &Built| -> Vec<String> {
        built.store.iter().map(|a| built.store.name(a.symbol).to_string()).filter(|n| n.starts_with("rok.rt.")).collect()
    };
    let nothing = build(&[("main", &|a: &mut Asm, _: &mut Artifacts| a.ret())]);
    assert_eq!((names(&nothing), run(&nothing)), (vec!["rok.rt.start".to_string()], ok("")));
    assert_eq!(names(&hello().0), ["rok.rt.start", "rok.rt.print", "rok.rt.write_failed", "rok.rt.write"]);
    let all = ["rok.rt.start", "rok.rt.print_i64", "rok.rt.panic.overflow", "rok.rt.panic", "rok.rt.write_failed"];
    assert_eq!(names(&factorials().0), [&all[..], &["rok.rt.write_i64", "rok.rt.write"]].concat());
}

#[test]
fn failed_checks_of_a_kind_share_one_call_and_the_source_map_says_where_each_is() {
    let (store, id) = one(|a, store| {
        let f = rok(store, "f");
        for source in [10, 20, 20, 30] {
            a.mark(source, f);
            a.add_checked(Int::I64, X0, X0, Operand::Reg(X1));
        }
        a.mark(40, f);
        a.check_bounds(X0, Operand::Reg(X1));
        a.mark(50, f);
        a.ret();
    })
    .unwrap();
    let f = store.get(id).unwrap();
    assert_eq!(f.calls().map(|s| store.name(s)).collect::<Vec<_>>(), [Rt::PanicOverflow.name(), Rt::PanicBounds.name()]);
    let sources: Vec<(u32, u32)> = f.source_map.iter().map(|m| (m.code, m.source)).collect();
    // The prologue is 8 bytes, a check of an addition 8 too, and the epilogue 8. The name is 4 bytes and "f".
    let body = [(0, 0), (8, 10), (16, 20), (32, 30), (40, 40), (48, 50)];
    // The first place, the call that all share, the two other places, and the bounds check's own.
    let sites = [(64, 10), (68, 0), (76, 20), (84, 30), (92, 40)];
    assert_eq!(sources, [&body[..], &sites].concat());
    assert_eq!((f.bytes.len(), f.frame_size, f.epilogues.len()), (104, 16, 1));
    assert_eq!((f.epilogues[0].start, f.epilogues[0].end), (52, 56));
}

/// The emulator's calls keep what the convention says they keep, and no more: arguments in x0 to x8, results in x0,
/// x1 and x8, and x19 to x28, which a callee has to save to change.
#[test]
fn a_call_in_the_emulator_loses_what_the_convention_lets_it_and_must_keep_the_rest() {
    let nothing = |a: &mut Asm, _: &mut Artifacts| a.ret();
    let keeps = |r: Reg| {
        move |a: &mut Asm, store: &mut Artifacts| {
            if r == X19 {
                a.save(r);
            }
            a.constant(r, 5);
            call(a, store, "nothing");
            a.put(mov(W64, X0, r));
            print(a);
            a.ret();
        }
    };
    for r in [X2, X3, X7, X9, X15, X16, X17, X19] {
        let main = keeps(r);
        let ended = emulator::execute(build(&[("main", &main), ("nothing", &nothing)]).image.bytes(), Writes::ALL, |_, _| {});
        assert_eq!(ended.output == b"5\n", r == X19, "x{}: {ended:?}", r.number());
    }
    // Nine arguments in, three results out.
    let sum = |a: &mut Asm, _: &mut Artifacts| {
        for r in [X1, X2, X3, X4, X5, X6, X7, X8] {
            a.put(add(W64, X0, X0, r));
        }
        a.constant(X1, 7);
        a.constant(X8, 3);
        a.ret();
    };
    let main = |a: &mut Asm, store: &mut Artifacts| {
        for (i, r) in [X0, X1, X2, X3, X4, X5, X6, X7, X8].into_iter().enumerate() {
            a.constant(r, 1 << i);
        }
        call(a, store, "sum");
        for r in [X1, X8] {
            a.put(add(W64, X0, X0, r));
        }
        print(a);
        a.ret();
    };
    assert_eq!(run(&build(&[("main", &main), ("sum", &sum)])), ok("521\n"));
    // A callee that changes x19 without saving it.
    let spoils = |a: &mut Asm, _: &mut Artifacts| {
        a.constant(X19, 5);
        a.ret();
    };
    let main = |a: &mut Asm, store: &mut Artifacts| {
        call(a, store, "spoils");
        a.ret();
    };
    let built = build(&[("main", &main), ("spoils", &spoils)]);
    let stopped = std::panic::catch_unwind(|| emulator::execute(built.image.bytes(), Writes::ALL, |_, _| {}));
    let message = *stopped.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("x19 changed in the call of "), "{message}");
    // A callee that returns where it should, with another stack pointer.
    let moves = |a: &mut Asm, _: &mut Artifacts| {
        a.add_imm(W64, SP, SP, -16);
        a.put(ret());
    };
    let main = |a: &mut Asm, store: &mut Artifacts| {
        call(a, store, "moves");
        a.ret();
    };
    let built = build(&[("main", &main), ("moves", &moves)]);
    let stopped = std::panic::catch_unwind(|| emulator::execute(built.image.bytes(), Writes::ALL, |_, _| {}));
    let message = *stopped.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("returns with another stack pointer"), "{message}");
}

/// Flags kept across a call of the system, of a function that only returns, and of one that calls such a one: each
/// condition that reads Z, C or V then reads otherwise for one of the comparisons. Mi and Pl read N alone.
#[test]
fn a_call_in_the_emulator_loses_the_flags() {
    let nothing = |a: &mut Asm, _: &mut Artifacts| a.ret();
    let write = |a: &mut Asm, store: &mut Artifacts| {
        a.constant(X0, 1);
        a.add_imm(W64, X1, SP, 0);
        a.constant(X2, 0);
        a.call(store.intern("_write", Origin::System).unwrap());
    };
    let nested = |a: &mut Asm, store: &mut Artifacts| {
        call(a, store, "nothing");
        a.ret();
    };
    let across: [(&str, Body<'_>); 4] = [
        ("no call", &|_, _| {}),
        ("_write", &write),
        ("nothing", &|a, store| call(a, store, "nothing")),
        ("nested", &|a, store| call(a, store, "nested")),
    ];
    let conds = {
        use Cond::*;
        [Eq, Ne, Hs, Lo, Mi, Pl, Vs, Vc, Hi, Ls, Ge, Lt, Gt, Le]
    };
    let read = |cond: Cond, (n, m): (u64, u64), between: Body<'_>| {
        let main = |a: &mut Asm, store: &mut Artifacts| {
            let (taken, done) = (a.label(), a.label());
            a.constant(X9, n);
            a.cmp(Int::I64, X9, Operand::Imm(m));
            between(a, store);
            a.b_if(cond, taken);
            a.constant(X0, 0);
            a.b(done);
            a.bind(taken);
            a.constant(X0, 1);
            a.bind(done);
            print(a);
            a.ret();
        };
        run(&build(&[("main", &main), ("nothing", &nothing), ("nested", &nested)])).output
    };
    for (name, between) in &across[1..] {
        for cond in conds {
            let noticed = [(1, 2), (2, 1), (2, 2)].into_iter().any(|pair| read(cond, pair, *between) != read(cond, pair, across[0].1));
            assert_eq!(noticed, !matches!(cond, Cond::Mi | Cond::Pl), "{cond:?} across {name}");
        }
    }
}

/// Places of two definitions inlined into one function, of two kinds, mixed: each kind of each definition has its call,
/// in the order of its first place, and the others go back to it.
#[test]
fn failed_checks_of_inlined_definitions_have_a_call_for_each_kind_and_definition_in_the_order_they_came() {
    let (store, id) = one(|a, store| {
        let (f, g) = (rok(store, "f"), rok(store, "g"));
        for (source, of, bounds) in [(1, f, false), (2, g, true), (3, f, true), (4, g, false), (5, f, false), (6, g, true)] {
            a.mark(source, of);
            if bounds {
                a.check_bounds(X0, Operand::Reg(X1));
            } else {
                a.add_checked(Int::I64, X0, X0, Operand::Reg(X1));
            }
        }
        a.ret();
    })
    .unwrap();
    let f = store.get(id).unwrap();
    let (overflow, bounds) = (Rt::PanicOverflow.name(), Rt::PanicBounds.name());
    assert_eq!(f.calls().map(|s| store.name(s)).collect::<Vec<_>>(), [overflow, bounds, bounds, overflow]);
    let end = f.epilogues[0].end;
    let sites: Vec<(u32, &str)> = f.source_map.iter().filter(|m| m.code >= end).map(|m| (m.source, store.name(m.of))).collect();
    // A call that two places share is no place's.
    let expected = [(1, "f"), (0, "f"), (5, "f"), (2, "g"), (0, "g"), (6, "g"), (3, "f"), (4, "g")];
    assert_eq!(sites, expected);
}

/// The same order, below and from the number of places where `Asm` sorts them rather than search.
#[test]
fn failed_checks_come_in_the_order_of_their_first_place_however_many_there_are() {
    for n in [6, 31, 32, 33, 100] {
        let mut rng = Rng(u64::from(n));
        let places: Vec<(u32, &str, bool)> = (1..=n).map(|source| (source, ["f", "g", "h"][rng.below(3)], rng.below(2) == 0)).collect();
        let (store, id) = one(|a, store| {
            for &(source, of, bounds) in &places {
                a.mark(source, rok(store, of));
                if bounds {
                    a.check_bounds(X0, Operand::Reg(X1));
                } else {
                    a.add_checked(Int::I64, X0, X0, Operand::Reg(X1));
                }
            }
            a.ret();
        })
        .unwrap();
        // The model: a group for each kind and definition, in the order of its first place.
        let mut groups: Vec<(&str, bool, Vec<u32>)> = Vec::new();
        for &(source, of, bounds) in &places {
            match groups.iter_mut().find(|(o, b, _)| (*o, *b) == (of, bounds)) {
                Some(group) => group.2.push(source),
                None => groups.push((of, bounds, vec![source])),
            }
        }
        let mut expected = Vec::new();
        for (of, _, sources) in &groups {
            expected.push((sources[0], *of));
            if sources.len() > 1 {
                expected.push((0, *of));
            }
            expected.extend(sources[1..].iter().map(|&s| (s, *of)));
        }
        let kind = |bounds: bool| if bounds { Rt::PanicBounds.name() } else { Rt::PanicOverflow.name() };
        let f = store.get(id).unwrap();
        let calls: Vec<&str> = groups.iter().map(|g| kind(g.1)).collect();
        assert_eq!(f.calls().map(|s| store.name(s)).collect::<Vec<_>>(), calls, "{n} places");
        let end = f.epilogues[0].end;
        let sites: Vec<(u32, &str)> = f.source_map.iter().filter(|m| m.code >= end).map(|m| (m.source, store.name(m.of))).collect();
        assert_eq!(sites, expected, "{n} places");
    }
}

/// The bytes of a function with a failed check in each of `defs` definitions inlined into it, and the least time of
/// three to make them.
fn inlined(defs: u32) -> (usize, std::time::Duration) {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store).unwrap();
    let symbols: Vec<SymbolId> = (0..defs).map(|d| rok(&mut store, &format!("d{d:05}"))).collect();
    let f = rok(&mut store, "f");
    let mut made = (0, std::time::Duration::MAX);
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let id = a
            .function(&mut store, f, |a, _| {
                for &of in &symbols {
                    a.mark(1, of);
                    a.add_checked(Int::I64, X0, X0, Operand::Reg(X1));
                }
                a.ret();
            })
            .unwrap();
        made = (store.get(id).unwrap().bytes.len(), made.1.min(start.elapsed()));
    }
    made
}

/// Sixteen times the definitions take sixteen times the bytes. The times are printed, not compared, as a busy machine
/// would fail a bound: searching for each kind and definition's places among all took 77 times as long for 16,000 as
/// for 1,000, and sorting them 9 to 15 times (docs/codegen.md).
#[test]
fn failed_checks_of_many_inlined_definitions_take_bytes_in_proportion() {
    let ((small, fast), (large, slow)) = (inlined(1000), inlined(16_000));
    println!("1,000 definitions: {small} bytes, {fast:?}; 16,000: {large} bytes, {slow:?}");
    assert_eq!((small / 1000, large / 16_000), (small / 1000, small / 1000), "{small} and {large} bytes");
}

/// The code of a function's body and what follows, without the prologue, in instructions.
fn code(body: impl Fn(&mut Asm, &mut Artifacts)) -> Vec<u32> {
    let (store, id) = one(body).unwrap();
    let f = store.get(id).unwrap();
    f.bytes[f.prologue.unwrap().end as usize..].chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}

#[test]
fn a_branch_is_one_instruction_as_far_as_it_reaches_and_two_past_that() {
    type Branch = fn(&mut Asm, rok::codegen::arm64::asm::Label);
    let kinds: [(Branch, usize); 3] =
        [(|a, to| a.tbnz(X0, 5, to), 1 << 13), (|a, to| a.b_if(Cond::Eq, to), 1 << 18), (|a, to| a.cbz(W64, X0, to), 1 << 18)];
    for (branch, reach) in kinds {
        let forward = |filler: usize| {
            code(|a, _| {
                let end = a.label();
                branch(a, end);
                (0..filler).for_each(|_| a.put(nop()));
                a.bind(end);
                a.put(brk(0));
            })
            .len()
        };
        // The furthest is `reach - 1` instructions on, itself and the filler.
        assert_eq!((forward(reach - 2), forward(reach - 1)), (reach, reach + 2));
        let back = |filler: usize| {
            code(|a, _| {
                let top = a.label();
                a.bind(top);
                (0..filler).for_each(|_| a.put(nop()));
                branch(a, top);
                a.put(brk(0));
            })
            .len()
        };
        assert_eq!((back(reach), back(reach + 1)), (reach + 2, reach + 4));
    }
    // A test of a bit that doesn't reach leaves the other branches short.
    let mixed = code(|a, _| {
        let end = a.label();
        a.tbz(X0, 1, end);
        a.cbz(W64, X0, end);
        (0..1 << 14).for_each(|_| a.put(nop()));
        a.bind(end);
        a.put(brk(0));
    });
    assert_eq!(mixed.len(), 2 + 1 + (1 << 14) + 1);
    // `b` reaches 128 MiB, and past that there is nothing.
    let far = one(|a, _| {
        let end = a.label();
        a.b(end);
        (0..1 << 25).for_each(|_| a.put(nop()));
        a.bind(end);
        a.put(brk(0));
    });
    assert_eq!(far.map(|_| ()).unwrap_err(), AsmError::TooLarge);
}

#[test]
fn a_function_never_runs_on_into_what_follows_it() {
    let last = |body: fn(&mut Asm)| *code(|a, _| body(a)).last().unwrap();
    let stop = brk(0).word();
    assert_eq!(last(|_| {}), stop);
    assert_eq!(last(|a| a.put(nop())), stop);
    assert_eq!(last(|a| a.call_register(X8)), stop);
    // A label after the end can be jumped to.
    let after = |a: &mut Asm| {
        let end = a.label();
        a.b(end);
        a.put(brk(9));
        a.bind(end);
    };
    assert_eq!(last(after), stop);
    assert_eq!(last(|a| a.put(brk(9))), brk(9).word());
    // A conditional branch too far away for one instruction ends with a `b`, which the inverted one jumps over.
    let far = |a: &mut Asm| {
        let top = a.label();
        a.bind(top);
        (0..1 << 14).for_each(|_| a.put(nop()));
        a.tbnz(X0, 5, top);
    };
    assert_eq!(last(far), stop);
    // One return at the end is the epilogue alone; an earlier one is a branch to it.
    let returns = |n: usize| code(|a, _| (0..n).for_each(|_| a.ret())).len();
    assert_eq!((returns(1), returns(3)), (2, 4));
}

#[test]
fn slots_are_apart_while_they_are_in_use_and_used_again_after() {
    let mut rng = Rng(7);
    let (mut live, mut most): (Vec<Slot>, u32) = (Vec::new(), 0);
    // `one` takes a `Fn`: the choices are made before.
    let choices: Vec<(usize, usize, usize)> =
        (0..3000).map(|_| (rng.below(5), rng.below(5), rng.next().trailing_zeros() as usize)).collect();
    let slots = std::cell::RefCell::new((&mut live, &mut most));
    let (store, id) = one(|a, _| {
        let (live, most) = &mut *slots.borrow_mut();
        a.outgoing(24);
        for &(kind, size, pick) in &choices {
            if kind < 2 && !live.is_empty() {
                let slot = live.swap_remove(pick % live.len());
                a.release(slot);
                continue;
            }
            if live.len() > 40 {
                continue;
            }
            let (size, align) = [(1, 1), (8, 8), (16, 16), (24, 8), (3, 2)][size];
            let slot = a.slot(size, align);
            let (start, end) = (slot.offset(), slot.offset() + i64::from(size));
            assert!(start >= 32 && start % i64::from(align) == 0 && slot.size() == size);
            assert!(live.iter().all(|s| end <= s.offset() || start >= s.offset() + i64::from(s.size())));
            live.push(slot);
            **most = (**most).max(u32::try_from(end).unwrap());
        }
        a.ret();
    })
    .unwrap();
    let frame = store.get(id).unwrap().frame_size;
    assert_eq!(frame, most.next_multiple_of(16) + 16);
    assert!(frame < 2000, "{frame} bytes for at most 41 slots at once");
}

#[test]
fn what_an_emitter_gets_wrong_is_an_error_and_no_function() {
    type Bad = fn(&mut Asm, &mut Artifacts);
    let cases: [(Bad, AsmError); 22] = [
        (|a, _| a.put_fitting(add_imm(W64, X0, X1, 4097)), AsmError::Operand),
        (|a, _| a.add_imm(W32, X0, X1, 1 << 32), AsmError::Operand),
        (|a, _| a.add_imm(W32, X0, X1, i64::from(i32::MIN) - 1), AsmError::Operand),
        (|a, _| a.and_imm(W32, X0, X1, 1 << 32), AsmError::Operand),
        (|a, _| a.cmp(Int::U32, X0, Operand::Imm(u64::MAX)), AsmError::Operand),
        (|a, _| a.cmp(Int::I32, X0, Operand::Imm(0x8000_0000)), AsmError::Operand),
        (|a, _| a.mul_checked(Int::U32, X0, X1, Operand::Imm(1 << 32)), AsmError::Operand),
        (|a, _| a.shift_checked(W64, Shift::Ror, X0, X1, Operand::Imm(1)), AsmError::Operand),
        (|a, _| a.shift_checked(W64, Shift::Ror, X0, X1, Operand::Reg(X2)), AsmError::Operand),
        (
            |a, _| {
                let never = a.label();
                a.b(never);
            },
            AsmError::Label,
        ),
        (
            |a, _| {
                let twice = a.label();
                a.bind(twice);
                a.bind(twice);
            },
            AsmError::Label,
        ),
        (|a, _| a.save(X9), AsmError::Frame),
        (|a, _| a.save(FP), AsmError::Frame),
        (|a, _| _ = a.slot(8, 32), AsmError::Frame),
        (|a, _| _ = a.slot(8, 3), AsmError::Frame),
        (|a, _| _ = (a.slot(1 << 30, 1), a.slot(1, 1)), AsmError::Frame),
        (|a, _| _ = a.slot(u32::MAX, 1), AsmError::Frame),
        (
            |a, _| {
                let slot = a.slot(8, 8);
                a.release(slot);
                a.release(slot);
            },
            AsmError::Frame,
        ),
        (
            |a, _| {
                a.slot(8, 8);
                a.outgoing(16);
            },
            AsmError::Frame,
        ),
        // A slot that no function took.
        (|a, _| a.release(Slot::default()), AsmError::Frame),
        (|a, _| a.store(Store::B64, X16, X17, 1 << 20), AsmError::Scratch),
        (|a, _| a.mul_checked(Int::I64, X0, X16, Operand::Reg(X17)), AsmError::Scratch),
    ];
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut a = Asm::new(&mut store).unwrap();
    let f = rok(&mut store, "f");
    let good = |a: &mut Asm, _: &mut Artifacts| {
        a.save(X21);
        a.slot(40, 8);
        a.add_checked(Int::I64, X0, X0, Operand::Imm(1));
        a.ret();
    };
    let first = a.function(&mut store, f, good).unwrap();
    for (i, (bad, why)) in cases.into_iter().enumerate() {
        let before = store.len();
        let made = a.function(&mut store, f, |a, store| {
            bad(a, store);
            a.ret();
        });
        assert_eq!((made, store.len()), (Err(why), before), "case {i}: {why}");
        // The next function is as if there had been no other.
        let again = a.function(&mut store, f, good).unwrap();
        assert_eq!(format!("{:?}", store.get(again)), format!("{:?}", store.get(first)));
    }
    // A label of another function that this one doesn't have, and another store's symbol.
    let mut kept = None;
    a.function(&mut store, f, |a, _| {
        (0..9).for_each(|_| kept = Some(a.label()));
        a.ret();
    })
    .unwrap();
    assert_eq!(a.function(&mut store, f, |a, _| a.b(kept.unwrap())), Err(AsmError::Label));
    // A slot of another function, even where this one has a slot of its size: given again, it would overlap that.
    let mut kept = None;
    a.function(&mut store, f, |a, _| {
        kept = Some(a.slot(8, 8));
        a.ret();
    })
    .unwrap();
    let foreign = |a: &mut Asm, _: &mut Artifacts| {
        let own = a.slot(8, 8);
        a.release(kept.unwrap());
        let again = a.slot(8, 8);
        assert_ne!(own.offset(), again.offset());
        a.ret();
    };
    assert_eq!(a.function(&mut store, f, foreign), Err(AsmError::Frame));
    let mut other = Artifacts::new(Target::AARCH64_MACOS);
    let g = rok(&mut other, "g");
    assert!(matches!(a.function(&mut store, f, |a, _| a.call(g)), Err(AsmError::Artifact(_))));
}

/// Links it into a file of its own, runs that, and gives what it did.
#[cfg(unix)]
fn run_file(name: &str, built: &Built, output: Stdio) -> Ended {
    use std::os::unix::process::ExitStatusExt as _;
    /// What `brk` ends a process with.
    const SIGTRAP: i32 = 5;
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("codegen");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join(name);
    rok::link::write(&path, &built.image).unwrap();
    let out = Command::new(&path).stdout(output).stderr(Stdio::piped()).spawn().unwrap().wait_with_output().unwrap();
    let how = match (out.status.code(), out.status.signal()) {
        (Some(code), _) => How::Exit(code),
        (None, Some(SIGTRAP)) => How::Trap(1),
        _ => panic!("{name}: {}", out.status),
    };
    fs::remove_file(path).unwrap();
    Ended { output: out.stdout, errors: out.stderr, how }
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn every_program_ends_the_same_on_macos() {
    let mut crashes = Crashes::new();
    for (i, (built, expected)) in programs().iter().enumerate() {
        if crashes.allow(expected) {
            assert_eq!(run_file(&format!("program{i}"), built, Stdio::piped()), *expected, "program {i}");
        }
    }
    // Of those that stop, some from all over: the emulator runs every one.
    let (_, stops) = arithmetic();
    let step = stops.len().div_ceil(crashes.left().max(1));
    for (i, (built, expected)) in stops.iter().enumerate().step_by(step) {
        if crashes.allow(expected) {
            assert_eq!(run_file(&format!("stop{i}"), built, Stdio::piped()), *expected, "stop {i}");
        }
    }
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn hello_world_and_the_extreme_numbers_print_on_macos() {
    let main = |a: &mut Asm, store: &mut Artifacts| {
        let (text, _) = store.constant(b"Hello, world!", 1).unwrap();
        a.address(X0, text, 0);
        a.constant(X1, 13);
        a.call_runtime(Rt::Print);
        for n in [i64::MIN, i64::MAX, 0, -1] {
            a.constant(X0, n.cast_unsigned());
            print(a);
        }
        a.ret();
    };
    let ended = run_file("hello", &build(&[("main", &main)]), Stdio::piped());
    assert_eq!(ended, ok("Hello, world!\n-9223372036854775808\n9223372036854775807\n0\n-1\n"));
}

#[test]
#[cfg(unix)]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it runs the linked file")]
fn output_that_cannot_be_written_ends_the_program_on_macos() {
    // A file that is open for reading only.
    let closed = Stdio::from(fs::File::open("/dev/null").unwrap());
    let ended = run_file("closed", &hello().0, closed);
    let errors = b"error: the program's output can't be written\n".to_vec();
    assert_eq!(ended, Ended { output: Vec::new(), errors, how: How::Exit(WRITE_FAILED.into()) });
}
