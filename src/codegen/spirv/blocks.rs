//! A function's blocks, for the validator: which are reached through which, and whether every branch keeps to the
//! structure that SPIR-V asks for.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::{HashMap, HashSet};

use super::op::{Op, limit};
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

/// Where a block is.
#[derive(Clone, Copy, Debug)]
struct Place {
    region: Region,
    /// How many regions it is in.
    depth: usize,
    /// The block that opened the innermost loop it can leave. What is outside a `continuing` part can't be left from it.
    innermost_loop: Option<usize>,
    is_in_continuing: bool,
}

const OUTSIDE: Place = Place { region: Region::Function, depth: 0, innermost_loop: None, is_in_continuing: false };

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

/// The tree of dominators while it grows. Each block also has one that is further up, chosen by Myers' skew-binary
/// numbers, so that finding where two paths up meet takes steps in the logarithm of the depth.
struct Tree {
    up: Vec<usize>,
    jump: Vec<usize>,
    depth: Vec<usize>,
}

impl Tree {
    /// Adds the next block, below `up`.
    fn add(&mut self, up: usize) {
        let depth = |n: usize| at(&self.depth, n);
        let first = at(&self.jump, up);
        let second = at(&self.jump, first);
        let is_even = depth(up).saturating_sub(depth(first)) == depth(first).saturating_sub(depth(second));
        self.jump.push(if is_even { second } else { up });
        self.depth.push(depth(up).saturating_add(1));
        self.up.push(up);
    }

    fn meet(&self, mut a: usize, mut b: usize) -> usize {
        if at(&self.depth, a) < at(&self.depth, b) {
            std::mem::swap(&mut a, &mut b);
        }
        let level = at(&self.depth, b);
        while at(&self.depth, a) > level {
            let jump = at(&self.jump, a);
            a = if at(&self.depth, jump) >= level { jump } else { at(&self.up, a) };
        }
        // Equally deep, so what they jump to is too.
        while a != b {
            let (far, other) = (at(&self.jump, a), at(&self.jump, b));
            (a, b) = if far == other { (at(&self.up, a), at(&self.up, b)) } else { (far, other) };
        }
        a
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

    /// Each block's nearest dominator: the nearest one that all ways here share, which is where their paths up the tree of
    /// dominators meet. Blocks have to come after those that lead to them, but for the way back of a loop. That way never
    /// matters: `check_regions` takes it only from a block that the loop's start dominates. So one pass forward is enough.
    fn dominators(&self) -> Checked<Vec<usize>> {
        let mut tree = Tree { up: vec![0], jump: vec![0], depth: vec![0] };
        let mut found: Vec<Option<usize>> = vec![None; self.all.len()];
        for n in 0..self.all.len() {
            if n > 0 {
                let Some(up) = at(&found, n) else { return self.error(n, "a block that nothing before it leads to") };
                tree.add(up);
            }
            for to in self.leads_to(n).filter(|&to| to > n) {
                let shared = at(&found, to).map_or(n, |other| tree.meet(other, n));
                set(&mut found, to, Some(shared));
            }
        }
        Ok(tree.up)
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

    /// Where each block is. It follows from its dominator's place, which comes first.
    fn places(&self, above: &[usize]) -> Checked<Vec<Place>> {
        let mut named = HashSet::new();
        for n in 0..self.all.len() {
            for to in self.opens(n).into_iter().flat_map(|opens| [Some(opens.merge), opens.next]).flatten() {
                if !named.insert(to) || at(above, to) != n {
                    return self.error(n, "a merge block that isn't its own, or that something else leads to");
                }
            }
        }
        let mut places = vec![OUTSIDE];
        for (n, &up) in above.iter().enumerate().skip(1) {
            let around = places.get(up).copied().unwrap_or(OUTSIDE);
            let place = match self.opens(up) {
                Some(opens) if opens.merge != n => self.inside(around, up, opens.next == Some(n)),
                _ => around,
            };
            if place.depth > limit::REGION_DEPTH {
                return self.error(n, "more regions in each other than SPIR-V's limit");
            }
            places.push(place);
        }
        Ok(places)
    }

    /// The place in the region that block `opener` opens, which is itself at `around`.
    fn inside(&self, around: Place, opener: usize, is_continuing: bool) -> Place {
        let depth = around.depth.saturating_add(1);
        if is_continuing {
            return Place { region: Region::Continuing(opener), depth, innermost_loop: None, is_in_continuing: true };
        }
        let is_loop = self.opens(opener).is_some_and(|opens| opens.next.is_some());
        let innermost_loop = if is_loop { Some(opener) } else { around.innermost_loop };
        Place { region: Region::Body(opener), depth, innermost_loop, ..around }
    }

    /// Every branch stays in its region or leaves it in a way SPIR-V has: to its merge block, or to the merge or
    /// `continuing` block of the innermost loop. Every loop has one way back, from its `continuing` part.
    fn check_regions(&self, above: &[usize]) -> Checked {
        let places = self.places(above)?;
        let place_of = |n: usize| places.get(n).copied().unwrap_or(OUTSIDE);
        let mut turns = HashSet::new();
        for (n, block) in self.all.iter().enumerate() {
            let place = if block.opens.is_some() { self.inside(place_of(n), n, false) } else { place_of(n) };
            if block.next.is_empty() && place.is_in_continuing {
                return self.error(n, "a function left from a loop's continuing part");
            }
            let innermost_loop = place.innermost_loop.and_then(|opener| self.opens(opener));
            for &to in &block.next {
                let merges = matches!(place.region, Region::Body(opener) if self.opens(opener).is_some_and(|opens| opens.merge == to));
                let leaves = innermost_loop.is_some_and(|opens| opens.merge == to || opens.next == Some(to));
                let fits = if to <= n {
                    place.region == Region::Continuing(to) && turns.insert(to)
                } else {
                    place_of(to).region == place.region || merges || leaves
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
