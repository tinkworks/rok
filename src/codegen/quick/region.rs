//! What branches: regions, and the ways out of them.

use super::convention::{self, EXIT};
use super::place::At;
use super::words::{Base, Pending, Region, Word};
use super::{Emit, Error};
use crate::check::Ty;
use crate::codegen::arm64::asm::{Int, Label, Operand as By};
use crate::codegen::arm64::encode::{Cond, Load, W64};
use crate::codegen::arm64::reg::{Reg, SP, X0, X1};
use crate::mir::{InstId, Op, Operand};

/// What a branch depends on.
#[derive(Clone, Copy, Debug)]
pub(super) enum Test {
    Always(bool),
    Flags(Cond),
    Zero(Reg),
    NotZero(Reg),
}

impl Emit<'_, '_> {
    /// Goes to the label if the test fails.
    fn unless(&mut self, test: Test, to: Label) {
        match test {
            Test::Always(true) => {}
            Test::Always(false) => self.a.b(to),
            Test::Flags(cond) => self.a.b_if(cond.inverted(), to),
            Test::Zero(r) => self.a.cbnz(W64, r, to),
            Test::NotZero(r) => self.a.cbz(W64, r, to),
        }
    }

    fn open(&mut self, opener: InstId, other: Label, end: Label) {
        let locals = self.s.locals.len();
        let waiting = self.waiting();
        self.s.regions.push(Region { opener, other, end, locals, waiting });
    }

    fn region(&mut self, of: InstId) -> Option<Region> {
        let r = self.s.regions.iter().rev().find(|r| r.opener == of).copied();
        if r.is_none() {
            self.fail(Error::Unsupported("MIR that isn't valid"));
        }
        r
    }

    /// An `If` or `BreakUnless` whose condition is known.
    pub(super) fn branch(&mut self, id: InstId, op: Op, test: Test) {
        if let Op::BreakUnless { of, .. } = op {
            if let Some(r) = self.region(of) {
                self.unless(test, r.end);
            }
            return;
        }
        self.spill_all(true);
        let (other, end) = (self.a.label(), self.a.label());
        self.unless(test, other);
        self.open(id, other, end);
    }

    pub(super) fn control(&mut self, id: InstId, op: Op) {
        match op {
            Op::If { cond, .. } | Op::BreakUnless { cond, .. } => {
                let test = match self.take(cond).first {
                    Word::Number(n) => Test::Always(n != 0),
                    w => Test::NotZero(self.reg(w)),
                };
                self.branch(id, op, test);
            }
            Op::Loop { .. } => {
                self.spill_all(true);
                let (start, end) = (self.a.label(), self.a.label());
                self.s.forget_known();
                self.a.bind(start);
                self.open(id, start, end);
            }
            Op::OnExit { exit, to, .. } => {
                let next = self.a.label();
                let last = self.s.pending.last().is_none_or(|p| p.exits == usize::from(exit));
                if !last {
                    self.a.cmp(Int::U64, EXIT, By::Imm(exit.into()));
                    self.a.b_if(Cond::Ne, next);
                }
                self.open(id, next, next);
                if let Some(to) = to {
                    self.live(to);
                    let from = self.s.pending.last().and_then(|p| p.result);
                    self.receive(to, from);
                }
            }
            Op::Else { of } => {
                self.s.forget_known();
                if let Some(r) = self.region(of) {
                    if self.reached_here(id) {
                        self.a.b(r.end);
                    }
                    self.close(r);
                    self.a.bind(r.other);
                }
            }
            Op::End { of } => self.end(id, of),
            Op::Break { of } => {
                if let Some(r) = self.region(of) {
                    self.a.b(r.end);
                }
            }
            Op::Continue { of } => {
                if let Some(r) = self.region(of) {
                    self.a.b(r.other);
                }
            }
            Op::Return { value } => {
                if let Some(value) = value {
                    self.result(value, self.body.ret);
                }
                if self.body.exits.len > 0 {
                    self.a.constant(EXIT, 0);
                }
                self.a.ret();
            }
            Op::Exit { exit, value } => {
                if let Some(value) = value {
                    self.result(value, self.body.exit_ty(self.body.exits, exit).unwrap_or(Ty::ERROR));
                }
                self.a.constant(EXIT, exit.into());
                self.a.ret();
            }
            _ => self.fail(Error::Unsupported("MIR that isn't valid")),
        }
    }

    /// Whether the operation before this one goes on to it.
    fn reached_here(&self, id: InstId) -> bool {
        let before = id.index().checked_sub(1).and_then(|i| self.body.insts.get(i));
        !before.is_some_and(|i| matches!(i.op, Op::Break { .. } | Op::Continue { .. } | Op::Return { .. } | Op::Exit { .. }))
    }

    fn end(&mut self, id: InstId, of: InstId) {
        let Some(r) = self.region(of) else { return };
        self.s.forget_known();
        self.s.regions.pop();
        match self.body.insts[of.index()].op {
            Op::Loop { .. } => {
                if self.reached_here(id) {
                    self.a.b(r.other);
                }
                self.a.bind(r.end);
            }
            Op::If { other, end, .. } => {
                if other == end {
                    self.a.bind(r.other);
                }
                self.a.bind(r.end);
            }
            Op::OnExit { exit, .. } => {
                self.a.bind(r.other);
                if let Some(p) = self.s.pending.last().copied().filter(|p| p.exits == usize::from(exit)) {
                    self.s.pending.pop();
                    self.close(r);
                    self.returned(p);
                    return;
                }
            }
            _ => {}
        }
        self.close(r);
    }

    /// Ends what a region began and didn't.
    fn close(&mut self, r: Region) {
        self.end_locals(r.locals);
        self.forget(r.waiting);
    }

    /// The call returned, after the regions of all its exits.
    fn returned(&mut self, p: Pending) {
        self.a.bind(p.returned);
        self.results(p.call, p.result);
    }

    /// Puts what the function returns, or what an exit carries, where its caller looks for it.
    fn result(&mut self, value: Operand, ty: Ty) {
        let size = self.size(ty);
        let Some(from) = self.whole(value) else {
            let v = self.take(value);
            return self.put_both((X0, X1), v);
        };
        let from = self.home(from);
        match self.s.result {
            Some(slot) if convention::in_memory(size) => {
                let r = self.temp();
                self.a.load(Load::U64, r, SP, slot.offset());
                self.move_bytes(At { base: Base::In(r), offset: 0 }, from, size);
            }
            _ => self.words_in((X0, X1), from, size),
        }
    }

    /// Up to two words of a struct, which has room to its next whole word.
    pub(super) fn words_in(&mut self, (r, s): (Reg, Reg), from: At, size: u64) {
        match size {
            0 => {}
            1..=8 => self.a.load(Load::U64, r, from.base, from.offset),
            _ => self.load_pair(r, s, from),
        }
    }
}
