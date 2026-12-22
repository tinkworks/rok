//! Random programs that type check and do all that a borrow checker looks at: right ones and wrong ones.

use crate::testgen::Rng;

/// What every program has. A `Big` takes 72 bytes, so it is moved.
pub(crate) const COMMON: &str = "\
struct P { a: i64, b: i64, c: [i64; 2] }
struct Big { h: i64, rest: [i64; 8] }
struct Both { o: Big, n: i64 }
fn put(x: &mut i64, v: i64) { *x = v; }
fn get(x: &i64) -> i64 { *x }
fn two(x: &mut i64, y: &mut i64) { let t = *x; *x = *y; *y = t; }
fn mix(x: &mut i64, y: &i64) { *x += *y; *x += *y; }
fn field(p: &mut P) -> &mut i64 { &mut p.b }
fn part(p: &P) -> &i64 { &p.c[1] }
fn first(p: &mut P, x: &i64) -> &i64 { if *x > p.a { x } else { &p.a } }
fn larger(x: &mut i64, y: &mut i64) -> &mut i64 { if *x > *y { x } else { y } }
fn whole(p: &mut P) -> &mut P { p }
fn eat(o: Big) -> i64 { o.h }
fn look(o: &Big) -> i64 { o.h }
fn big(h: i64) -> Big { Big { h: h, rest: [0; 8] } }
fn bump(x: &mut i64, v: i64) -> i64 { *x += v; if *x > 9 { *x = 0; } *x }
fn after(v: i64, x: &mut i64, w: i64) -> i64 { *x = w; v }
fn pair(x: &mut i64, v: i64, y: &mut i64, w: i64) -> i64 { *x = v; *y += w; if *y > 9 { *y = 1; } *x }
fn keep(x: &mut i64, y: &i64, v: i64) -> i64 { *x = v; *y }
fn fill(xs: &mut [i64], n: i64, v: i64) -> i64 { if n < xs.len() { xs[1] = v; } xs[0] + n }
fn all(p: &mut P, q: P, v: i64) -> i64 { p.a = v; p.c[1] = q.c[0]; q.a + q.b }
";

/// A function to run after [`written`]'s, for what can't be given a reference from outside.
pub(crate) const START: &str = "\
fn show(p: &P, x: i64) { print_i64(p.a); print_i64(p.b); print_i64(p.c[0]); print_i64(p.c[1]); print_i64(x); }
fn start(c0: bool, c1: bool, c2: bool, n: i64) -> i64 {
    let p = P { a: n, b: 1, c: [2, n] };
    let mut q = P { a: 1, b: n, c: [0, 3] };
    let mut r = n;
    let s = 2;
    print_i64(*g(c0, c1, c2, n, p, &mut q, &mut r, &s));
    show(&q, r);
    f(c2, c0, c1, n, p, &mut q, &mut r, &s);
    show(&q, r);
    r
}
";

#[derive(Clone, Copy, PartialEq, Eq)]
enum T {
    Int,
    P,
    Big,
    Both,
    /// To an integer or a `P`, and whether it is a `&mut`.
    Ref(bool, bool),
}

const INT: bool = false;
const P: bool = true;

#[derive(Clone)]
struct Var {
    name: String,
    ty: T,
}

struct Gen<'r> {
    rng: &'r mut Rng,
    vars: Vec<Var>,
    next: usize,
    loops: usize,
    /// Whether it gives back a reference to an integer, and whether that is a `&mut`.
    returns: Option<bool>,
    /// Only integers and references to them, made from each other again and again.
    narrow: bool,
    out: String,
}

impl Gen<'_> {
    fn name(&mut self) -> String {
        self.next += 1;
        format!("v{}", self.next)
    }

    fn var(&mut self, want: impl Fn(T) -> bool) -> Option<String> {
        let all: Vec<_> = self.vars.iter().filter(|v| want(v.ty)).map(|v| v.name.clone()).collect();
        if all.is_empty() { None } else { Some(all[self.rng.below(all.len())].clone()) }
    }

    /// A place of an integer; one that can be changed, for all that its type says.
    fn int_place(&mut self, change: bool) -> String {
        for _ in 0..4 {
            let found = match self.rng.below(if self.narrow { 2 } else { 5 }) {
                0 => self.var(|t| t == T::Int),
                1 => self.var(|t| t == T::Ref(true, INT) || !change && t == T::Ref(false, INT)).map(|v| format!("*{v}")),
                2 => self.var(|t| t == T::Both).map(|v| format!("{v}.n")),
                _ => self.var(|t| t == T::P || t == T::Ref(true, P) || !change && t == T::Ref(false, P)).map(|v| {
                    let index = if self.rng.chance(20) { "[c0i]" } else { self.rng.pick(&["[0]", "[1]"]) };
                    let part = self.rng.pick(&[".a", ".b", ".c"]);
                    format!("{v}{part}{}", if part == ".c" { index } else { "" })
                }),
            };
            if let Some(found) = found {
                return found;
            }
        }
        "x0".into()
    }

    /// What is in a `loop` that gives a value: no `break` in it may give none.
    fn in_a_loop(&mut self, write: impl FnOnce(&mut Self) -> String) -> String {
        let loops = std::mem::take(&mut self.loops);
        let out = write(self);
        self.loops = loops;
        out
    }

    fn int(&mut self, depth: usize) -> String {
        if depth > 0 && self.rng.chance(if self.narrow { 25 } else { 12 }) {
            return self.call(depth - 1);
        }
        match self.rng.below(if depth == 0 || self.narrow { 4 } else { 9 }) {
            0 => match self.var(|t| t == T::P || matches!(t, T::Ref(_, P))) {
                Some(v) if self.rng.chance(50) => format!("{v}.c.len()"),
                _ => self.rng.pick(&["0", "1", "2"]).into(),
            },
            1..=3 => self.int_place(false),
            4 => format!("({} + {})", self.int(depth - 1), self.int(depth - 1)),
            5 => format!("get({})", self.reference(false, INT, depth - 1)),
            6 => match self.var(|t| t == T::Big) {
                Some(o) if self.rng.chance(40) => format!("eat({o})"),
                Some(o) if self.rng.chance(40) => format!("eat({o}.copy())"),
                Some(o) => format!("look(&{o})"),
                None => "3".into(),
            },
            7 => {
                let place = self.int_place(true);
                format!("{{ {place} = {}; {} }}", self.int(0), self.int(depth - 1))
            }
            _ => format!("if {} {{ {} }} else {{ {} }}", self.condition(), self.int(depth - 1), self.int(depth - 1)),
        }
    }

    /// A call with a `&mut` and other arguments, which often use what that refers to.
    fn call(&mut self, depth: usize) -> String {
        if !self.narrow && self.rng.chance(30) {
            let all = |t| t == T::P || matches!(t, T::Ref(true, P));
            let Some(v) = self.var(all) else { return "4".into() };
            let whole = if self.vars.iter().any(|x| x.name == v && x.ty == T::P) { format!("&mut {v}") } else { v.clone() };
            let of = format!("{v}.{}", self.rng.pick(&["a", "b", "c[0]", "c[1]"]));
            return match self.rng.below(4) {
                0 => {
                    let copy = if whole == v { format!("*{v}") } else { v.clone() };
                    format!("all({whole}, {copy}, {})", self.used(&of, depth))
                }
                1 => format!("all({whole}, {v}.copy(), {})", self.used(&of, depth)),
                2 => format!("fill(&mut {v}.c, {v}.c.len(), {})", self.used(&of, depth)),
                _ => format!("fill(&mut {v}.c, {}, {v}.c.len())", self.used(&of, depth)),
            };
        }
        let deep = if self.rng.chance(70) { 0 } else { depth };
        let x = self.reference(true, INT, deep);
        let of = x.strip_prefix("&mut ").map_or_else(|| format!("*{x}"), String::from);
        // A call's result and a value have no name to use again.
        let of = if of.contains(['(', '{', ' ']) || of.starts_with(|c: char| c.is_ascii_digit()) { self.int_place(true) } else { of };
        match self.rng.below(5) {
            0 | 1 => format!("bump({x}, {})", self.used(&of, depth)),
            2 => {
                let (v, w) = (self.used(&of, depth), self.used(&of, depth));
                format!("after({v}, {x}, {w})")
            }
            3 => {
                let y = self.reference(true, INT, 0);
                format!("pair({x}, {}, {y}, {})", self.used(&of, depth), self.used(&of, depth))
            }
            _ => {
                let y = self.reference(false, INT, 0);
                format!("keep({x}, {y}, {})", self.used(&of, depth))
            }
        }
    }

    /// An integer from this place, often one that changes it, or from anywhere.
    fn used(&mut self, of: &str, depth: usize) -> String {
        match self.rng.below(24) {
            0..=8 => of.into(),
            9 => format!("({of} + 1)"),
            10 => format!("get(&{of})"),
            11 => format!("{{ let y = &{of}; *y }}"),
            12 => format!("if {} {{ {of} }} else {{ {} }}", self.condition(), self.int(0)),
            13 => format!("{{ {of} = {}; {} }}", self.int(0), self.int(0)),
            14 => format!("bump(&mut {of}, {})", self.int(0)),
            15 => self.in_a_loop(|g| format!("loop {{ if {} {{ break {of}; }} break {}; }}", g.condition(), g.int(0))),
            // A reference that is given another, or outlives the argument.
            16 => {
                let mutable = self.rng.chance(60);
                let Some(r) = self.var(|t| t == T::Ref(mutable, INT)) else { return of.into() };
                let to = if mutable || self.rng.chance(50) { self.reference(mutable, INT, 0) } else { format!("&{of}") };
                let value = if self.rng.chance(50) { of.into() } else { self.int(0) };
                if self.rng.chance(40) {
                    let c = self.condition();
                    return format!("{{ if {c} {{ {r} = {to}; }} {value} }}");
                }
                format!("{{ {r} = {to}; {value} }}")
            }
            17 if self.loops > 0 => {
                format!("if {} {{ {} }} else {{ {of} }}", self.condition(), self.rng.pick(&["break", "continue"]))
            }
            _ => self.int(depth),
        }
    }

    fn condition(&mut self) -> String {
        match self.rng.below(5) {
            0 => format!("{} < {}", self.int(0), self.int(0)),
            1 => format!("c1 && {} == 1", self.int(1)),
            _ => self.rng.pick(&["c0", "c1", "c2", "!c0", "!c1"]).into(),
        }
    }

    fn reference(&mut self, mutable: bool, to: bool, depth: usize) -> String {
        let m = if mutable { "&mut " } else { "&" };
        let same = |t| t == T::Ref(true, to) || !mutable && t == T::Ref(false, to);
        match self.rng.below(if depth == 0 || self.narrow { 5 } else { 9 }) {
            0 | 1 => {
                if let Some(v) = self.var(same) {
                    return v;
                }
            }
            4 if self.rng.chance(40) => {
                let value = if to == P {
                    "P { a: 1, b: 2, c: [3, 4] }"
                } else {
                    self.rng.pick(&["7", "big(7).h", "[7, 8][c0i]", "*&mut 7", "*&mut big(7).h"])
                };
                return self
                    .rng
                    .pick(&["VALUE", "{ VALUE }", "{ let x = 1; two(&mut 2, &mut (x + 1)); VALUE }"])
                    .replace("VALUE", &format!("{m}{value}"));
            }
            5 | 6 => {
                let d = depth - 1;
                return match (to, mutable) {
                    (P, true) => format!("whole({})", self.reference(true, P, d)),
                    (P, false) => format!("&*whole({})", self.reference(true, P, d)),
                    (INT, true) if self.rng.chance(50) => format!("field({})", self.reference(true, P, d)),
                    (INT, true) => format!("larger({}, {})", self.reference(true, INT, d), self.reference(true, INT, d)),
                    (INT, false) if self.rng.chance(50) => format!("part({})", self.reference(false, P, d)),
                    (INT, false) => format!("first({}, {})", self.reference(true, P, d), self.reference(false, INT, d)),
                };
            }
            7 => {
                let d = depth - 1;
                // Both sides `&mut` where a `&` is asked for: the whole is weakened.
                let sides = mutable || self.rng.chance(40);
                if self.rng.chance(30) {
                    return self.in_a_loop(|g| {
                        let (a, b) = (g.exact(sides, to, d), g.exact(sides, to, d));
                        format!("loop {{ if {} {{ break {a}; }} break {b}; }}", g.condition())
                    });
                }
                let (a, b) = (self.exact(sides, to, d), self.exact(sides, to, d));
                return format!("if {} {{ {a} }} else {{ {b} }}", self.condition());
            }
            _ => {}
        }
        self.exact(mutable, to, depth)
    }

    /// A reference of this very type, for where a `&mut` isn't taken as a `&`.
    fn exact(&mut self, mutable: bool, to: bool, _: usize) -> String {
        let m = if mutable { "&mut " } else { "&" };
        if to == INT {
            return format!("{m}{}", self.int_place(mutable));
        }
        match self.var(|t| t == T::P || t == T::Ref(true, P) || !mutable && t == T::Ref(false, P)) {
            Some(v) if self.vars.iter().any(|x| x.name == v && x.ty == T::P) => format!("{m}{v}"),
            Some(v) => format!("{m}*{v}"),
            None => format!("{m}p0"),
        }
    }

    /// Mostly something that a function may return.
    fn returned(&mut self) -> String {
        let mutable = self.returns == Some(true);
        match self.rng.below(if mutable { 6 } else { 8 }) {
            6 => "s0".into(),
            7 => self.reference(false, INT, 2),
            0 => self.reference(true, INT, 2),
            1 => self.var(|t| t == T::Ref(true, INT)).unwrap_or_default(),
            _ => self.rng.pick(&["r0", "&mut q0.a", "field(q0)", "larger(r0, field(q0))", "&mut whole(q0).c[1]"]).into(),
        }
    }

    fn value(&mut self, ty: T) -> String {
        match ty {
            T::Int => self.int(2),
            T::P => match self.var(|t| t == T::P || matches!(t, T::Ref(_, P))) {
                Some(v) if self.vars.iter().any(|x| x.name == v && x.ty == T::P) => v,
                Some(v) if self.rng.chance(30) => format!("{v}.copy()"),
                Some(v) if self.rng.chance(60) => format!("*{v}"),
                _ => format!("P {{ a: {}, b: 2, c: [{}, 4] }}", self.int(1), self.int(1)),
            },
            T::Big => match self.rng.below(4) {
                0 => self.var(|t| t == T::Big),
                1 if self.rng.chance(40) => self.var(|t| t == T::Both).map(|v| format!("{v}.o")),
                1 | 2 => self.var(|t| t == T::Both).map(|v| format!("{v}.o.copy()")),
                _ => None,
            }
            .unwrap_or_else(|| "big(5)".into()),
            T::Both => format!("Both {{ o: {}, n: {} }}", self.value(T::Big), self.int(1)),
            T::Ref(mutable, to) => self.reference(mutable, to, 2),
        }
    }

    fn ty(&mut self) -> T {
        if self.narrow {
            return [T::Int, T::Ref(false, INT), T::Ref(true, INT), T::Ref(true, INT)][self.rng.below(4)];
        }
        match self.rng.below(12) {
            0 | 1 => T::Int,
            2 => T::P,
            3 => T::Big,
            4 => T::Both,
            5..=7 => T::Ref(true, INT),
            8 | 9 => T::Ref(false, INT),
            10 => T::Ref(true, P),
            _ => T::Ref(false, P),
        }
    }

    fn block(&mut self, depth: usize) {
        self.out.push_str("{\n");
        let n = self.vars.len();
        for _ in 0..=self.rng.below(3) {
            self.stmt(depth);
        }
        self.vars.truncate(n);
        self.out.push('}');
    }

    fn put(&mut self, text: &str) {
        self.out.push_str(text);
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each kind of statement")]
    fn stmt(&mut self, depth: usize) {
        let which = if self.narrow {
            // Up to the seventh nothing nests.
            [0, 0, 4, 4, 6, 6, 6, 17, 17, 11, 13, 15, 15, 16][self.rng.below(if depth == 0 { 9 } else { 14 })]
        } else {
            match self.rng.below(if depth == 0 { 12 } else { 18 }) {
                11 => 17,
                n if n > 11 => n - 1,
                n => n,
            }
        };
        match which {
            0..=3 => {
                let ty = self.ty();
                let shown = match ty {
                    T::Int => "i64",
                    T::P => "P",
                    T::Big => "Big",
                    T::Both => "Both",
                    T::Ref(true, INT) => "&mut i64",
                    T::Ref(false, INT) => "&i64",
                    T::Ref(true, P) => "&mut P",
                    T::Ref(false, P) => "&P",
                };
                let m = if self.rng.chance(93) { "mut " } else { "" };
                let init = if self.rng.chance(12) { String::new() } else { format!(" = {}", self.value(ty)) };
                let name = self.name();
                self.put(&format!("let {m}{name}: {shown}{init};\n"));
                self.vars.push(Var { name, ty });
            }
            4 | 5 => {
                let place = self.int_place(true);
                let op = self.rng.pick(&["=", "=", "+="]);
                let value = self.int(2);
                self.put(&format!("{place} {op} {value};\n"));
            }
            6 | 7 => {
                // Any variable but a parameter that says which way to go.
                let i = self.rng.below(self.vars.len());
                let Var { name, ty } = self.vars[i].clone();
                let value = self.value(ty);
                self.put(&format!("{name} = {value};\n"));
            }
            8 => {
                let (a, b) = (self.reference(true, INT, 2), self.reference(true, INT, 1));
                self.put(&format!("two({a}, {b});\n"));
            }
            9 => {
                let (a, b) = (self.reference(true, INT, 1), self.reference(false, INT, 2));
                self.put(&format!("mix({a}, {b});\n"));
            }
            10 => {
                let (a, v) = (self.reference(true, INT, 2), self.int(2));
                self.put(&format!("put({a}, {v});\n"));
            }
            11 | 12 => {
                let c = self.condition();
                self.put(&format!("if {c} "));
                self.block(depth - 1);
                if self.rng.chance(50) {
                    self.put(" else ");
                    self.block(depth - 1);
                }
                self.put("\n");
            }
            13 | 14 => {
                let i = self.name();
                let forever = self.rng.chance(40);
                self.put(&format!("let mut {i} = 0;\n"));
                self.put(&if forever { "loop {\n".into() } else { format!("while {i} < 3 {{\n") });
                self.put(&format!("{i} += 1;\n"));
                if forever {
                    self.put(&format!("if {i} > 2 {{ break; }}\n"));
                }
                self.loops += 1;
                self.block(depth - 1);
                self.loops -= 1;
                self.put("\n}\n");
            }
            15 if self.loops > 0 => {
                let (c, out) = (self.condition(), self.rng.pick(&["break", "continue"]));
                self.put(&format!("if {c} {{ {out}; }}\n"));
            }
            15 if self.returns.is_some() => {
                let (c, v) = (self.condition(), self.returned());
                self.put(&format!("if {c} {{ return {v}; }}\n"));
            }
            // Something is borrowed before a call whose arguments give its variable another reference, copy the whole or read a length.
            17 if self.rng.chance(40) => {
                let (s, to, value) = (self.name(), self.int_place(true), self.int(0));
                let (borrowed, call) = match self.var(|t| t == T::Ref(true, INT)) {
                    Some(r) if self.narrow || self.rng.chance(50) => {
                        let other = self.reference(true, INT, 0);
                        let given = if self.rng.chance(50) {
                            format!("if {} {{ {r} = {other}; }}", self.condition())
                        } else {
                            format!("{r} = {other};")
                        };
                        (format!("&*{r}"), format!("bump({r}, {{ {given} {value} }})"))
                    }
                    _ => {
                        let Some(v) = self.var(|t| t == T::P || t == T::Ref(true, P)) else { return };
                        let part = self.rng.pick(&[".c[0]", ".c[1]", ".a"]);
                        let call = self.rng.pick(&[
                            "V.c.len()",
                            "part(&V.copy()).copy()",
                            "fill(&mut V.c, V.c.len(), 1)",
                            "bump(&mut V.c[1], V.c.len())",
                        ]);
                        (format!("&mut {v}{part}"), call.replace('V', &v))
                    }
                };
                self.put(&format!("let {s} = {borrowed};\n{to} = {call};\n{to} = *{s};\n"));
            }
            17 => {
                let (to, call) = (self.int_place(true), self.call(2));
                self.put(&format!("{to} = {call};\n"));
            }
            // Two references trade places, or are given each other's by a condition.
            16 if self.rng.chance(60) => {
                let ty = T::Ref(true, INT);
                let (Some(a), Some(b)) = (self.var(|t| t == ty), self.var(|t| t == ty)) else { return };
                let t = self.name();
                if self.rng.chance(60) {
                    self.put(&format!("let {t} = {a}; {a} = {b}; {b} = {t};\n"));
                } else {
                    let c = self.condition();
                    self.put(&format!("let {t} = {a}; if {c} {{ {a} = {b}; {b} = {t}; }}\n"));
                }
            }
            _ => {
                self.block(depth - 1);
                self.put("\n");
            }
        }
    }
}

/// `COMMON`, a function `g` that returns a `&mut i64` or a `&i64`, and `f`, which may use it. Each with its own statements.
pub(crate) fn written(seed: u64) -> String {
    let mut rng = Rng(seed);
    let mut text = COMMON.to_string();
    let narrow = rng.chance(50);
    // A `&i64` is often a `&mut` that is weakened as it leaves.
    let mutable = rng.chance(50);
    for returns in [Some(mutable), None] {
        let vars = [("x0", T::Int), ("p0", T::P), ("q0", T::Ref(true, P)), ("r0", T::Ref(true, INT)), ("s0", T::Ref(false, INT))];
        let vars = vars.map(|(name, ty)| Var { name: name.into(), ty }).to_vec();
        let mut g = Gen { rng: &mut rng, vars, next: 0, loops: 0, returns, narrow, out: String::new() };
        g.put(if returns.is_some() { "fn g(" } else { "fn f(" });
        g.put("c0: bool, c1: bool, c2: bool, mut x0: i64, mut p0: P, mut q0: &mut P, mut r0: &mut i64, mut s0: &i64)");
        g.put(match returns {
            Some(true) => " -> &mut i64 {\nlet c0i = 1;\n",
            Some(false) => " -> &i64 {\nlet c0i = 1;\n",
            None => " {\nlet c0i = 0;\n",
        });
        for _ in 0..=g.rng.below(if narrow { 9 } else { 5 }) {
            if returns.is_none() && g.rng.chance(12) {
                let (q, r, s) = (g.reference(true, P, 1), g.reference(true, INT, 1), g.reference(false, INT, 1));
                let name = g.name();
                g.put(&format!("let mut {name} = g(c1, c2, c0, x0, p0, {q}, {r}, {s});\n"));
                g.vars.push(Var { name, ty: T::Ref(mutable, INT) });
            }
            g.stmt(2);
        }
        if returns.is_some() {
            let v = g.returned();
            g.put(&format!("{v}\n"));
        }
        g.put("}\n");
        text.push_str(&g.out);
    }
    unused(&text)
}

/// The same with a `_` before each generated name, since not every variable is used.
fn unused(text: &str) -> String {
    let (common, text) = text.split_at(COMMON.len());
    let mut out = common.to_string();
    for word in text.split_inclusive(|c: char| !c.is_alphanumeric()) {
        let mut letters = word.chars();
        let first = letters.next();
        let ours = matches!(first, Some('v' | 'x' | 'p' | 'q' | 'r' | 's' | 'c')) && letters.next().is_some_and(|c| c.is_ascii_digit());
        out.push_str(if ours { "_" } else { "" });
        out.push_str(word);
    }
    out
}
