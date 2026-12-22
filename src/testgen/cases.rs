//! Programs with enums, `when` and `if let`, which only the syntax tests and the formatter's read so far.

use super::{Gen, Rng, damage};
use crate::syntax::{Kind, NodeId, Tree};

/// As [`program`](super::program), with enums and `when`s in it.
pub(crate) fn cases(seed: u64, wide: bool) -> String {
    let mut g = Gen { rng: Rng(seed), out: String::new(), strings: Vec::new(), wide, cases: true, by_line: false };
    g.file();
    g.out
}

/// As [`damaged`](super::damaged), from such a program.
pub(crate) fn damaged_cases(seed: u64, rng: &mut Rng) -> String {
    damage(cases(seed, false), rng)
}

impl Gen {
    /// What `f` writes between two brackets, in which a line break ends no arm.
    pub(super) fn within(&mut self, open: &str, close: &str, f: impl FnOnce(&mut Self)) {
        let outer = std::mem::replace(&mut self.by_line, false);
        self.tok(open);
        f(self);
        self.by_line = outer;
        self.tok(close);
    }

    fn case_name(&mut self) {
        let n = self.rng.pick(&["Cash", "Card", "A", "NotFound", "X_1", "BadLine"]);
        self.out.push_str(n);
        let long = if self.wide { self.rng.pick(&["WithANameLongEnough", "AndLongerStill", ""]) } else { "" };
        self.tok(long);
    }

    pub(super) fn enum_item(&mut self) {
        self.tok("enum");
        self.name();
        self.within("{", "}", |g| {
            g.commas(5, |g| {
                g.case_name();
                if g.rng.chance(50) {
                    g.within("(", ")", |g| {
                        g.commas(3, |g| {
                            g.name();
                            g.tok(":");
                            g.ty(2);
                        });
                    });
                }
            });
        });
    }

    fn pattern(&mut self, depth: usize) {
        match self.rng.below(if depth == 0 { 3 } else { 6 }) {
            0 => {
                let lit = self.rng.pick(&["0", "7", "- 1", "true", "false", "none"]);
                self.tok(lit);
            }
            1 => self.tok("_"),
            2 => self.name(),
            3 => self.within("(", ")", |g| g.patterns(depth.saturating_sub(1))),
            _ => {
                for _ in 0..self.rng.below(3) {
                    self.name();
                    self.tok(".");
                }
                self.case_name();
                if self.rng.chance(60) {
                    self.within("(", ")", |g| g.commas(3, |g| g.patterns(depth.saturating_sub(1))));
                }
            }
        }
    }

    fn patterns(&mut self, depth: usize) {
        self.pattern(depth);
        let many = if self.wide && self.rng.chance(20) { 12 } else { 2 };
        for _ in 0..self.rng.below(many) {
            self.may_break();
            self.tok("|");
            self.pattern(depth);
        }
    }

    /// A line break in an arm, before a token that goes on with it.
    pub(super) fn may_break(&mut self) {
        if self.by_line && self.rng.chance(20) {
            let gap = self.rng.pick(&["\n", "\n    ", "// c\n", "\r\n", "\n// own\n"]);
            self.out.push_str(gap);
        }
    }

    /// `when x { … }` or `when { … }`.
    pub(super) fn when(&mut self, depth: usize) {
        self.tok("when");
        let value = self.rng.chance(60);
        if value {
            let at = self.out.len();
            self.expr(depth, false);
            // A `{` would begin the arms.
            if self.out[at..].starts_with('{') {
                self.out.insert_str(at, "( ");
                self.tok(")");
            }
        }
        self.within("{", "}", |g| {
            g.by_line = true;
            for _ in 0..g.rng.below(5) {
                let at = g.out.len();
                if value {
                    g.patterns(2);
                    // Alone it is an error, and so is a `-` that begins a line.
                    if g.out[at..].starts_with(['_', '-']) {
                        g.out.insert_str(at, "( ");
                        g.tok(")");
                    }
                    if g.rng.chance(30) {
                        g.may_break();
                        g.tok("if");
                        g.arm_condition(depth);
                    }
                } else {
                    g.arm_condition(depth);
                }
                g.arm_value(depth);
                let gap = g.rng.pick(&["\n", "\n\n\n  ", "// c\n", "\r\n\t", "\n// own\n", "\n/* label */ "]);
                g.out.push_str(gap);
            }
            if !value || g.rng.chance(50) {
                g.tok("else");
                g.arm_value(depth);
            }
        });
    }

    fn arm_value(&mut self, depth: usize) {
        self.may_break();
        self.tok("->");
        if self.rng.chance(20) {
            let gap = self.rng.pick(&["\n", "// c\n"]);
            self.out.push_str(gap);
        }
        self.expr(depth, true);
    }

    /// An assignment ends the condition, and a `return` would take what follows as its value.
    fn arm_condition(&mut self, depth: usize) {
        let at = self.out.len();
        self.expr(depth, true);
        let text = &self.out[at..];
        let assigns = ["= ", "=\t", "=\n", "=\r"].iter().any(|e| text.contains(e));
        if assigns || text.starts_with(['-', '*', '&', '|']) || text.contains("break") || text.contains("return") {
            self.out.insert_str(at, "( ");
            self.tok(")");
        }
    }
}

/// What may stand before a token, in the space between it and the one before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Gap {
    Any,
    /// It begins an arm.
    Line,
    /// In an arm and in no bracket: a line break before it would end the arm.
    NoLine,
}

/// The gap before each token of a text without errors, but for a break that is there already and may stay.
pub(crate) fn gaps(text: &str, tree: &Tree) -> Vec<Gap> {
    let ts = tree.tokens();
    let mut out = vec![Gap::Any; ts.len()];
    let nodes = || (0..=tree.root().0).map(NodeId);
    let mut lists = vec![false; ts.len()];
    for n in nodes() {
        let (start, _) = tree.token_range(n);
        match tree.kind(n) {
            Kind::ArmList => lists[start] = true,
            // The first one and an `else` may be on the line of what is before them.
            Kind::Arm if ts.kind(start) != Kind::ElseKw && ts.kind(start.saturating_sub(1)) != Kind::LBrace => out[start] = Gap::Line,
            _ => {}
        }
    }
    let mut open = Vec::new();
    for t in 0..ts.len() {
        let k = ts.kind(t);
        if matches!(k, Kind::RBrace | Kind::RBracket | Kind::RParen) {
            open.pop();
        }
        let after = t.checked_sub(1).map(|p| ts.kind(p));
        let goes_on = matches!(k, Kind::Amp | Kind::AmpAmp | Kind::Minus | Kind::Pipe | Kind::PipePipe | Kind::Star);
        let leaves = matches!(after, Some(Kind::BreakKw | Kind::ReturnKw)) && !goes_on;
        if open.last() == Some(&true) && out[t] == Gap::Any && (leaves || matches!(k, Kind::LBrace | Kind::LBracket | Kind::LParen)) {
            let gap = ts.trivia_before(t);
            if !text[gap.start as usize..gap.end as usize].contains('\n') {
                out[t] = Gap::NoLine;
            }
        }
        if matches!(k, Kind::LBrace | Kind::LBracket | Kind::LParen) {
            open.push(lists[t]);
        }
    }
    out
}
