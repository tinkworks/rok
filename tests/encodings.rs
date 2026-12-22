//! Every instruction the encoder makes, and the operands it refuses, against clang's assembler. `encodings.txt` has
//! what clang said, so this runs on any host. On a Mac, the last test asks clang again.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use rok::codegen::arm64::encode::*;
use rok::codegen::arm64::reg::{Reg, RegSp, RegZr, SP, ZR};

/// Number 31, as an operand that takes the zero register or one that takes the stack pointer.
const LAST: u8 = 31;

/// The registers tried in each place, with 31 where it is one.
const REGS: [u8; 10] = [0, 1, 8, 15, 16, 17, 19, 28, 29, 30];

fn r(n: u8) -> Reg {
    Reg::new(n).unwrap()
}

fn z(n: u8) -> RegZr {
    if n == LAST { ZR } else { r(n).into() }
}

fn s(n: u8) -> RegSp {
    if n == LAST { SP } else { r(n).into() }
}

/// A register's name.
fn zn(w: Width, n: u8) -> String {
    match (w, n) {
        (W32, LAST) => "wzr".into(),
        (W64, LAST) => "xzr".into(),
        (W32, n) => format!("w{n}"),
        (W64, n) => format!("x{n}"),
    }
}

fn sn(w: Width, n: u8) -> String {
    match (w, n) {
        (W32, LAST) => "wsp".into(),
        (W64, LAST) => "sp".into(),
        _ => zn(w, n),
    }
}

const WIDTHS: [Width; 2] = [W32, W64];

const CONDS: [(Cond, &str); 14] = [
    (Cond::Eq, "eq"),
    (Cond::Ne, "ne"),
    (Cond::Hs, "hs"),
    (Cond::Lo, "lo"),
    (Cond::Mi, "mi"),
    (Cond::Pl, "pl"),
    (Cond::Vs, "vs"),
    (Cond::Vc, "vc"),
    (Cond::Hi, "hi"),
    (Cond::Ls, "ls"),
    (Cond::Ge, "ge"),
    (Cond::Lt, "lt"),
    (Cond::Gt, "gt"),
    (Cond::Le, "le"),
];

const EXTENDS: [(Extend, &str); 8] = [
    (Extend::Uxtb, "uxtb"),
    (Extend::Uxth, "uxth"),
    (Extend::Uxtw, "uxtw"),
    (Extend::Uxtx, "uxtx"),
    (Extend::Sxtb, "sxtb"),
    (Extend::Sxth, "sxth"),
    (Extend::Sxtw, "sxtw"),
    (Extend::Sxtx, "sxtx"),
];

/// Every register in each place of two, or of three, with fixed ones in the others.
fn twos() -> impl Iterator<Item = (u8, u8)> {
    REGS.into_iter().chain([LAST]).flat_map(|i| [(i, 2), (1, i)])
}

fn threes() -> impl Iterator<Item = (u8, u8, u8)> {
    REGS.into_iter().chain([LAST]).flat_map(|i| [(i, 2, 3), (1, i, 3), (1, 2, i)])
}

/// Instructions as text, and as the encoder has them, or `None` if it refuses them.
#[derive(Default)]
struct Cases(Vec<(String, Option<Inst>)>);

impl Cases {
    fn add(&mut self, text: String, i: Option<Inst>) {
        self.0.push((text, i));
    }

    fn all() -> Self {
        let mut c = Self::default();
        c.registers();
        c.immediates();
        c.extended();
        c.logical_immediates();
        c.shifts_and_fields();
        c.multiplication();
        c.conditions();
        c.memory();
        c.pairs();
        c.places();
        c
    }

    fn registers(&mut self) {
        type Three = fn(Width, RegZr, RegZr, RegZr) -> Inst;
        let shiftable: [(&str, Three); 12] = [
            ("add", add),
            ("adds", adds),
            ("sub", sub),
            ("subs", subs),
            ("and", and),
            ("ands", ands),
            ("orr", orr),
            ("eor", eor),
            ("bic", bic),
            ("bics", bics),
            ("orn", orn),
            ("eon", eon),
        ];
        let others: [(&str, Three); 7] =
            [("lsl", lslv), ("lsr", lsrv), ("asr", asrv), ("ror", rorv), ("mul", mul), ("udiv", udiv), ("sdiv", sdiv)];
        for w in WIDTHS {
            for (name, make) in shiftable.into_iter().chain(others) {
                for (d, n, m) in threes() {
                    self.add(format!("{name} {}, {}, {}", zn(w, d), zn(w, n), zn(w, m)), Some(make(w, z(d), z(n), z(m))));
                }
            }
            for (name, make) in shiftable {
                for (shift, kind) in [(Shift::Lsl, "lsl"), (Shift::Lsr, "lsr"), (Shift::Asr, "asr"), (Shift::Ror, "ror")] {
                    for amount in [1, 31, 32, 63, 64] {
                        let text = format!("{name} {}, {}, {}, {kind} #{amount}", zn(w, 1), zn(w, 2), zn(w, 3));
                        self.add(text, make(w, z(1), z(2), z(3)).shifted(shift, amount));
                    }
                }
            }
            for (a, b) in twos() {
                let names = format!("{}, {}", zn(w, a), zn(w, b));
                for (name, i) in [
                    ("mov", mov(w, z(a), z(b))),
                    ("neg", neg(w, z(a), z(b))),
                    ("mvn", mvn(w, z(a), z(b))),
                    ("cmp", cmp(w, z(a), z(b))),
                    ("cmn", cmn(w, z(a), z(b))),
                ] {
                    self.add(format!("{name} {names}"), Some(i));
                }
            }
        }
        for (a, b) in [(1, LAST), (LAST, 1), (LAST, 29), (29, LAST)] {
            self.add(format!("mov {}, {}", sn(W64, a), sn(W64, b)), Some(mov_sp(s(a), s(b))));
        }
    }

    fn immediates(&mut self) {
        let edges =
            [0, 1, 16, 0x7ff, 0x800, 0xffe, 0xfff, 0x1000, 0x1001, 0x1fff, 0x2000, 0x7f_f000, 0xff_f000, 0xff_f001, 0xff_ffff, 0x100_0000];
        for w in WIDTHS {
            // Without flags the result may be the stack pointer; with them it may be the zero register.
            type ToSp = fn(Width, RegSp, RegSp, u64) -> Option<Inst>;
            type ToZr = fn(Width, RegZr, RegSp, u64) -> Option<Inst>;
            for (name, make) in [("add", add_imm as ToSp), ("sub", sub_imm)] {
                for (d, n) in twos() {
                    self.add(format!("{name} {}, {}, #7", sn(w, d), sn(w, n)), make(w, s(d), s(n), 7));
                }
                for imm in edges {
                    self.add(format!("{name} {}, {}, #{imm}", sn(w, 1), sn(w, 2)), make(w, s(1), s(2), imm));
                }
            }
            for (name, make) in [("adds", adds_imm as ToZr), ("subs", subs_imm)] {
                for (d, n) in twos() {
                    self.add(format!("{name} {}, {}, #7", zn(w, d), sn(w, n)), make(w, z(d), s(n), 7));
                }
                for imm in edges {
                    self.add(format!("{name} {}, {}, #{imm}", zn(w, 1), sn(w, 2)), make(w, z(1), s(2), imm));
                }
            }
            for (name, make) in [("movz", movz as fn(Width, RegZr, u16, u32) -> Option<Inst>), ("movn", movn), ("movk", movk)] {
                for half in 0..5 {
                    for imm in [0, 1, 0x7fff, 0x8000, 0xffff] {
                        self.add(format!("{name} {}, #{imm}, lsl #{}", zn(w, 1), 16 * half), make(w, z(1), imm, half));
                    }
                }
                for d in REGS.into_iter().chain([LAST]) {
                    self.add(format!("{name} {}, #5", zn(w, d)), make(w, z(d), 5, 0));
                }
            }
        }
    }

    fn extended(&mut self) {
        for w in WIDTHS {
            for (extend, kind) in EXTENDS {
                // Only what uses all of the register names all of it.
                let of = if w == W64 && matches!(extend, Extend::Uxtx | Extend::Sxtx) { W64 } else { W32 };
                let shifts = (0..=5).map(|shift| (1, 2, 3, shift));
                for (d, n, m, shift) in shifts.chain([(LAST, 2, 3, 2), (1, LAST, 3, 2), (1, 2, LAST, 2), (30, 30, 30, 1)]) {
                    let rest = format!("{}, {}, {kind} #{shift}", sn(w, n), zn(of, m));
                    self.add(format!("add {}, {rest}", sn(w, d)), add_extended(w, s(d), s(n), z(m), extend, shift));
                    self.add(format!("sub {}, {rest}", sn(w, d)), sub_extended(w, s(d), s(n), z(m), extend, shift));
                    self.add(format!("subs {}, {rest}", zn(w, d)), subs_extended(w, z(d), s(n), z(m), extend, shift));
                }
            }
        }
    }

    fn logical_immediates(&mut self) {
        let narrow: [u64; 18] = [
            1,
            2,
            3,
            0xff,
            0xff00,
            0x8000_0000,
            0x7fff_ffff,
            0xffff_fffe,
            0x5555_5555,
            0xaaaa_aaaa,
            0x3333_3333,
            0x0f0f_0f0f,
            0x00ff_00ff,
            0x8000_0001,
            0,
            0xffff_ffff,
            5,
            0x1234_5678,
        ];
        let wide: [u64; 24] = [
            1,
            0xff,
            0x8000_0000_0000_0000,
            0x7fff_ffff_ffff_ffff,
            0xffff_ffff_ffff_fffe,
            0xffff_ffff,
            0xffff_ffff_0000_0000,
            0x8000_0000_0000_0001,
            0x0000_7fff_8000_0000,
            0x5555_5555_5555_5555,
            0xaaaa_aaaa_aaaa_aaaa,
            0x1111_1111_1111_1111,
            0xeeee_eeee_eeee_eeee,
            0x0101_0101_0101_0101,
            0xfefe_fefe_fefe_fefe,
            0x0001_0001_0001_0001,
            0xc003_c003_c003_c003,
            0x0000_0001_0000_0001,
            0xffff_fffe_ffff_fffe,
            0,
            5,
            0x5555_5555,
            0x1234_5678_9abc_def0,
            0x0101_0101_0101_0100,
        ];
        for (w, values) in [(W32, &narrow[..]), (W64, &wide)] {
            for &value in values {
                self.add(format!("and {}, {}, #{value:#x}", sn(w, 1), zn(w, 2)), and_imm(w, s(1), z(2), value));
                self.add(format!("orr {}, {}, #{value:#x}", sn(w, 1), zn(w, 2)), orr_imm(w, s(1), z(2), value));
                self.add(format!("eor {}, {}, #{value:#x}", sn(w, 1), zn(w, 2)), eor_imm(w, s(1), z(2), value));
                self.add(format!("ands {}, {}, #{value:#x}", zn(w, 1), zn(w, 2)), ands_imm(w, z(1), z(2), value));
            }
            for (d, n) in twos() {
                self.add(format!("and {}, {}, #0xf0", sn(w, d), zn(w, n)), and_imm(w, s(d), z(n), 0xf0));
                self.add(format!("ands {}, {}, #0xf0", zn(w, d), zn(w, n)), ands_imm(w, z(d), z(n), 0xf0));
            }
        }
    }

    fn shifts_and_fields(&mut self) {
        type By = fn(Width, RegZr, RegZr, u32) -> Option<Inst>;
        type Field = fn(Width, RegZr, RegZr, u32, u32) -> Option<Inst>;
        for w in WIDTHS {
            let names = |d, n| format!("{}, {}", zn(w, d), zn(w, n));
            for (name, make) in [("lsl", lsl as By), ("lsr", lsr), ("asr", asr), ("ror", ror)] {
                for amount in [0, 1, 7, 31, 32, 33, 63, 64] {
                    self.add(format!("{name} {}, #{amount}", names(1, 2)), make(w, z(1), z(2), amount));
                }
                for (d, n) in twos() {
                    self.add(format!("{name} {}, #5", names(d, n)), make(w, z(d), z(n), 5));
                }
            }
            for (name, make) in [("ubfx", ubfx as Field), ("sbfx", sbfx), ("bfi", bfi)] {
                for (low, len) in
                    [(0, 1), (0, 8), (3, 5), (0, 32), (31, 1), (16, 16), (16, 17), (1, 32), (0, 0), (0, 64), (63, 1), (63, 2), (40, 24)]
                {
                    self.add(format!("{name} {}, #{low}, #{len}", names(1, 2)), make(w, z(1), z(2), low, len));
                }
            }
        }
        for (d, n) in twos() {
            let (narrow, wide) = (format!("{}, {}", zn(W32, d), zn(W32, n)), format!("{}, {}", zn(W64, d), zn(W32, n)));
            self.add(format!("sxtb {narrow}"), Some(sxtb(W32, z(d), z(n))));
            self.add(format!("sxtb {wide}"), Some(sxtb(W64, z(d), z(n))));
            self.add(format!("sxth {narrow}"), Some(sxth(W32, z(d), z(n))));
            self.add(format!("sxth {wide}"), Some(sxth(W64, z(d), z(n))));
            self.add(format!("sxtw {wide}"), Some(sxtw(z(d), z(n))));
            self.add(format!("uxtb {narrow}"), Some(uxtb(z(d), z(n))));
            self.add(format!("uxth {narrow}"), Some(uxth(z(d), z(n))));
        }
    }

    fn multiplication(&mut self) {
        for (d, n, m) in threes() {
            for w in WIDTHS {
                for a in [4, LAST] {
                    let names = format!("{}, {}, {}, {}", zn(w, d), zn(w, n), zn(w, m), zn(w, a));
                    self.add(format!("madd {names}"), Some(madd(w, z(d), z(n), z(m), z(a))));
                    self.add(format!("msub {names}"), Some(msub(w, z(d), z(n), z(m), z(a))));
                }
            }
            let halves = format!("{}, {}, {}", zn(W64, d), zn(W32, n), zn(W32, m));
            self.add(format!("smull {halves}"), Some(smull(z(d), z(n), z(m))));
            self.add(format!("umull {halves}"), Some(umull(z(d), z(n), z(m))));
            let whole = format!("{}, {}, {}", zn(W64, d), zn(W64, n), zn(W64, m));
            self.add(format!("smulh {whole}"), Some(smulh(z(d), z(n), z(m))));
            self.add(format!("umulh {whole}"), Some(umulh(z(d), z(n), z(m))));
        }
    }

    fn conditions(&mut self) {
        type Select = fn(Width, RegZr, RegZr, RegZr, Cond) -> Inst;
        for w in WIDTHS {
            for (name, make) in [("csel", csel as Select), ("csinc", csinc), ("csinv", csinv), ("csneg", csneg)] {
                for (cond, c) in CONDS {
                    self.add(format!("{name} {}, {}, {}, {c}", zn(w, 1), zn(w, 2), zn(w, 3)), Some(make(w, z(1), z(2), z(3), cond)));
                }
                for (d, n, m) in threes() {
                    let text = format!("{name} {}, {}, {}, lt", zn(w, d), zn(w, n), zn(w, m));
                    self.add(text, Some(make(w, z(d), z(n), z(m), Cond::Lt)));
                }
            }
            for (cond, c) in CONDS {
                self.add(format!("cset {}, {c}", zn(w, 1)), Some(cset(w, z(1), cond)));
                self.add(format!("ccmp {}, #1, #0, {c}", zn(w, 1)), ccmp_imm(w, z(1), 1, 0, cond));
                assert_eq!(cond.inverted().inverted(), cond);
            }
            for (imm, nzcv) in [(0, 0), (31, 15), (32, 0), (0, 16)] {
                self.add(format!("ccmp {}, #{imm}, #{nzcv}, ne", zn(w, 1)), ccmp_imm(w, z(1), imm, nzcv, Cond::Ne));
                self.add(format!("ccmp {}, {}, #{nzcv}, ne", zn(w, 1), zn(w, 2)), ccmp(w, z(1), z(2), nzcv, Cond::Ne));
            }
            for (n, m) in twos() {
                self.add(format!("ccmp {}, {}, #4, gt", zn(w, n), zn(w, m)), ccmp(w, z(n), z(m), 4, Cond::Gt));
            }
        }
    }

    fn memory(&mut self) {
        type Make = Box<dyn Fn(RegZr, Mem) -> Option<Inst>>;
        let loads = [
            (Load::U8, "ldrb", W32, 0),
            (Load::U16, "ldrh", W32, 1),
            (Load::U32, "ldr", W32, 2),
            (Load::U64, "ldr", W64, 3),
            (Load::I8To32, "ldrsb", W32, 0),
            (Load::I16To32, "ldrsh", W32, 1),
            (Load::I8To64, "ldrsb", W64, 0),
            (Load::I16To64, "ldrsh", W64, 1),
            (Load::I32To64, "ldrsw", W64, 2),
        ];
        let stores = [(Store::B8, "strb", W32, 0), (Store::B16, "strh", W32, 1), (Store::B32, "str", W32, 2), (Store::B64, "str", W64, 3)];
        let mut kinds: Vec<(Make, &str, Width, u32)> = Vec::new();
        kinds.extend(loads.map(|(what, name, w, scale)| (Box::new(move |t, mem| load(what, t, mem)) as Make, name, w, scale)));
        kinds.extend(stores.map(|(what, name, w, scale)| (Box::new(move |t, mem| store(what, t, mem)) as Make, name, w, scale)));
        for (make, name, w, scale) in kinds {
            let size = 1i64 << scale;
            let mut offsets =
                vec![0, 1, 3, -1, -8, 255, 256, 257, -255, -256, -257, size, 0xfff * size, 0xfff * size + 1, 0x1000 * size, 0x1001 * size];
            offsets.sort_unstable();
            offsets.dedup();
            for by in offsets {
                let (t, n) = (zn(w, 1), s(2));
                self.add(format!("{name} {t}, [x2, #{by}]"), make(z(1), Mem::Offset(n, by)));
                self.add(format!("{name} {t}, [x2, #{by}]!"), make(z(1), Mem::Pre(n, by)));
                self.add(format!("{name} {t}, [x2], #{by}"), make(z(1), Mem::Post(n, by)));
            }
            for (t, n) in twos().chain([(LAST, LAST), (5, 5)]) {
                let (tn, nn) = (zn(w, t), sn(W64, n));
                self.add(format!("{name} {tn}, [{nn}, #{size}]"), make(z(t), Mem::Offset(s(n), size)));
                self.add(format!("{name} {tn}, [{nn}, #-1]!"), make(z(t), Mem::Pre(s(n), -1)));
                self.add(format!("{name} {tn}, [{nn}], #1"), make(z(t), Mem::Post(s(n), 1)));
            }
            for (extend, kind) in EXTENDS {
                let of = if matches!(extend, Extend::Uxtx | Extend::Sxtx) { W64 } else { W32 };
                for (base, index) in [(2, 3), (LAST, 30), (30, 1)] {
                    let (bn, xn) = (sn(W64, base), zn(of, index));
                    // Assemblers call an index that is all of the register `lsl`, and leave that out for none.
                    let (plain, named) = if extend == Extend::Uxtx { (String::new(), "lsl") } else { (format!(", {kind}"), kind) };
                    let mem = |scaled| Mem::Index { base: s(base), index: r(index), extend, scaled };
                    self.add(format!("{name} {}, [{bn}, {xn}{plain}]", zn(w, 1)), make(z(1), mem(false)));
                    self.add(format!("{name} {}, [{bn}, {xn}, {named} #{scale}]", zn(w, 1)), make(z(1), mem(true)));
                }
            }
        }
    }

    fn pairs(&mut self) {
        type Pair = fn(Width, RegZr, RegZr, Mem) -> Option<Inst>;
        for w in WIDTHS {
            let size = i64::from(w.bits() / 8);
            for (name, make) in [("ldp", ldp as Pair), ("stp", stp)] {
                let mut one = |a, b, n, by| {
                    let (names, nn) = (format!("{name} {}, {}", zn(w, a), zn(w, b)), sn(W64, n));
                    self.add(format!("{names}, [{nn}, #{by}]"), make(w, z(a), z(b), Mem::Offset(s(n), by)));
                    if name == "ldp" && a == b {
                        // Clang refuses only the line above. The architecture leaves these undefined as well.
                        assert!([Mem::Pre(s(n), by), Mem::Post(s(n), by)].iter().all(|mem| make(w, z(a), z(b), *mem).is_none()));
                        return;
                    }
                    self.add(format!("{names}, [{nn}, #{by}]!"), make(w, z(a), z(b), Mem::Pre(s(n), by)));
                    self.add(format!("{names}, [{nn}], #{by}"), make(w, z(a), z(b), Mem::Post(s(n), by)));
                };
                for by in [0, 1, size / 2, size, -size, 63 * size, 64 * size, -64 * size, -65 * size, 63 * size + 1] {
                    one(1, 2, 3, by);
                }
                for (a, b, n) in
                    threes().chain([(1, 1, 2), (1, 2, 1), (1, 2, 2), (LAST, LAST, LAST), (LAST, 1, LAST), (29, 30, LAST), (20, 19, LAST)])
                {
                    one(a, b, n, 2 * size);
                }
                let index = Mem::Index { base: s(1), index: r(2), extend: Extend::Uxtx, scaled: false };
                assert_eq!(make(w, z(3), z(4), index), None);
            }
        }
    }

    fn places(&mut self) {
        let edges = |bits: u32| {
            let half = 1i64 << (bits - 1);
            [0, 1, 2, 4, 8, -1, -2, -4, half - 4, half - 1, half, half + 4, -half, -half - 1, -half - 4]
        };
        for by in edges(21) {
            self.add(format!("adr x1, #{by}"), adr(z(1), by));
            self.add(format!("adrp x1, #{}", by * 4096), adrp(z(1), by));
            for (cond, c) in [(Cond::Eq, "eq"), (Cond::Le, "le")] {
                self.add(format!("b.{c} #{by}"), b_if(cond, by));
            }
            for w in WIDTHS {
                self.add(format!("cbz {}, #{by}", zn(w, 1)), cbz(w, z(1), by));
                self.add(format!("cbnz {}, #{by}", zn(w, 1)), cbnz(w, z(1), by));
            }
        }
        for by in edges(28) {
            self.add(format!("b #{by}"), b(by));
            self.add(format!("bl #{by}"), bl(by));
        }
        for by in edges(16) {
            self.add(format!("tbz w1, #3, #{by}"), tbz(z(1), 3, by));
            self.add(format!("tbnz x1, #40, #{by}"), tbnz(z(1), 40, by));
        }
        for bit in [0, 31, 32, 63, 64] {
            self.add(format!("tbz x1, #{bit}, #8"), tbz(z(1), bit, 8));
            self.add(format!("tbnz x1, #{bit}, #8"), tbnz(z(1), bit, 8));
        }
        for (cond, c) in CONDS {
            self.add(format!("b.{c} #8"), b_if(cond, 8));
        }
        for n in REGS.into_iter().chain([LAST]) {
            self.add(format!("adr {}, #5", zn(W64, n)), adr(z(n), 5));
            self.add(format!("cbz {}, #8", zn(W64, n)), cbz(W64, z(n), 8));
            self.add(format!("tbnz {}, #1, #8", zn(W32, n)), tbnz(z(n), 1, 8));
            if n != LAST {
                self.add(format!("br x{n}"), Some(br(r(n))));
                self.add(format!("blr x{n}"), Some(blr(r(n))));
            }
        }
        self.add("ret".into(), Some(ret()));
        self.add("nop".into(), Some(nop()));
        for code in [0, 1, 0xffff] {
            self.add(format!("brk #{code}"), Some(brk(code)));
        }
    }
}

const TABLE: &str = include_str!("encodings.txt");
/// In the table, for an instruction that clang refuses.
const REFUSED: &str = "--------";

#[test]
fn every_encoding_is_clangs_and_every_operand_it_refuses_is_refused() {
    let table: Vec<&str> = TABLE.lines().collect();
    let ours: Vec<String> =
        Cases::all().0.iter().map(|(text, i)| format!("{} {text}", i.map_or(REFUSED.into(), |i| format!("{:08x}", i.word())))).collect();
    let wrong: Vec<_> = ours.iter().zip(&table).filter(|(a, b)| a != b).take(10).collect();
    assert!(wrong.is_empty(), "(ours, clang's): {wrong:#?}");
    assert_eq!(ours.len(), table.len(), "the table is of other cases");
    assert!(table.iter().filter(|row| row.starts_with(REFUSED)).count() > 500);
}

#[test]
fn x18_is_no_register() {
    assert_eq!(
        (0..=255).filter(|n| Reg::new(*n).is_some()).collect::<Vec<u8>>(),
        [(0..18).collect(), (19..31).collect::<Vec<u8>>()].concat()
    );
}

/// The words of an object file's first section.
fn words(object: &[u8]) -> Vec<u32> {
    let at = |i: usize| u32::from_le_bytes(object[i..i + 4].try_into().unwrap());
    // The header, then the only segment, then its first section, `__text`.
    assert_eq!((at(32), &object[104..110]), (0x19, &b"__text"[..]));
    let (size, start) = (at(104 + 40) as usize, at(104 + 48) as usize);
    (start..start + size).step_by(4).map(at).collect()
}

/// After a change to the cases: run this, and copy the file it names over `tests/encodings.txt`.
#[test]
#[cfg_attr(not(all(target_os = "macos", target_arch = "aarch64")), ignore = "needs macOS on Apple silicon: it asks clang")]
fn the_table_is_what_clang_says_on_macos() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("encodings");
    fs::create_dir_all(&folder).unwrap();
    let assemble = |name: &str, lines: &[&str]| {
        let (source, object) = (folder.join(name).with_extension("s"), folder.join(name).with_extension("o"));
        fs::write(&source, lines.join("\n") + "\n").unwrap();
        let out = Command::new("clang").args(["-c", "-target", "arm64-apple-macos13", "-o"]).args([&object, &source]).output().unwrap();
        let errors = String::from_utf8(out.stderr).unwrap();
        // FILE:LINE:COLUMN: error: ...
        let refused =
            errors.lines().filter(|l| l.contains(": error: ")).map(|l| l.split(':').nth(1).unwrap().parse::<usize>().unwrap() - 1);
        (refused.collect::<std::collections::BTreeSet<usize>>(), object)
    };
    let cases = Cases::all().0;
    let lines: Vec<&str> = cases.iter().map(|(text, _)| text.as_str()).collect();
    let (refused, _) = assemble("all", &lines);
    let accepted: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| !refused.contains(i)).map(|(_, l)| *l).collect();
    let (none, object) = assemble("accepted", &accepted);
    assert!(none.is_empty());
    let mut words = words(&fs::read(object).unwrap()).into_iter();
    let mut table = String::new();
    for (i, line) in lines.iter().enumerate() {
        let word = if refused.contains(&i) { REFUSED.to_string() } else { format!("{:08x}", words.next().unwrap()) };
        writeln!(table, "{word} {line}").unwrap();
    }
    assert_eq!(words.next(), None);
    let path = folder.join("encodings.txt");
    fs::write(&path, &table).unwrap();
    assert!(table == TABLE, "clang says otherwise: see {}", path.display());
}
