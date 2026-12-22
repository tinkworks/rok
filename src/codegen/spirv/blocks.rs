//! A function's blocks, for the validator: which are reached through which, and whether every branch keeps to the
//! structure that SPIR-V asks for.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::{HashMap, HashSet};

use super::op::Op;
use super::read::{Instruction, Invalid};
use super::validate::Checked;

/// The region a block is in: what its innermost merge instruction opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    Function,
    /// What the block with this number opened.
    Body(usize),
    /// The `continuing` part of the loop which that block opened.
    Continuing(usize),
}

/// What a merge instruction names.
#[derive(Clone, Copy, Debug)]
struct Opens {
    merge: usize,
    /// A loop's `continuing` block.
    next: Option<usize>,
}

struct Block<'i, 'w> {
    code: &'i [Instruction<'w>],
    /// Where its last instruction goes.
    next: Vec<usize>,
    opens: Option<Opens>,
}

impl Block<'_, '_> {
    /// The blocks it leads to by SPIR-V's structural rules: those its merge instruction names count too.
    fn leads_to(&self) -> impl Iterator<Item = usize> + '_ {
        let named = self.opens.into_iter().flat_map(|opens| [Some(opens.merge), opens.next]).flatten();
        self.next.iter().copied().chain(named)
    }
}

pub(super) struct Blocks<'i, 'w> {
    all: Vec<Block<'i, 'w>>,
    by_label: HashMap<u32, usize>,
    /// For each block, the numbers that the blocks it dominates have in a walk of the tree of dominators.
    spans: Vec<(usize, usize)>,
}

fn at<T: Copy + Default>(all: &[T], n: usize) -> T {
    all.get(n).copied().unwrap_or_default()
}

fn set<T>(all: &mut [T], n: usize, to: T) {
    if let Some(slot) = all.get_mut(n) {
        *slot = to;
    }
}

impl<'i, 'w> Blocks<'i, 'w> {
    /// The blocks of `body`. Block 0 is the first.
    pub(super) fn new(head: &Instruction<'_>, body: &'i [Instruction<'w>]) -> Checked<Self> {
        let mut parts = Vec::new();
        let mut rest = body;
        while let Some(first) = rest.first() {
            let end = rest.iter().position(|i| i.op.ends_block()).and_then(|end| rest.split_at_checked(end.checked_add(1)?));
            let Some((block, after)) = end else { return first.error("a block that doesn't end") };
            if first.op != Op::Label || block.iter().skip(1).any(|i| i.op == Op::Label) {
                return first.error("a block that doesn't start with its label, or another inside it");
            }
            parts.push(block);
            rest = after;
        }
        if parts.is_empty() {
            return head.error("a function without code");
        }
        let labels = parts.iter().enumerate().filter_map(|(n, block)| Some((block.first()?.result()?, n)));
        let mut blocks = Self { all: Vec::new(), by_label: labels.collect(), spans: Vec::new() };
        for code in parts {
            let block = blocks.block(code)?;
            blocks.all.push(block);
        }
        let above = blocks.dominators()?;
        blocks.check_regions(&above)?;
        blocks.number(&above);
        Ok(blocks)
    }

    pub(super) fn code(&self) -> impl Iterator<Item = &'i [Instruction<'w>]> + '_ {
        self.all.iter().map(|block| block.code)
    }

    /// Whether `label` is one of these blocks.
    pub(super) fn has(&self, label: u32) -> bool {
        self.by_label.contains_key(&label)
    }

    /// Whether every way to block `b` goes through block `a`.
    pub(super) fn dominates(&self, a: usize, b: usize) -> bool {
        match (self.spans.get(a), self.spans.get(b)) {
            (Some(a), Some(b)) => a.0 <= b.0 && b.0 < a.1,
            _ => false,
        }
    }

    fn block(&self, code: &'i [Instruction<'w>]) -> Checked<Block<'i, 'w>> {
        // Nothing may go back to the first block.
        let find = |i: &Instruction<'_>, label: u32| match self.by_label.get(&label) {
            Some(&n) if n != 0 => Ok(n),
            _ => i.error("a branch to no block, or to the first"),
        };
        let mut block = Block { code, next: Vec::new(), opens: None };
        let Some((last, before)) = code.split_last() else { return Ok(block) };
        match last.op {
            Op::Branch => block.next.push(find(last, last.word(0))?),
            Op::BranchConditional => block.next.extend([find(last, last.word(1))?, find(last, last.word(2))?]),
            _ => {}
        }
        for (n, i) in before.iter().enumerate() {
            let fits = match i.op {
                Op::LoopMerge => last.op == Op::Branch,
                Op::SelectionMerge => last.op == Op::BranchConditional,
                _ => continue,
            };
            if !fits || n.checked_add(1) != Some(before.len()) {
                return i.error("a merge that isn't just before its branch");
            }
            let next = if i.op == Op::LoopMerge { Some(find(i, i.word(1))?) } else { None };
            block.opens = Some(Opens { merge: find(i, i.word(0))?, next });
        }
        if last.op == Op::BranchConditional && block.opens.is_none() {
            return last.error("a condition without a merge");
        }
        Ok(block)
    }

    fn error<T>(&self, n: usize, what: &'static str) -> Checked<T> {
        self.all.get(n).and_then(|block| block.code.first()).map_or(Err(Invalid { word: 0, what }), |i| i.error(what))
    }

    fn leads_to(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.all.get(n).into_iter().flat_map(Block::leads_to)
    }

    /// The blocks in the order that a walk from the first leaves them.
    fn walk(&self) -> Checked<Vec<usize>> {
        let mut order = Vec::new();
        let mut seen = vec![false; self.all.len()];
        set(&mut seen, 0, true);
        let mut open = vec![(0, self.leads_to(0).collect::<Vec<_>>())];
        while let Some((n, left)) = open.last_mut() {
            if let Some(to) = left.pop() {
                if !at(&seen, to) {
                    set(&mut seen, to, true);
                    open.push((to, self.leads_to(to).collect()));
                }
            } else {
                order.push(*n);
                open.pop();
            }
        }
        match seen.iter().position(|seen| !seen) {
            Some(n) => self.error(n, "a block that nothing leads to"),
            None => Ok(order),
        }
    }

    /// Each block's nearest dominator, by Cooper, Harvey and Kennedy's algorithm: the nearest one that all ways here
    /// share, again until nothing changes. A block has to come after its dominator.
    fn dominators(&self) -> Checked<Vec<usize>> {
        let order = self.walk()?;
        let mut rank = vec![0; self.all.len()];
        for (place, &n) in order.iter().enumerate() {
            set(&mut rank, n, place);
        }
        let mut from = vec![Vec::new(); self.all.len()];
        for n in 0..self.all.len() {
            for to in self.leads_to(n) {
                if let Some(slot) = from.get_mut(to) {
                    slot.push(n);
                }
            }
        }
        let mut above: Vec<Option<usize>> = vec![None; self.all.len()];
        set(&mut above, 0, Some(0));
        let mut changes = true;
        while changes {
            changes = false;
            for &n in order.iter().rev().skip(1) {
                let known = from.get(n).into_iter().flatten().copied().filter(|&n| at(&above, n).is_some());
                let shared = known.reduce(|mut a, mut b| {
                    while a != b {
                        let lower = if at(&rank, a) < at(&rank, b) { &mut a } else { &mut b };
                        *lower = at(&above, *lower).unwrap_or_default();
                    }
                    a
                });
                if at(&above, n) != shared {
                    set(&mut above, n, shared);
                    changes = true;
                }
            }
        }
        let above: Vec<_> = above.into_iter().map(Option::unwrap_or_default).collect();
        match above.iter().enumerate().skip(1).find(|(n, above)| *above >= n) {
            Some((n, _)) => self.error(n, "a block before the one that leads to it"),
            None => Ok(above),
        }
    }

    /// Numbers the tree of dominators, so that `dominates` is two comparisons.
    fn number(&mut self, above: &[usize]) {
        let mut sizes = vec![1usize; above.len()];
        for (n, &up) in above.iter().enumerate().skip(1).rev() {
            let size = at(&sizes, up).saturating_add(at(&sizes, n));
            set(&mut sizes, up, size);
        }
        // Where the next block below each block starts.
        let mut free = vec![1usize; above.len()];
        self.spans = vec![(0, above.len())];
        for (n, &up) in above.iter().enumerate().skip(1) {
            let start = at(&free, up);
            let end = start.saturating_add(at(&sizes, n));
            set(&mut free, up, end);
            set(&mut free, n, start.saturating_add(1));
            self.spans.push((start, end));
        }
    }

    fn opens(&self, n: usize) -> Option<Opens> {
        self.all.get(n).and_then(|block| block.opens)
    }

    /// The region each block is in. It follows from its dominator's, which comes first.
    fn regions(&self, above: &[usize]) -> Checked<Vec<Region>> {
        let mut named = HashSet::new();
        for n in 0..self.all.len() {
            for to in self.opens(n).into_iter().flat_map(|opens| [Some(opens.merge), opens.next]).flatten() {
                if !named.insert(to) || at(above, to) != n {
                    return self.error(n, "a merge block that isn't its own, or that something else leads to");
                }
            }
        }
        let mut regions = vec![Region::Function];
        for (n, &up) in above.iter().enumerate().skip(1) {
            let around = regions.get(up).copied().unwrap_or(Region::Function);
            regions.push(match self.opens(up) {
                Some(opens) if opens.merge == n => around,
                Some(opens) if opens.next == Some(n) => Region::Continuing(up),
                Some(_) => Region::Body(up),
                None => around,
            });
        }
        Ok(regions)
    }

    /// Every branch stays in its region or leaves it in a way SPIR-V has: to its merge block, or to the merge or
    /// `continuing` block of the innermost loop. Every loop has one way back, from its `continuing` part.
    fn check_regions(&self, above: &[usize]) -> Checked {
        let regions = self.regions(above)?;
        let region_of = |n: usize| regions.get(n).copied().unwrap_or(Region::Function);
        let mut turns = HashSet::new();
        for (n, block) in self.all.iter().enumerate() {
            let region = if block.opens.is_some() { Region::Body(n) } else { region_of(n) };
            // The regions around it, from the inside. Nothing leaves a `continuing` part, so the search ends there.
            let mut outer = region;
            let mut innermost_loop = None;
            while let Region::Body(opener) = outer {
                innermost_loop = innermost_loop.or(self.opens(opener).filter(|opens| opens.next.is_some()));
                outer = region_of(opener);
            }
            if block.next.is_empty() && outer != Region::Function {
                return self.error(n, "a function left from a loop's continuing part");
            }
            for &to in &block.next {
                let merges = matches!(region, Region::Body(opener) if self.opens(opener).is_some_and(|opens| opens.merge == to));
                let leaves = innermost_loop.is_some_and(|opens| opens.merge == to || opens.next == Some(to));
                let fits = if to <= n {
                    region == Region::Continuing(to) && turns.insert(to)
                } else {
                    region_of(to) == region || merges || leaves
                };
                if !fits {
                    return self.error(n, "a branch that leaves its region in a way SPIR-V doesn't have");
                }
            }
        }
        match (0..self.all.len()).find(|n| self.opens(*n).is_some_and(|opens| opens.next.is_some()) && !turns.contains(n)) {
            Some(n) => self.error(n, "a loop without a way back"),
            None => Ok(()),
        }
    }
}
