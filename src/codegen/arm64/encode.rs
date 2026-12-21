//! Operands in, one instruction out. A function whose operands may not fit gives an `Option`: `None` is an operand
//! the instruction can't hold, or a combination the architecture leaves undefined. Nothing is ever cut to fit.
//! `tests/encodings.rs` checks every one of them against clang.
#![expect(clippy::many_single_char_names, clippy::similar_names, reason = "the names in the architecture's manual")]

use super::reg::{LR, Reg, RegSp, RegZr, ZR};

/// One instruction. Only this module makes one, so what goes into a function is what was encoded here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Inst(u32);

impl Inst {
    pub const fn word(self) -> u32 {
        self.0
    }

    pub(super) const fn from_word(word: u32) -> Self {
        Self(word)
    }
}

/// How much of the registers an operation uses. The upper half of what a `W32` operation writes is zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    W32,
    W64,
}

pub use Width::{W32, W64};

impl Width {
    pub const fn bits(self) -> u32 {
        match self {
            W32 => 32,
            W64 => 64,
        }
    }

    const fn sf(self) -> u32 {
        match self {
            W32 => 0,
            W64 => 1 << 31,
        }
    }
}

/// A condition on the flags. "Always" isn't one: that is `b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Cond {
    Eq,
    Ne,
    /// Unsigned at least. After an unsigned addition: it overflowed.
    Hs,
    /// Unsigned less. After an unsigned subtraction: it went below zero.
    Lo,
    Mi,
    Pl,
    /// A signed overflow.
    Vs,
    Vc,
    /// Unsigned greater.
    Hi,
    /// Unsigned at most.
    Ls,
    /// Signed at least.
    Ge,
    /// Signed less.
    Lt,
    /// Signed greater.
    Gt,
    /// Signed at most.
    Le,
}

impl Cond {
    #[must_use]
    pub const fn inverted(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Hs => Self::Lo,
            Self::Lo => Self::Hs,
            Self::Mi => Self::Pl,
            Self::Pl => Self::Mi,
            Self::Vs => Self::Vc,
            Self::Vc => Self::Vs,
            Self::Hi => Self::Ls,
            Self::Ls => Self::Hi,
            Self::Ge => Self::Lt,
            Self::Lt => Self::Ge,
            Self::Gt => Self::Le,
            Self::Le => Self::Gt,
        }
    }

    const fn field(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

/// Which part of a register an operand is, and how it is widened to 64 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Extend {
    Uxtb,
    Uxth,
    Uxtw,
    /// All of it.
    Uxtx,
    Sxtb,
    Sxth,
    Sxtw,
    Sxtx,
}

/// What a load reads, and what the register then holds. `U8` to `U32` also clear the register's upper bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Load {
    U8,
    U16,
    U32,
    U64,
    I8To32,
    I16To32,
    I8To64,
    I16To64,
    I32To64,
}

/// What a store writes: the lowest bytes of a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Store {
    B8,
    B16,
    B32,
    B64,
}

/// An address. Offsets are in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mem {
    Offset(RegSp, i64),
    /// Adds to the base first, and keeps that.
    Pre(RegSp, i64),
    /// Uses the base as it is, then adds to it.
    Post(RegSp, i64),
    /// `scaled`: the index counts elements of the access's size.
    Index {
        base: RegSp,
        index: Reg,
        extend: Extend,
        scaled: bool,
    },
}

/// `n` as a two's-complement field of `bits`.
#[inline]
fn signed(n: i64, bits: u32) -> Option<u32> {
    let half = 1i64 << (bits - 1);
    if (-half..half).contains(&n) { u32::try_from(n & (2 * half - 1)).ok() } else { None }
}

/// `n / 2^scale` as a two's-complement field of `bits`, if nothing is lost.
#[inline]
fn scaled(n: i64, scale: u32, bits: u32) -> Option<u32> {
    if n & ((1 << scale) - 1) == 0 { signed(n >> scale, bits) } else { None }
}

macro_rules! three_registers {
    ($($(#[$doc:meta])* $name:ident = $base:expr;)*) => {$(
        $(#[$doc])*
        #[inline]
        pub fn $name(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
            Inst($base | w.sf() | m.into().field() << 16 | n.into().field() << 5 | d.into().field())
        }
    )*};
}

three_registers! {
    add = 0x0b00_0000;
    /// Sets the flags, as every name that ends in `s` does.
    adds = 0x2b00_0000;
    sub = 0x4b00_0000;
    subs = 0x6b00_0000;
    and = 0x0a00_0000;
    ands = 0x6a00_0000;
    orr = 0x2a00_0000;
    eor = 0x4a00_0000;
    /// `n & !m`
    bic = 0x0a20_0000;
    bics = 0x6a20_0000;
    /// `n | !m`
    orn = 0x2a20_0000;
    /// `n ^ !m`
    eon = 0x4a20_0000;
    /// Shifts by `m` modulo the width, as the next three do.
    lslv = 0x1ac0_2000;
    lsrv = 0x1ac0_2400;
    asrv = 0x1ac0_2800;
    rorv = 0x1ac0_2c00;
    mul = 0x1b00_7c00;
    /// Dividing by zero gives zero.
    udiv = 0x1ac0_0800;
    /// Dividing by zero gives zero, and the least number by -1 itself.
    sdiv = 0x1ac0_0c00;
}

impl Inst {
    /// The same `add`, `sub`, `and`, `orr`, `eor`, `bic`, `orn` or `eon`, with or without flags, of `m` shifted
    /// first. The additions don't take `Ror`.
    #[must_use]
    pub fn shifted(self, shift: Shift, amount: u32) -> Option<Self> {
        let width = if self.0 >> 31 == 0 { W32 } else { W64 };
        let fresh = self.0 & 0x00c0_fc00 == 0;
        let takes = match self.0 & 0x1f00_0000 {
            0x0a00_0000 => true,
            0x0b00_0000 => self.0 & 0x0020_0000 == 0 && shift != Shift::Ror,
            _ => false,
        };
        let kind = match shift {
            Shift::Lsl => 0,
            Shift::Lsr => 1,
            Shift::Asr => 2,
            Shift::Ror => 3,
        };
        (fresh && takes && amount < width.bits()).then_some(Self(self.0 | kind << 22 | amount << 10))
    }
}

pub fn mov(w: Width, d: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    orr(w, d, ZR, m)
}

/// `mov` to or from the stack pointer.
pub fn mov_sp(d: impl Into<RegSp>, n: impl Into<RegSp>) -> Inst {
    Inst(0x9100_0000 | n.into().field() << 5 | d.into().field())
}

pub fn neg(w: Width, d: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    sub(w, d, ZR, m)
}

pub fn mvn(w: Width, d: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    orn(w, d, ZR, m)
}

pub fn cmp(w: Width, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    subs(w, ZR, n, m)
}

/// Compares `n` with `-m`.
pub fn cmn(w: Width, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    adds(w, ZR, n, m)
}

/// 0 to 4095, or a multiple of 4096 up to 4095 of them.
#[inline]
fn immediate(base: u32, w: Width, d: u32, n: RegSp, imm: u64) -> Option<Inst> {
    let field = match imm {
        0..=0xfff => u32::try_from(imm).ok()? << 10,
        _ if imm.trailing_zeros() >= 12 && imm >> 24 == 0 => 1 << 22 | u32::try_from(imm >> 12).ok()? << 10,
        _ => return None,
    };
    Some(Inst(base | w.sf() | field | n.field() << 5 | d))
}

#[inline]
pub fn add_imm(w: Width, d: impl Into<RegSp>, n: impl Into<RegSp>, imm: u64) -> Option<Inst> {
    immediate(0x1100_0000, w, d.into().field(), n.into(), imm)
}

#[inline]
pub fn sub_imm(w: Width, d: impl Into<RegSp>, n: impl Into<RegSp>, imm: u64) -> Option<Inst> {
    immediate(0x5100_0000, w, d.into().field(), n.into(), imm)
}

#[inline]
pub fn adds_imm(w: Width, d: impl Into<RegZr>, n: impl Into<RegSp>, imm: u64) -> Option<Inst> {
    immediate(0x3100_0000, w, d.into().field(), n.into(), imm)
}

#[inline]
pub fn subs_imm(w: Width, d: impl Into<RegZr>, n: impl Into<RegSp>, imm: u64) -> Option<Inst> {
    immediate(0x7100_0000, w, d.into().field(), n.into(), imm)
}

/// `m` widened, then shifted left by up to 4.
fn extended(base: u32, w: Width, d: u32, n: RegSp, m: RegZr, extend: Extend, shift: u32) -> Option<Inst> {
    (shift <= 4).then(|| Inst(base | w.sf() | m.field() << 16 | (extend as u32) << 13 | shift << 10 | n.field() << 5 | d))
}

/// The addition of registers that takes the stack pointer: with `Uxtx` and 0, `m` is as it is.
pub fn add_extended(w: Width, d: impl Into<RegSp>, n: impl Into<RegSp>, m: impl Into<RegZr>, extend: Extend, shift: u32) -> Option<Inst> {
    extended(0x0b20_0000, w, d.into().field(), n.into(), m.into(), extend, shift)
}

pub fn sub_extended(w: Width, d: impl Into<RegSp>, n: impl Into<RegSp>, m: impl Into<RegZr>, extend: Extend, shift: u32) -> Option<Inst> {
    extended(0x4b20_0000, w, d.into().field(), n.into(), m.into(), extend, shift)
}

pub fn subs_extended(w: Width, d: impl Into<RegZr>, n: impl Into<RegSp>, m: impl Into<RegZr>, extend: Extend, shift: u32) -> Option<Inst> {
    extended(0x6b20_0000, w, d.into().field(), n.into(), m.into(), extend, shift)
}

/// The field of a logical immediate: ones in one run, rotated, in an element of 2 to 64 bits that repeats to fill
/// the register. All zeros and all ones are not among them.
pub(super) fn bitmask(w: Width, value: u64) -> Option<u32> {
    let value = match w {
        W64 => value,
        W32 if value >> 32 == 0 => value << 32 | value,
        W32 => return None,
    };
    if value == 0 || value == u64::MAX {
        return None;
    }
    // Past the ones at the bottom, if any, to where the next run starts.
    let rotation = (value & value.wrapping_add(1)).trailing_zeros() & 63;
    let run = value.rotate_right(rotation);
    let ones = run.trailing_ones();
    let size = run.leading_zeros() + ones;
    if !size.is_power_of_two() || value.rotate_right(size & 63) != value {
        return None;
    }
    let immr = rotation.wrapping_neg() & (size - 1);
    let imms = ((size << 1).wrapping_neg() | (ones - 1)) & 0x3f;
    Some((size >> 6) << 22 | immr << 16 | imms << 10)
}

#[inline]
pub fn and_imm(w: Width, d: impl Into<RegSp>, n: impl Into<RegZr>, value: u64) -> Option<Inst> {
    Some(Inst(0x1200_0000 | w.sf() | bitmask(w, value)? | n.into().field() << 5 | d.into().field()))
}

#[inline]
pub fn orr_imm(w: Width, d: impl Into<RegSp>, n: impl Into<RegZr>, value: u64) -> Option<Inst> {
    Some(Inst(0x3200_0000 | w.sf() | bitmask(w, value)? | n.into().field() << 5 | d.into().field()))
}

#[inline]
pub fn eor_imm(w: Width, d: impl Into<RegSp>, n: impl Into<RegZr>, value: u64) -> Option<Inst> {
    Some(Inst(0x5200_0000 | w.sf() | bitmask(w, value)? | n.into().field() << 5 | d.into().field()))
}

/// With `ZR`, a test of bits.
#[inline]
pub fn ands_imm(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, value: u64) -> Option<Inst> {
    Some(Inst(0x7200_0000 | w.sf() | bitmask(w, value)? | n.into().field() << 5 | d.into().field()))
}

/// 16 bits to place `half` of the register, 0 the lowest.
fn wide(base: u32, w: Width, d: RegZr, imm: u16, half: u32) -> Option<Inst> {
    (half < w.bits() / 16).then(|| Inst(base | w.sf() | half << 21 | u32::from(imm) << 5 | d.field()))
}

/// The rest of the register is zero.
pub fn movz(w: Width, d: impl Into<RegZr>, imm: u16, half: u32) -> Option<Inst> {
    wide(0x5280_0000, w, d.into(), imm, half)
}

/// The inverse of what `movz` makes.
pub fn movn(w: Width, d: impl Into<RegZr>, imm: u16, half: u32) -> Option<Inst> {
    wide(0x1280_0000, w, d.into(), imm, half)
}

/// The rest of the register stays.
pub fn movk(w: Width, d: impl Into<RegZr>, imm: u16, half: u32) -> Option<Inst> {
    wide(0x7280_0000, w, d.into(), imm, half)
}

fn bitfield(base: u32, w: Width, d: RegZr, n: RegZr, immr: u32, imms: u32) -> Inst {
    // The bit after the opcode repeats the width.
    Inst(base | w.sf() | w.sf() >> 9 | immr << 16 | imms << 10 | n.field() << 5 | d.field())
}

const SBFM: u32 = 0x1300_0000;
const BFM: u32 = 0x3300_0000;
const UBFM: u32 = 0x5300_0000;

pub fn lsl(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, amount: u32) -> Option<Inst> {
    let top = w.bits() - 1;
    (amount <= top).then(|| bitfield(UBFM, w, d.into(), n.into(), amount.wrapping_neg() & top, top - amount))
}

pub fn lsr(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, amount: u32) -> Option<Inst> {
    let top = w.bits() - 1;
    (amount <= top).then(|| bitfield(UBFM, w, d.into(), n.into(), amount, top))
}

pub fn asr(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, amount: u32) -> Option<Inst> {
    let top = w.bits() - 1;
    (amount <= top).then(|| bitfield(SBFM, w, d.into(), n.into(), amount, top))
}

pub fn ror(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, amount: u32) -> Option<Inst> {
    let n = n.into().field();
    (amount < w.bits()).then(|| Inst(0x1380_0000 | w.sf() | w.sf() >> 9 | n << 16 | amount << 10 | n << 5 | d.into().field()))
}

/// Whether `len` bits from bit `low` on are in the register.
fn in_register(w: Width, low: u32, len: u32) -> bool {
    len > 0 && low.checked_add(len).is_some_and(|end| end <= w.bits())
}

/// `len` bits of `n` from bit `low` on, moved to the bottom, with zeros above.
pub fn ubfx(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, low: u32, len: u32) -> Option<Inst> {
    in_register(w, low, len).then(|| bitfield(UBFM, w, d.into(), n.into(), low, low + len - 1))
}

/// `ubfx` with copies of the highest of those bits above.
pub fn sbfx(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, low: u32, len: u32) -> Option<Inst> {
    in_register(w, low, len).then(|| bitfield(SBFM, w, d.into(), n.into(), low, low + len - 1))
}

/// Puts the lowest `len` bits of `n` at bit `low` of `d`, whose other bits stay.
pub fn bfi(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, low: u32, len: u32) -> Option<Inst> {
    in_register(w, low, len).then(|| bitfield(BFM, w, d.into(), n.into(), low.wrapping_neg() & (w.bits() - 1), len - 1))
}

pub fn sxtb(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>) -> Inst {
    bitfield(SBFM, w, d.into(), n.into(), 0, 7)
}

pub fn sxth(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>) -> Inst {
    bitfield(SBFM, w, d.into(), n.into(), 0, 15)
}

/// 32 bits to 64. The unsigned one is `mov` with `W32`.
pub fn sxtw(d: impl Into<RegZr>, n: impl Into<RegZr>) -> Inst {
    bitfield(SBFM, W64, d.into(), n.into(), 0, 31)
}

/// To 64 bits too: the upper half becomes zero.
pub fn uxtb(d: impl Into<RegZr>, n: impl Into<RegZr>) -> Inst {
    bitfield(UBFM, W32, d.into(), n.into(), 0, 7)
}

pub fn uxth(d: impl Into<RegZr>, n: impl Into<RegZr>) -> Inst {
    bitfield(UBFM, W32, d.into(), n.into(), 0, 15)
}

fn four(base: u32, d: RegZr, n: RegZr, m: RegZr, a: RegZr) -> Inst {
    Inst(base | m.field() << 16 | a.field() << 10 | n.field() << 5 | d.field())
}

/// `a + n * m`
pub fn madd(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, a: impl Into<RegZr>) -> Inst {
    four(0x1b00_0000 | w.sf(), d.into(), n.into(), m.into(), a.into())
}

/// `a - n * m`: after a division, the remainder.
pub fn msub(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, a: impl Into<RegZr>) -> Inst {
    four(0x1b00_8000 | w.sf(), d.into(), n.into(), m.into(), a.into())
}

/// All 64 bits of the product of two signed 32-bit numbers.
pub fn smull(d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    four(0x9b20_0000, d.into(), n.into(), m.into(), ZR)
}

pub fn umull(d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    four(0x9ba0_0000, d.into(), n.into(), m.into(), ZR)
}

/// The upper 64 bits of the product of two signed 64-bit numbers.
pub fn smulh(d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    four(0x9b40_0000, d.into(), n.into(), m.into(), ZR)
}

pub fn umulh(d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>) -> Inst {
    four(0x9bc0_0000, d.into(), n.into(), m.into(), ZR)
}

fn select(base: u32, w: Width, d: RegZr, n: RegZr, m: RegZr, cond: Cond) -> Inst {
    Inst(base | w.sf() | m.field() << 16 | cond.field() << 12 | n.field() << 5 | d.field())
}

/// `n` if `cond` holds, else `m`.
pub fn csel(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, cond: Cond) -> Inst {
    select(0x1a80_0000, w, d.into(), n.into(), m.into(), cond)
}

/// `n` if `cond` holds, else `m + 1`.
pub fn csinc(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, cond: Cond) -> Inst {
    select(0x1a80_0400, w, d.into(), n.into(), m.into(), cond)
}

/// `n` if `cond` holds, else `!m`.
pub fn csinv(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, cond: Cond) -> Inst {
    select(0x5a80_0000, w, d.into(), n.into(), m.into(), cond)
}

/// `n` if `cond` holds, else `-m`.
pub fn csneg(w: Width, d: impl Into<RegZr>, n: impl Into<RegZr>, m: impl Into<RegZr>, cond: Cond) -> Inst {
    select(0x5a80_0400, w, d.into(), n.into(), m.into(), cond)
}

/// 1 if `cond` holds, else 0.
pub fn cset(w: Width, d: impl Into<RegZr>, cond: Cond) -> Inst {
    csinc(w, d, ZR, ZR, cond.inverted())
}

/// The flags of `cmp n, imm` if `cond` holds, else `nzcv`: negative, zero, carry and overflow, from bit 3 down.
pub fn ccmp_imm(w: Width, n: impl Into<RegZr>, imm: u32, nzcv: u32, cond: Cond) -> Option<Inst> {
    let fits = imm < 32 && nzcv < 16;
    fits.then(|| Inst(0x7a40_0800 | w.sf() | imm << 16 | cond.field() << 12 | n.into().field() << 5 | nzcv))
}

pub fn ccmp(w: Width, n: impl Into<RegZr>, m: impl Into<RegZr>, nzcv: u32, cond: Cond) -> Option<Inst> {
    let m = m.into().field();
    (nzcv < 16).then(|| Inst(0x7a40_0000 | w.sf() | m << 16 | cond.field() << 12 | n.into().field() << 5 | nzcv))
}

/// `base` has the operation and the access's size, whose logarithm is `scale`.
#[inline]
fn access(base: u32, scale: u32, t: RegZr, mem: Mem) -> Option<Inst> {
    // With the base in `t` too, what a write-back leaves is undefined. Number 31 is two registers here.
    let clash = |n: RegSp| n.field() == t.field() && t != ZR;
    let (mode, n) = match mem {
        Mem::Offset(n, by) => match u32::try_from(by >> scale) {
            Ok(field @ 0..=0xfff) if by & ((1 << scale) - 1) == 0 => (0x0100_0000 | field << 10, n),
            _ => (signed(by, 9)? << 12, n),
        },
        Mem::Pre(n, _) | Mem::Post(n, _) if clash(n) => return None,
        Mem::Pre(n, by) => (0xc00 | signed(by, 9)? << 12, n),
        Mem::Post(n, by) => (0x400 | signed(by, 9)? << 12, n),
        Mem::Index { base, index, extend, scaled } => {
            // Only a word or all of the index: bit 1.
            let option = extend as u32;
            if option & 2 == 0 {
                return None;
            }
            (0x0020_0800 | u32::from(index.number()) << 16 | option << 13 | u32::from(scaled) << 12, base)
        }
    };
    Some(Inst(base | scale << 30 | mode | n.field() << 5 | t.field()))
}

#[inline]
pub fn load(what: Load, t: impl Into<RegZr>, mem: Mem) -> Option<Inst> {
    let (scale, operation) = match what {
        Load::U8 => (0, 1),
        Load::U16 => (1, 1),
        Load::U32 => (2, 1),
        Load::U64 => (3, 1),
        Load::I8To64 => (0, 2),
        Load::I16To64 => (1, 2),
        Load::I32To64 => (2, 2),
        Load::I8To32 => (0, 3),
        Load::I16To32 => (1, 3),
    };
    access(0x3800_0000 | operation << 22, scale, t.into(), mem)
}

#[inline]
pub fn store(what: Store, t: impl Into<RegZr>, mem: Mem) -> Option<Inst> {
    access(0x3800_0000, what as u32, t.into(), mem)
}

/// Whether the registers and the address of a pair are defined, and the instruction. Its offset is a multiple of
/// the width.
fn pair(load: bool, w: Width, a: RegZr, b: RegZr, mem: Mem) -> Option<Inst> {
    let (mode, n, by) = match mem {
        Mem::Post(n, by) => (0x0080_0000, n, by),
        Mem::Offset(n, by) => (0x0100_0000, n, by),
        Mem::Pre(n, by) => (0x0180_0000, n, by),
        Mem::Index { .. } => return None,
    };
    let writes_back = !matches!(mem, Mem::Offset(..));
    let clash = |t: RegZr| writes_back && n.field() == t.field() && t != ZR;
    if load && a == b || clash(a) || clash(b) {
        return None;
    }
    let by = scaled(by, if w == W32 { 2 } else { 3 }, 7)?;
    let fields = by << 15 | b.field() << 10 | n.field() << 5 | a.field();
    Some(Inst(0x2800_0000 | w.sf() | mode | u32::from(load) << 22 | fields))
}

/// `a` from the lower address.
pub fn ldp(w: Width, a: impl Into<RegZr>, b: impl Into<RegZr>, mem: Mem) -> Option<Inst> {
    pair(true, w, a.into(), b.into(), mem)
}

/// `a` to the lower address.
pub fn stp(w: Width, a: impl Into<RegZr>, b: impl Into<RegZr>, mem: Mem) -> Option<Inst> {
    pair(false, w, a.into(), b.into(), mem)
}

/// The address `by` bytes from this instruction, within 1 MiB.
pub fn adr(d: impl Into<RegZr>, by: i64) -> Option<Inst> {
    Inst(0x1000_0000 | d.into().field()).aimed(by)
}

/// The start of the 4 KiB page `pages` after this instruction's.
pub fn adrp(d: impl Into<RegZr>, pages: i64) -> Option<Inst> {
    Inst(0x9000_0000 | d.into().field()).aimed(pages)
}

/// Branches take a distance in bytes from themselves: `b` and `bl` reach 128 MiB.
pub fn b(by: i64) -> Option<Inst> {
    Inst(0x1400_0000).aimed(by)
}

pub fn bl(by: i64) -> Option<Inst> {
    Inst(0x9400_0000).aimed(by)
}

/// Reaches 1 MiB, as `cbz` and `cbnz` do.
#[inline]
pub fn b_if(cond: Cond, by: i64) -> Option<Inst> {
    Inst(0x5400_0000 | cond.field()).aimed(by)
}

pub fn cbz(w: Width, t: impl Into<RegZr>, by: i64) -> Option<Inst> {
    Inst(0x3400_0000 | w.sf() | t.into().field()).aimed(by)
}

pub fn cbnz(w: Width, t: impl Into<RegZr>, by: i64) -> Option<Inst> {
    Inst(0x3500_0000 | w.sf() | t.into().field()).aimed(by)
}

fn test_bit(base: u32, t: RegZr, bit: u32, by: i64) -> Option<Inst> {
    if bit < 64 { Inst(base | (bit >> 5) << 31 | (bit & 31) << 19 | t.field()).aimed(by) } else { None }
}

/// If a bit of `t` is zero. Reaches 32 KiB.
pub fn tbz(t: impl Into<RegZr>, bit: u32, by: i64) -> Option<Inst> {
    test_bit(0x3600_0000, t.into(), bit, by)
}

pub fn tbnz(t: impl Into<RegZr>, bit: u32, by: i64) -> Option<Inst> {
    test_bit(0x3700_0000, t.into(), bit, by)
}

pub fn br(n: Reg) -> Inst {
    Inst(0xd61f_0000 | RegZr::from(n).field() << 5)
}

pub fn blr(n: Reg) -> Inst {
    Inst(0xd63f_0000 | RegZr::from(n).field() << 5)
}

pub fn ret() -> Inst {
    Inst(0xd65f_0000 | RegZr::from(LR).field() << 5)
}

/// Stops the program with a signal, and never goes on.
pub fn brk(code: u16) -> Inst {
    Inst(0xd420_0000 | u32::from(code) << 5)
}

pub fn nop() -> Inst {
    Inst(0xd503_201f)
}

impl Inst {
    /// The same branch, or `adr`, to `by` bytes from itself (for `adrp`, pages), or `None` if that is out of reach
    /// or if it is another instruction.
    #[inline]
    #[must_use]
    pub(super) fn aimed(self, by: i64) -> Option<Self> {
        let w = self.0;
        let (mask, field) = if w & 0x7c00_0000 == 0x1400_0000 {
            (0x03ff_ffff, scaled(by, 2, 26)?)
        } else if w & 0xff00_0010 == 0x5400_0000 || w & 0x7e00_0000 == 0x3400_0000 {
            (0x7_ffff << 5, scaled(by, 2, 19)? << 5)
        } else if w & 0x7e00_0000 == 0x3600_0000 {
            (0x3fff << 5, scaled(by, 2, 14)? << 5)
        } else if w & 0x1f00_0000 == 0x1000_0000 {
            let by = signed(by, 21)?;
            (0x60ff_ffe0, (by & 3) << 29 | (by >> 2) << 5)
        } else {
            return None;
        };
        Some(Self(w & !mask | field))
    }

    /// The conditional branch that is taken when this one isn't. `None` for any other instruction.
    #[inline]
    #[must_use]
    pub(super) fn inverted(self) -> Option<Self> {
        if self.0 & 0xff00_0010 == 0x5400_0000 {
            Some(Self(self.0 ^ 1))
        } else if self.0 & 0x7c00_0000 == 0x3400_0000 {
            Some(Self(self.0 ^ 1 << 24))
        } else {
            None
        }
    }

    /// `tbz` or `tbnz`, which reach less far than the others.
    pub(super) fn tests_a_bit(self) -> bool {
        self.0 & 0x7e00_0000 == 0x3600_0000
    }

    /// Nothing runs after it: `b`, `br`, `ret` or `brk`.
    pub(super) fn ends(self) -> bool {
        self.0 & 0xfc00_0000 == 0x1400_0000
            || matches!(self.0 & 0xffff_fc1f, 0xd61f_0000 | 0xd65f_0000)
            || self.0 & 0xffe0_001f == 0xd420_0000
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::reg::{X0, X1};
    use super::*;

    /// What a logical immediate stands for, as the architecture's manual says it: `DecodeBitMasks`.
    pub(in super::super) fn unmasked(word: u32) -> u64 {
        let (n, immr, imms) = (word >> 22 & 1, word >> 16 & 63, word >> 10 & 63);
        let len = (n << 6 | !imms & 63).ilog2();
        let size = 1 << len;
        let (rotate, ones) = (immr & (size - 1), (imms & (size - 1)) + 1);
        assert!(ones < size && (word >> 31 == 1 || n == 0), "reserved");
        let bit = |i: u32| u64::from((i % size + rotate) % size < ones);
        let bits = if word >> 31 == 1 { 64 } else { 32 };
        (0..bits).map(|i| bit(i) << i).sum()
    }

    #[test]
    fn every_logical_immediate_there_is_encodes_and_its_neighbors_do_only_if_they_are_one() {
        for (w, bits) in [(W32, 32u32), (W64, 64)] {
            let mut all = std::collections::BTreeSet::new();
            for size in [2u32, 4, 8, 16, 32, 64].into_iter().filter(|s| *s <= bits) {
                for ones in 1..size {
                    for turn in 0..size {
                        let bit = |i: u32| u64::from((i + turn) % size < ones);
                        all.insert((0..bits).map(|i| bit(i) << i).sum::<u64>());
                    }
                }
            }
            assert_eq!(all.len(), if w == W32 { 1302 } else { 5334 });
            for &value in &all {
                assert_eq!(unmasked(and_imm(w, X0, X1, value).unwrap().word()), value);
                for near in (0..bits).map(|i| value ^ 1 << i).chain([value.wrapping_add(1), value.wrapping_sub(1)]) {
                    assert_eq!(and_imm(w, X0, X1, near).is_some(), all.contains(&near), "{near:#x}");
                }
            }
            assert!(and_imm(w, X0, X1, 0).is_none() && and_imm(w, X0, X1, u64::MAX).is_none());
        }
        assert!(and_imm(W32, X0, X1, 0xffff_ffff).is_none() && and_imm(W32, X0, X1, 0xff_0000_00ff).is_none());
    }

    #[test]
    fn numbers_far_past_an_operand_are_refused_too() {
        for n in [i64::MIN, i64::MAX, 1 << 40, -(1 << 40), 1 << 32, (1 << 32) + 8] {
            assert!(b(n).is_none() && b_if(Cond::Eq, n).is_none() && tbz(X0, 3, n).is_none() && adr(X0, n).is_none());
            assert!(load(Load::U64, X0, Mem::Offset(X1.into(), n)).is_none() && store(Store::B8, X0, Mem::Post(X1.into(), n)).is_none());
            assert!(ldp(W64, X0, X0, Mem::Offset(X1.into(), n)).is_none() && add_imm(W64, X0, X1, n.cast_unsigned()).is_none());
        }
        for n in [64, 1 << 31, u32::MAX] {
            assert!(lsl(W64, X0, X1, n).is_none() && lsr(W64, X0, X1, n).is_none() && ror(W64, X0, X1, n).is_none());
            assert!(ubfx(W64, X0, X1, n, 1).is_none() && bfi(W64, X0, X1, 1, n).is_none() && tbz(X0, n, 0).is_none());
            assert!(add(W64, X0, X1, X1).shifted(Shift::Lsl, n).is_none() && ccmp_imm(W64, X0, n, 0, Cond::Eq).is_none());
            assert!(movz(W64, X0, 1, n).is_none() && add_extended(W64, X0, X1, X1, Extend::Uxtx, n).is_none());
        }
    }

    #[test]
    fn only_an_operation_on_registers_is_shifted_and_only_once() {
        let once = add(W64, X0, X1, X1).shifted(Shift::Lsl, 1).unwrap();
        let others = [once, mul(W64, X0, X1, X1), nop(), ret(), add_imm(W64, X0, X1, 1).unwrap()];
        let extended = add_extended(W64, X0, X1, X1, Extend::Uxtb, 0).unwrap();
        assert!(others.iter().chain([&extended]).all(|i| i.shifted(Shift::Lsl, 1).is_none()));
    }

    #[test]
    fn what_is_no_branch_is_neither_aimed_nor_inverted() {
        let branches = [b_if(Cond::Eq, 0), cbz(W64, X0, 0), cbnz(W32, X0, 0), tbz(X0, 40, 0), tbnz(X0, 3, 0)].map(Option::unwrap);
        for i in branches {
            let other = i.inverted().unwrap();
            assert!(other != i && other.inverted() == Some(i) && i.aimed(8).is_some() && !i.ends());
        }
        let (b, bl) = (b(0).unwrap(), bl(0).unwrap());
        assert!(b.inverted().is_none() && bl.inverted().is_none() && b.ends() && !bl.ends());
        assert!(br(X1).ends() && ret().ends() && brk(1).ends() && !blr(X1).ends() && !nop().ends());
        for i in [nop(), ret(), br(X0), add(W64, X0, X1, X1), brk(1), movz(W64, X0, 1, 0).unwrap()] {
            assert!(i.aimed(8).is_none() && i.inverted().is_none());
        }
    }
}
