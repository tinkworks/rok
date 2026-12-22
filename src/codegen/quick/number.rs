//! Arithmetic. A number is in all 64 bits of its register, widened by its sign, whatever its type. So one of up to 32 bits is
//! added or multiplied in 64 without loss, and fits its type if widening its lowest bits gives it back.
#![expect(clippy::many_single_char_names, reason = "operands have the names the architecture's manual gives them")]

use super::Emit;
use super::region::Test;
use super::words::Word;
use crate::check::{Scalar, ScalarKind, Ty};
use crate::codegen::arm64::asm::{Int, Operand as By, Trap};
use crate::codegen::arm64::encode::{
    Cond, Inst, Load, Shift, Store, W32, W64, add, and, asr, asrv, cmp, csel, cset, csneg, eor, lslv, lsr, lsrv, mov, msub, mul, mvn, neg,
    orr, sdiv, sub, subs, subs_imm, sxtb, sxth, sxtw, udiv, uxtb, uxth,
};
use crate::codegen::arm64::reg::{Reg, RegZr, X16, X17, ZR};
use crate::mir::{BinOp, CmpOp, Fit, InstId, Op, Operand, Overflow, Use};

/// The type of one word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Num {
    signed: bool,
    /// 1, 8, 16, 32 or 64.
    bits: u8,
}

impl Num {
    pub(super) const ADDRESS: Self = Self { signed: false, bits: 64 };

    pub(super) fn of(s: Scalar) -> Self {
        Self { signed: s.kind == ScalarKind::Signed, bits: u8::try_from(s.bits).unwrap_or(64) }
    }

    pub(super) fn bytes(self) -> u64 {
        u64::from(self.bits).div_ceil(8)
    }

    pub(super) fn is_signed(self) -> bool {
        self.signed
    }

    fn mask(self) -> u64 {
        u64::MAX >> (64 - self.bits)
    }

    /// The register of a number with these bits.
    pub(super) fn widen(self, bits: u64) -> u64 {
        let negative = self.signed && bits >> (self.bits - 1) & 1 == 1;
        if negative { bits | !self.mask() } else { bits & self.mask() }
    }

    /// The largest number, and the least as a register has it.
    fn ends(self) -> (u64, u64) {
        if self.signed { (self.mask() >> 1, !(self.mask() >> 1)) } else { (self.mask(), 0) }
    }

    pub(super) fn load(self) -> Load {
        match (self.bits, self.signed) {
            (..=8, false) => Load::U8,
            (..=8, true) => Load::I8To64,
            (16, false) => Load::U16,
            (16, true) => Load::I16To64,
            (32, false) => Load::U32,
            (32, true) => Load::I32To64,
            _ => Load::U64,
        }
    }

    pub(super) fn store(self) -> Store {
        match self.bits {
            ..=8 => Store::B8,
            16 => Store::B16,
            32 => Store::B32,
            _ => Store::B64,
        }
    }

    /// Widens the lowest bits of `n`.
    fn widened(self, d: Reg, n: Reg) -> Inst {
        match (self.bits, self.signed) {
            (..=8, false) => uxtb(d, n),
            (..=8, true) => sxtb(W64, d, n),
            (16, false) => uxth(d, n),
            (16, true) => sxth(W64, d, n),
            (32, false) => mov(W32, d, n),
            (32, true) => sxtw(d, n),
            _ => mov(W64, d, n),
        }
    }

    /// How the registers of two are compared and divided.
    fn int(self) -> Int {
        if self.signed { Int::I64 } else { Int::U64 }
    }

    /// Whether every number of this type is one of the other.
    fn within(self, other: Self) -> bool {
        match (self.signed, other.signed) {
            (true, false) => false,
            (false, true) => self.bits < other.bits,
            _ => self.bits <= other.bits,
        }
    }
}

impl Emit<'_, '_> {
    fn num(&self, ty: Ty) -> Num {
        if let super::Shape::One(n) = self.shape(ty) { n } else { Num::ADDRESS }
    }

    /// Stops the program with `trap` unless `n`, which has more bits than the type, is a number of the type; `d` is the
    /// number.
    fn narrow(&mut self, num: Num, d: Reg, n: Reg, overflow: Overflow, trap: Trap) {
        self.a.put(num.widened(d, n));
        if overflow == Overflow::Stops {
            self.a.put(cmp(W64, d, n));
            self.a.trap_if(Cond::Ne, trap);
        }
    }

    pub(super) fn binary(&mut self, id: InstId, op: BinOp, overflow: Overflow, ty: Ty, left: Operand, right: Operand) {
        let num = self.num(ty);
        let (mut x, mut y) = (self.take(left).first, self.take(right).first);
        let commutes = matches!(op, BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor);
        if commutes && matches!(x, Word::Number(_)) {
            std::mem::swap(&mut x, &mut y);
        }
        match op {
            BinOp::Shl | BinOp::Shr => self.shift(id, op, overflow, num, x, y),
            BinOp::Div | BinOp::Rem => self.divide(id, op, overflow, num, x, y),
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let (n, m) = (self.reg(x), self.by(y));
                let goal = self.goal(id);
                let d = goal.reg;
                match (op, m) {
                    (BinOp::And, By::Reg(m)) => self.a.put(and(W64, d, n, m)),
                    (BinOp::Or, By::Reg(m)) => self.a.put(orr(W64, d, n, m)),
                    (_, By::Reg(m)) => self.a.put(eor(W64, d, n, m)),
                    (BinOp::And, By::Imm(m)) => self.a.and_imm(W64, d, n, m),
                    (BinOp::Or, By::Imm(m)) => self.a.orr_imm(W64, d, n, m),
                    (_, By::Imm(m)) => self.a.eor_imm(W64, d, n, m),
                }
                self.reached(id, goal);
            }
            _ if num.bits == 64 => self.sum(id, op, overflow, num.int(), x, y),
            // The processor's own check of 32 bits. Unsigned, it leaves the rest of the register 0, as it has to be.
            BinOp::Add | BinOp::Sub if num.bits == 32 && overflow == Overflow::Stops => {
                let (n, m) = (self.reg(x), self.by(y));
                let goal = self.goal(id);
                let (d, int) = (goal.reg, if num.signed { Int::I32 } else { Int::U32 });
                if op == BinOp::Add {
                    self.a.add_checked(int, d, n, m);
                } else {
                    self.a.sub_checked(int, d, n, m);
                }
                if num.signed {
                    self.a.put(sxtw(d, d));
                }
                self.reached(id, goal);
            }
            _ => {
                let (n, m) = (self.reg(x), self.reg(y));
                let goal = self.goal(id);
                self.a.put(match op {
                    BinOp::Add => add(W64, X17, n, m),
                    BinOp::Sub => sub(W64, X17, n, m),
                    _ => mul(W64, X17, n, m),
                });
                self.narrow(num, goal.reg, X17, overflow, Trap::Overflow);
                self.reached(id, goal);
            }
        }
    }

    /// An addition, subtraction or multiplication of 64 bits.
    fn sum(&mut self, id: InstId, op: BinOp, overflow: Overflow, int: Int, x: Word, y: Word) {
        let n = self.reg(x);
        let m = if op == BinOp::Mul && overflow == Overflow::Wraps { By::Reg(self.reg(y)) } else { self.by(y) };
        let goal = self.goal(id);
        let d = goal.reg;
        match (op, overflow, m) {
            (BinOp::Add, Overflow::Stops, m) => self.a.add_checked(int, d, n, m),
            (BinOp::Sub, Overflow::Stops, m) => self.a.sub_checked(int, d, n, m),
            (_, Overflow::Stops, m) => self.a.mul_checked(int, d, n, m),
            (BinOp::Add, _, By::Imm(m)) => self.a.add_imm(W64, d, n, m.cast_signed()),
            (_, _, By::Imm(m)) => self.a.add_imm(W64, d, n, m.wrapping_neg().cast_signed()),
            (BinOp::Add, _, By::Reg(m)) => self.a.put(add(W64, d, n, m)),
            (BinOp::Sub, _, By::Reg(m)) => self.a.put(sub(W64, d, n, m)),
            (_, _, By::Reg(m)) => self.a.put(mul(W64, d, n, m)),
        }
        self.reached(id, goal);
    }

    /// By 2 to the `k`, without a division: that takes several times as long.
    fn divide_by_power(&mut self, id: InstId, op: BinOp, signed: bool, x: Word, k: u32) {
        let n = self.reg(x);
        let goal = self.goal(id);
        let d = goal.reg;
        let rest = (1 << k) - 1;
        match (op, signed) {
            (BinOp::Rem, false) => self.a.and_imm(W64, d, n, rest),
            (_, false) => self.a.put_fitting(lsr(W64, d, n, k)),
            (BinOp::Rem, true) => {
                // The remainder of the number or of its opposite, whichever isn't below 0, with the number's sign.
                self.a.put(subs(W64, X17, ZR, n));
                self.a.and_imm(W64, X17, X17, rest);
                self.a.and_imm(W64, d, n, rest);
                self.a.put(csneg(W64, d, d, X17, Cond::Mi));
            }
            (_, true) => {
                // A shift rounds down, so a number below 0 has 2^k - 1 added first.
                self.a.put_fitting(asr(W64, X17, n, 63));
                self.a.put_fitting(add(W64, X17, n, X17).shifted(Shift::Lsr, 64 - k));
                self.a.put_fitting(asr(W64, d, X17, k));
            }
        }
        self.reached(id, goal);
    }

    fn divide(&mut self, id: InstId, op: BinOp, overflow: Overflow, num: Num, x: Word, y: Word) {
        if let Word::Number(by @ 2..) = y
            && by.is_power_of_two()
            && !(num.signed && by >> 63 == 1)
        {
            return self.divide_by_power(id, op, num.signed, x, by.trailing_zeros());
        }
        let (n, m) = (self.reg(x), self.reg(y));
        // By a number that can't go wrong there is nothing to check.
        let fine = matches!(y, Word::Number(by) if by != 0 && (!num.signed || by != u64::MAX));
        let stops = overflow == Overflow::Stops && num.signed && !fine;
        let int = num.int();
        let goal = self.goal(id);
        let d = goal.reg;
        let quotient = |d: Reg| if num.signed { sdiv(W64, d, n, m) } else { udiv(W64, d, n, m) };
        match op {
            BinOp::Div if stops && num.bits == 64 => self.a.div_checked(int, d, n, m),
            BinOp::Rem if stops && num.bits == 64 => self.a.rem_checked(int, d, n, m),
            _ => {
                if !fine {
                    self.a.trap_if_zero(W64, m, Trap::DivideByZero);
                }
                if op == BinOp::Rem {
                    self.a.put(quotient(X17));
                    if stops {
                        self.narrow(num, X16, X17, overflow, Trap::DivideOverflow);
                    }
                    self.a.put(msub(W64, d, X17, m, n));
                } else if num.signed && !fine && num.bits < 64 {
                    self.a.put(quotient(X17));
                    self.narrow(num, d, X17, overflow, Trap::DivideOverflow);
                } else {
                    self.a.put(quotient(d));
                }
            }
        }
        self.reached(id, goal);
    }

    fn shift(&mut self, id: InstId, op: BinOp, overflow: Overflow, num: Num, x: Word, y: Word) {
        let bits = u64::from(num.bits);
        let n = self.reg(x);
        let kind = match (op, num.signed) {
            (BinOp::Shl, _) => Shift::Lsl,
            (_, true) => Shift::Asr,
            (_, false) => Shift::Lsr,
        };
        let y = match y {
            Word::Number(k) => {
                if overflow == Overflow::Stops && k >= bits {
                    self.a.trap(Trap::Shift);
                }
                By::Imm(k % bits)
            }
            y => {
                let m = self.reg(y);
                if overflow == Overflow::Stops {
                    // One below 0 is large here.
                    self.a.put_fitting(subs_imm(W64, ZR, m, bits));
                    self.a.trap_if(Cond::Hs, Trap::Shift);
                }
                By::Reg(m)
            }
        };
        let goal = self.goal(id);
        let d = goal.reg;
        match y {
            // In range, so this only shifts.
            By::Imm(_) => self.a.shift_checked(W64, kind, d, n, y),
            By::Reg(mut m) => {
                if overflow == Overflow::Wraps && bits < 64 {
                    self.a.and_imm(W64, X17, m, bits - 1);
                    m = X17;
                }
                self.a.put(match kind {
                    Shift::Lsl => lslv(W64, d, n, m),
                    Shift::Asr => asrv(W64, d, n, m),
                    _ => lsrv(W64, d, n, m),
                });
            }
        }
        if op == BinOp::Shl && bits < 64 {
            self.a.put(num.widened(d, d));
        }
        self.reached(id, goal);
    }

    pub(super) fn neg(&mut self, id: InstId, overflow: Overflow, ty: Ty, of: Operand) {
        let num = self.num(ty);
        let w = self.take(of).first;
        let n = self.reg(w);
        let goal = self.goal(id);
        let d = goal.reg;
        match (num.bits, overflow, num.signed) {
            (64, Overflow::Stops, true) => self.a.neg_checked(W64, d, n),
            (64, Overflow::Stops, false) => {
                // Only 0 has one.
                self.a.trap_if_nonzero(W64, n, Trap::Overflow);
                self.a.put(mov(W64, d, n));
            }
            (64, Overflow::Wraps, _) => self.a.put(neg(W64, d, n)),
            _ => {
                self.a.put(neg(W64, X17, n));
                self.narrow(num, d, X17, overflow, Trap::Overflow);
            }
        }
        self.reached(id, goal);
    }

    pub(super) fn not(&mut self, id: InstId, ty: Ty, of: Operand) {
        let num = self.num(ty);
        let w = self.take(of).first;
        let n = self.reg(w);
        if num.bits == 1 && self.test(id, Test::Zero(n)) {
            return;
        }
        let goal = self.goal(id);
        let d = goal.reg;
        if num.bits == 1 {
            self.a.eor_imm(W64, d, n, 1);
        } else {
            self.a.put(mvn(W64, d, n));
            if !num.signed && num.bits < 64 {
                self.a.put(num.widened(d, d));
            }
        }
        self.reached(id, goal);
    }

    pub(super) fn compare(&mut self, id: InstId, op: CmpOp, ty: Ty, left: Operand, right: Operand) {
        let num = self.num(ty);
        let (mut x, mut y, mut op) = (self.take(left).first, self.take(right).first, op);
        if matches!(x, Word::Number(_)) && !matches!(y, Word::Number(_)) {
            std::mem::swap(&mut x, &mut y);
            op = match op {
                CmpOp::Lt => CmpOp::Gt,
                CmpOp::Le => CmpOp::Ge,
                CmpOp::Gt => CmpOp::Lt,
                CmpOp::Ge => CmpOp::Le,
                same => same,
            };
        }
        let n = self.reg(x);
        if let Word::Number(0) = y {
            let test = match op {
                CmpOp::Eq => Some(Test::Zero(n)),
                CmpOp::Ne => Some(Test::NotZero(n)),
                _ => None,
            };
            if test.is_some_and(|t| self.test(id, t)) {
                return;
            }
        }
        let m = self.by(y);
        self.a.cmp(num.int(), n, m);
        let cond = match (op, num.signed) {
            (CmpOp::Eq, _) => Cond::Eq,
            (CmpOp::Ne, _) => Cond::Ne,
            (CmpOp::Lt, true) => Cond::Lt,
            (CmpOp::Lt, false) => Cond::Lo,
            (CmpOp::Le, true) => Cond::Le,
            (CmpOp::Le, false) => Cond::Ls,
            (CmpOp::Gt, true) => Cond::Gt,
            (CmpOp::Gt, false) => Cond::Hi,
            (CmpOp::Ge, true) => Cond::Ge,
            (CmpOp::Ge, false) => Cond::Hs,
        };
        if self.test(id, Test::Flags(cond)) {
            return;
        }
        // Nothing until then changes the flags.
        let goal = self.goal(id);
        self.a.put(cset(W64, goal.reg, cond));
        self.reached(id, goal);
    }

    /// If the next operation only branches on this value: does that, and says so.
    fn test(&mut self, id: InstId, test: Test) -> bool {
        let next = self.s.next;
        let Some(op) = self.body.insts.get(next).map(|i| i.op) else { return false };
        match op {
            Op::If { cond, .. } | Op::BreakUnless { cond, .. } if cond.get() == Use::Value(id) => {
                self.s.next += 1;
                self.branch(InstId(id.0 + 1), op, test);
                true
            }
            _ => false,
        }
    }

    pub(super) fn convert(&mut self, id: InstId, fit: Fit, ty: Ty, of: Operand) {
        let (from, to) = (self.num(self.ty_of(of)), self.num(ty));
        let w = self.take(of).first;
        if from.within(to) || (fit == Fit::Wraps && to.bits == 64) {
            // The register has it already.
            let w = if let Word::Number(_) = w { w } else { self.keep(w) };
            return self.give(id, w, None);
        }
        let n = self.reg(w);
        let below = |e: &mut Self| {
            // As a signed register, below 0: a negative number, or an unsigned one of 2^63 or more.
            e.a.cmp(Int::I64, n, By::Imm(0));
            e.a.trap_if(Cond::Lt, Trap::Convert);
        };
        if fit == Fit::Stops && from.signed != to.signed && from.bits == 64 {
            below(self);
        }
        let goal = self.goal(id);
        let d = goal.reg;
        match fit {
            Fit::Wraps => self.a.put(to.widened(d, n)),
            Fit::Stops if to.bits == 64 => {
                if from.bits < 64 {
                    below(self);
                }
                self.a.put(mov(W64, d, n));
            }
            Fit::Stops => {
                // Kept apart: `d` may be `n`.
                self.a.put(to.widened(X17, n));
                self.a.put(cmp(W64, X17, n));
                self.a.trap_if(Cond::Ne, Trap::Convert);
                self.a.put(mov(W64, d, X17));
            }
            Fit::Clamps => self.clamp(from, to, d, n),
        }
        self.reached(id, goal);
    }

    fn clamp(&mut self, from: Num, to: Num, d: Reg, n: Reg) {
        let (most, least) = to.ends();
        let mut now = n;
        // An unsigned type of 64 bits has no end that a signed number is above.
        if !(from.signed && !to.signed && to.bits == 64) {
            self.a.constant(X17, most);
            self.a.put(cmp(W64, now, X17));
            self.a.put(csel(W64, d, now, X17, if from.signed { Cond::Lt } else { Cond::Lo }));
            now = d;
        }
        if from.signed {
            let least: RegZr = if least == 0 {
                ZR
            } else {
                self.a.constant(X17, least);
                X17.into()
            };
            self.a.put(cmp(W64, now, least));
            self.a.put(csel(W64, d, now, least, Cond::Gt));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_widened_by_its_sign() {
        let num = |signed, bits| Num { signed, bits };
        assert_eq!(num(true, 8).widen(0x80), 0xffff_ffff_ffff_ff80);
        assert_eq!([num(false, 8).widen(0x80), num(true, 32).widen(5), num(false, 1).widen(1)], [0x80, 5, 1]);
        assert_eq!(num(true, 64).widen(u64::MAX), u64::MAX);
        assert_eq!(num(true, 16).ends(), (0x7fff, 0xffff_ffff_ffff_8000));
        assert_eq!(num(false, 64).ends(), (u64::MAX, 0));
        assert!(num(false, 8).within(num(true, 16)) && !num(false, 32).within(num(true, 32)) && !num(true, 8).within(num(false, 64)));
    }
}
