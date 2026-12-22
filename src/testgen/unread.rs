//! Functions with variables that nothing reads, in whose values anything can happen: they print, write through
//! references, leave loops and the function, and have such variables of their own.

use super::Rng;

#[derive(Clone, Copy, PartialEq, Eq)]
enum T {
    Int,
    Array,
    Struct,
    Ref,
}

struct Gen {
    rng: Rng,
    vars: Vec<(String, T)>,
    next: usize,
    /// How many loops are around it that a `break` can leave.
    loops: usize,
    /// How much more may be written.
    room: usize,
}

impl Gen {
    fn var(&mut self, t: T) -> Option<String> {
        let all: Vec<&String> = self.vars.iter().filter(|v| v.1 == t).map(|v| &v.0).collect();
        if all.is_empty() { None } else { Some(all[self.rng.below(all.len())].clone()) }
    }

    /// An integer variable, or a part of another.
    fn place(&mut self) -> String {
        let t = [T::Int, T::Int, T::Array, T::Struct, T::Ref][self.rng.below(5)];
        match (t, self.var(t)) {
            (T::Array, Some(v)) => format!("{v}[{}]", self.rng.below(2)),
            (T::Struct, Some(v)) => format!("{v}.{}", self.rng.pick(&["a", "b"])),
            (T::Ref, Some(v)) => format!("*{v}"),
            (T::Int, Some(v)) => v,
            _ => "k".into(),
        }
    }

    /// Texts, each `I` in which is an integer, `P` a place, `B` a condition and `T` statements of their own.
    fn fill(&mut self, depth: usize, text: &str) -> String {
        let mut out = String::new();
        for c in text.chars() {
            match c {
                'I' => out += &self.int(depth),
                'P' => out += &self.place(),
                'B' => out += &self.condition(depth),
                'T' => out += &self.scoped(depth),
                c => out.push(c),
            }
        }
        out
    }

    fn int(&mut self, depth: usize) -> String {
        if depth == 0 || self.room == 0 || self.rng.chance(30) {
            return if self.rng.chance(60) { self.place() } else { self.rng.pick(&["1", "2", "3"]).into() };
        }
        self.room -= 1;
        let d = depth - 1;
        match self.rng.below(17) {
            0 | 1 => self.fill(d, "(I + I)"),
            2 => self.fill(d, "(I * 2 - I)"),
            3 => self.fill(d, "(I / I)"),
            4 => self.fill(d, "p(I)"),
            5 => self.fill(d, "set(&mut P, I)"),
            6 => self.fill(d, "[I, I][I & 1]"),
            7 => self.fill(d, "i64(u64(I))"),
            8 => self.fill(d, "[I, 2].len()"),
            9 => self.fill(d, "(S { b: I, a: I }).copy().a"),
            10 => self.fill(d, "(P).copy()"),
            11 => self.fill(d, "(if B { I } else { I })"),
            12 => {
                let loops = std::mem::replace(&mut self.loops, 1);
                let text = self.valued("(loop { ", d, "break ", "; })");
                self.loops = loops;
                // A `break` in there has no value: it isn't that loop's.
                text.replace("break; ", "break 0; ")
            }
            // What may stop it, now and then.
            13 => {
                let text = self.rng.pick(&[
                    "[I, 2][I]",
                    "(I << I)",
                    "(-I)",
                    "(I * 4611686018427387904)",
                    "(7 / 2 + [1, 2][1])",
                    "alloc_array(I).len()",
                ]);
                self.fill(d, text)
            }
            _ => self.valued("({ ", d, "", " })"),
        }
    }

    /// Statements and then a value, which can use their variables.
    fn valued(&mut self, before: &str, depth: usize, word: &str, after: &str) -> String {
        let vars = self.vars.len();
        let mut out = before.to_string();
        for _ in 0..self.rng.below(3) {
            out += &self.statement(depth);
        }
        out = out + word + &self.int(depth) + after;
        self.vars.truncate(vars);
        out
    }

    /// What a variable is given: often a block that does one more thing and little else, so that nothing hides it.
    fn value(&mut self, depth: usize) -> String {
        if depth == 0 || self.rng.chance(50) {
            return self.int(depth);
        }
        let vars = self.vars.len();
        let one = match self.rng.below(9) {
            0 => "if B { return I; } ".to_string(),
            1 if self.loops > 0 => "if B { break; } ".to_string(),
            2 if self.loops > 0 => "if B { continue; } ".to_string(),
            3 => self.var(T::Ref).map_or_else(String::new, |r| format!("*{r} = I; ")),
            4 => "print_i64(I); ".to_string(),
            _ => {
                let name = format!("v{}", self.next);
                self.next += 1;
                format!("let {name} = P + P; ")
            }
        };
        let out = self.fill(0, &format!("({{ {one}I }})"));
        self.vars.truncate(vars);
        out
    }

    fn condition(&mut self, depth: usize) -> String {
        let text = self.rng.pick(&["(I > I)", "(I == I)", "(I < 2)", "(I > 1 && I < 3)", "true"]);
        self.fill(depth.saturating_sub(1), text)
    }

    fn scoped(&mut self, depth: usize) -> String {
        let vars = self.vars.len();
        let out = (0..self.rng.below(3)).map(|_| self.statement(depth)).collect();
        self.vars.truncate(vars);
        out
    }

    fn statement(&mut self, depth: usize) -> String {
        if self.room == 0 {
            return String::new();
        }
        self.room -= 1;
        let d = depth.saturating_sub(1);
        match self.rng.below(if depth == 0 { 7 } else { 14 }) {
            0..=3 => {
                let (t, text) = [
                    (T::Int, "I"),
                    (T::Int, "I"),
                    (T::Int, "I"),
                    (T::Array, "[I, I]"),
                    (T::Struct, "S { a: I, b: I }"),
                    (T::Ref, "&mut P"),
                ][self.rng.below(6)];
                let value = if t == T::Int { self.value(depth) } else { self.fill(d, text) };
                let name = format!("v{}", self.next);
                self.next += 1;
                let typed = if t == T::Int && self.rng.chance(20) { ": i64" } else { "" };
                let out = format!("let mut {name}{typed} = {value}; ");
                self.vars.push((name, t));
                out
            }
            4 | 5 => format!("{} = {}; ", self.place(), self.value(depth)),
            6 => self.fill(d, "P += I; "),
            7 => self.fill(d, "print_i64(I); "),
            8 => self.fill(d, "if B { T} else { T} "),
            9 => self.fill(d, "if B { return I; } "),
            10 if self.loops > 0 => {
                let word = self.rng.pick(&["if B { break; } ", "if B { T break; } "]);
                self.fill(d, word)
            }
            11 | 12 => self.turns(d),
            _ => self.fill(d, "let _ = I; "),
        }
    }

    /// A `while` that ends, and prints after what may leave it.
    fn turns(&mut self, depth: usize) -> String {
        let name = format!("c{}", self.next);
        self.next += 1;
        let loops = std::mem::replace(&mut self.loops, 1);
        let vars = self.vars.len();
        let body: String = (0..=self.rng.below(3)).map(|_| self.statement(depth)).collect();
        self.vars.truncate(vars);
        self.loops = loops;
        // These are its own, and not a `loop`'s around it, whose have a value.
        let body = body.replace("break; ", "break ; ");
        format!("let mut {name} = 0; while {name} < 3 {{ {name} += 1; {body}print_i64({name}); }} ")
    }
}

/// A program whose `f` may have variables that nothing reads, and no other error.
pub(crate) fn unread(seed: u64) -> String {
    let mut g = Gen { rng: Rng(seed), vars: ["n", "k"].map(|n| (n.to_string(), T::Int)).to_vec(), next: 0, loops: 0, room: 40 };
    let body: String = (0..2 + g.rng.below(4)).map(|i| if i == 1 { g.turns(2) } else { g.statement(3) }).collect();
    let value = g.int(1);
    format!(
        "struct S {{ a: i64, b: i64 }}
fn p(x: i64) -> i64 {{ print_i64(x); x }}
fn set(r: &mut i64, x: i64) -> i64 {{ *r = x; x }}
fn f(mut n: i64, mut k: i64) -> i64 {{ {body}{value} }}
fn main() {{ print_i64(f(3, 1)); print_i64(f(0, 2)); print_i64(f(5, 0)); }}
"
    )
}
