//! Programs with no type error, over several files, and for each the places where changing one word makes
//! exactly one.

use super::Rng;

#[derive(Clone, PartialEq, Eq)]
enum T {
    Unit,
    I64,
    U64,
    Bool,
    Struct(usize),
    Array(Box<T>, usize),
    Slice(Box<T>),
    Ref(bool, Box<T>),
}

impl T {
    fn show(&self) -> String {
        match self {
            T::Unit => "()".into(),
            T::I64 => "i64".into(),
            T::U64 => "u64".into(),
            T::Bool => "bool".into(),
            T::Struct(i) => format!("S{i}"),
            T::Array(t, n) => format!("[{}; {n}]", t.show()),
            T::Slice(t) => format!("[{}]", t.show()),
            T::Ref(m, t) => format!("&{}{}", if *m { "mut " } else { "" }, t.show()),
        }
    }
}

struct Func {
    params: Vec<T>,
    ret: T,
}

/// A word to put in place of `start..end` of a file's text; an empty one takes it out.
pub(crate) struct Mistake {
    pub(crate) file: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) word: &'static str,
}

pub(crate) struct Program {
    pub(crate) files: Vec<String>,
    pub(crate) mistakes: Vec<Mistake>,
}

struct Gen {
    rng: Rng,
    structs: Vec<Vec<T>>,
    funcs: Vec<Func>,
    /// The variables in scope, each with its place in `reads`.
    vars: Vec<(String, T, usize)>,
    /// Of each variable so far, where the one statement is that reads it, unless something else may.
    reads: Vec<Option<(usize, usize)>>,
    next: usize,
    loops: usize,
    /// How many expressions that never give a value there are.
    endless: usize,
    ret: T,
    out: String,
    /// In `out`.
    mistakes: Vec<(usize, usize, &'static str)>,
}

/// What an expression's place says of its type, and so what can be written there.
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "each allows one thing")]
struct Place {
    /// A literal without a suffix gets the right type, and one of another type is an error.
    typed: bool,
    /// What never gives a value can be here.
    never: bool,
    /// What can have several types can be here, such as an element of `alloc_array(n)`.
    unknown: bool,
    /// The same of the elements, if this is an array.
    inner: bool,
}

impl Place {
    const TYPED: Place = Place { typed: true, never: true, unknown: true, inner: true };
    /// Of an operator, whose other operand has a type.
    const OPERAND: Place = Place { typed: true, never: true, unknown: false, inner: false };
    const PLAIN: Place = Place { typed: true, never: false, unknown: false, inner: false };
    /// Behind an `&` whose type is known.
    const BEHIND: Place = Place { typed: true, never: false, unknown: true, inner: true };
    /// Behind an `&` that is to be one to a slice.
    const SLICED: Place = Place { typed: true, never: false, unknown: false, inner: true };
    const FREE: Place = Place { typed: false, never: false, unknown: false, inner: false };

    fn operand(self) -> Place {
        if self.never {
            Place::OPERAND
        } else if self.typed {
            Place::PLAIN
        } else {
            Place::FREE
        }
    }

    fn element(self) -> Place {
        if self.inner {
            Place::TYPED
        } else if self.typed {
            Place::PLAIN
        } else {
            Place::FREE
        }
    }
}

impl Gen {
    fn put(&mut self, s: &str) {
        self.out.push_str(s);
    }

    /// A type of a field or an element: of scalars and the structs before `structs`.
    fn value_type(&mut self, structs: usize, depth: usize) -> T {
        match self.rng.below(if depth == 0 { 3 } else { 7 }) {
            1 => T::U64,
            2 => T::Bool,
            3 | 4 if structs > 0 => T::Struct(self.rng.below(structs)),
            5 => T::Array(Box::new(self.value_type(structs, depth - 1)), 1 + self.rng.below(3)),
            _ => T::I64,
        }
    }

    fn param_type(&mut self) -> T {
        let n = self.structs.len();
        let t = self.value_type(n, 1);
        match self.rng.below(5) {
            0 => T::Ref(self.rng.chance(50), Box::new(t)),
            1 => T::Ref(self.rng.chance(50), Box::new(T::Slice(Box::new(t)))),
            _ => t,
        }
    }

    // Expressions.

    /// The variables that no later one hides.
    fn visible(&self) -> impl Iterator<Item = &(String, T, usize)> {
        self.vars.iter().enumerate().filter(|(i, v)| self.vars[i + 1..].iter().all(|w| w.0 != v.0)).map(|(_, v)| v)
    }

    /// A variable, or a part of one, of this type: its text.
    fn found(&mut self, want: &T) -> Option<String> {
        let mut all = Vec::new();
        for (name, t, _) in self.visible() {
            self.parts(name.clone(), t, want, 2, &mut all);
        }
        if all.is_empty() {
            return None;
        }
        let text = all.swap_remove(self.rng.below(all.len()));
        self.used(&text);
        Some(text)
    }

    /// Notes that something uses the variable that this text starts with.
    fn used(&mut self, text: &str) {
        let name = text.trim_start_matches(['(', '*']);
        let name = &name[..name.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(name.len())];
        if let Some(&(_, _, i)) = self.vars.iter().rfind(|v| v.0 == name) {
            self.reads[i] = None;
        }
    }

    /// A variable from here on. Something reads it, or its name says that nothing may.
    fn variable(&mut self, name: String, t: T) {
        let mut read = None;
        if !name.starts_with('_') {
            let start = self.out.len();
            self.put(&format!("let _ = {name}; "));
            read = Some((start, self.out.len()));
        }
        self.vars.push((name, t, self.reads.len()));
        self.reads.push(read);
    }

    /// `v` or `_v`.
    fn prefix(&mut self) -> &'static str {
        if self.rng.chance(30) { "_" } else { "" }
    }

    fn parts(&self, text: String, t: &T, want: &T, depth: usize, out: &mut Vec<String>) {
        if t == want {
            out.push(text.clone());
        }
        if depth == 0 {
            return;
        }
        let through = if let T::Ref(_, to) = t { to } else { t };
        if through != t && through == want {
            out.push(format!("(*{text})"));
        }
        match through {
            T::Struct(i) => {
                for (f, t) in self.structs[*i].iter().enumerate() {
                    self.parts(format!("{text}.f{f}"), t, want, depth - 1, out);
                }
            }
            T::Array(elem, _) | T::Slice(elem) => self.parts(format!("{text}[0]"), elem, want, depth - 1, out),
            _ => {}
        }
    }

    fn literal(&mut self, t: &T, place: Place) {
        let start = self.out.len();
        let word = match t {
            T::Bool => self.rng.pick(&["true", "false"]),
            T::I64 if place.typed => self.rng.pick(&["0", "1", "7i64", "0xff"]),
            T::I64 => self.rng.pick(&["0", "1", "7i64", "0xff"]),
            _ if place.typed => self.rng.pick(&["0", "1", "7u64", "18446744073709551615"]),
            _ => self.rng.pick(&["0u64", "0xffu64"]),
        };
        self.put(word);
        if place.typed {
            self.mistakes.push((start, self.out.len(), if *t == T::Bool { "0" } else { "true" }));
        }
    }

    fn list(&mut self, n: usize, mut elem: impl FnMut(&mut Self, usize)) {
        for i in 0..n {
            if i > 0 {
                self.put(", ");
            }
            elem(self, i);
        }
    }

    fn call(&mut self, f: usize, depth: usize) {
        let params = self.funcs[f].params.clone();
        self.put(&format!("f{f}("));
        self.list(params.len(), |g, i| g.expr(&params[i], depth, Place::TYPED));
        self.put(")");
    }

    fn expr(&mut self, t: &T, depth: usize, place: Place) {
        if let T::Ref(mutable, to) = t {
            return self.reference(*mutable, to, depth);
        }
        if self.rng.chance(40)
            && let Some(var) = self.found(t)
        {
            self.put(&var);
            if self.rng.chance(15) {
                self.put(".");
                let start = self.out.len();
                self.put("copy()");
                self.mistakes.push((start, self.out.len(), "size()"));
            }
            return;
        }
        if depth > 0 {
            let d = depth - 1;
            let funcs: Vec<usize> = (0..self.funcs.len()).filter(|&f| self.funcs[f].ret == *t).collect();
            match self.rng.below(12) {
                0 if !funcs.is_empty() => {
                    let f = funcs[self.rng.below(funcs.len())];
                    return self.call(f, d);
                }
                1 => {
                    self.put("if ");
                    self.condition(d);
                    self.put(" { ");
                    self.expr(t, d, place);
                    self.put(" } else { ");
                    self.expr(t, d, place);
                    return self.put(" }");
                }
                2 => {
                    self.put("(");
                    self.expr(t, d, place);
                    return self.put(")");
                }
                3 => {
                    self.put("loop { break ");
                    // A `break` in there would be this loop's.
                    let loops = std::mem::take(&mut self.loops);
                    self.expr(t, d, place);
                    self.loops = loops;
                    return self.put("; }");
                }
                5 | 6 if place.never => return self.never(d),
                7 | 8 => return self.temporary(t, d, place),
                4 => {
                    self.put("{ ");
                    self.scoped(|g| {
                        g.stmt(d);
                        g.expr(t, d, place);
                    });
                    return self.put(" }");
                }
                _ => {}
            }
        }
        match t {
            T::I64 | T::U64 if depth > 0 => self.number(t, depth - 1, place),
            T::Bool if depth > 0 => self.truth(depth - 1, place),
            T::Struct(s) => {
                let fields = self.structs[*s].clone();
                self.put(&format!("(S{s} {{ "));
                self.list(fields.len(), |g, i| {
                    g.put(&format!("f{i}: "));
                    g.expr(&fields[i], depth.saturating_sub(1), Place::TYPED);
                });
                self.put(" })");
            }
            T::Array(elem, n) => {
                self.put("[");
                if self.rng.chance(30) {
                    self.expr(elem, depth.saturating_sub(1), place.element());
                    self.put(&format!("; {n}"));
                } else {
                    self.list(*n, |g, _| g.expr(elem, depth.saturating_sub(1), place.element()));
                }
                self.put("]");
            }
            _ => self.literal(t, place),
        }
    }

    /// The length of an array or a slice.
    fn length(&mut self) -> bool {
        let long = |t: &T| matches!(t, T::Array(..) | T::Slice(_));
        let has = |t: &T| long(t) || matches!(t, T::Ref(_, to) if long(to));
        let mut all: Vec<String> = self.visible().filter(|v| has(&v.1)).map(|v| v.0.clone()).collect();
        if all.is_empty() {
            return false;
        }
        let var = all.swap_remove(self.rng.below(all.len()));
        self.used(&var);
        self.put(&format!("{var}."));
        let start = self.out.len();
        self.put("len()");
        let word = self.rng.pick(&["size()", "len", "len(0)"]);
        self.mistakes.push((start, self.out.len(), word));
        true
    }

    /// What never gives a value, in parentheses.
    fn never(&mut self, d: usize) {
        self.endless += 1;
        match self.rng.below(4) {
            0 => self.put("(loop {})"),
            1 if self.loops > 0 => {
                let text = self.rng.pick(&["(break)", "(continue)", "{ break; }"]);
                self.put(text);
            }
            n => {
                let ret = self.ret.clone();
                self.put(if n == 2 { "{ return " } else { "(return " });
                if ret != T::Unit {
                    self.expr(&ret, d, Place::TYPED);
                }
                self.put(if n == 2 { "; }" } else { ")" });
            }
        }
    }

    /// A part of a value that no variable holds.
    fn temporary(&mut self, t: &T, d: usize, place: Place) {
        match self.rng.below(3) {
            0 => {
                let sign = self.rng.pick(&["(*&(", "(*&mut ("]);
                self.put(sign);
                self.expr(t, d, Place { never: false, ..place });
                self.put("))");
            }
            1 if place.unknown || (*t == T::I64 && !place.typed) => {
                self.put("alloc_array(");
                self.index(d);
                self.put(")[");
                self.index(d);
                self.put("]");
            }
            _ => {
                self.put("[");
                let n = 1 + self.rng.below(2);
                self.list(n, |g, _| g.expr(t, d, place.element()));
                self.put("][");
                self.index(d);
                self.put("]");
            }
        }
    }

    /// Of either type, or none.
    fn index(&mut self, d: usize) {
        if self.rng.chance(10) {
            return self.never(d.min(1));
        }
        let t = self.index_type();
        self.expr(&t, d.min(1), Place::FREE);
    }

    fn number(&mut self, t: &T, d: usize, place: Place) {
        if *t == T::I64 && self.rng.chance(25) && self.length() {
            return;
        }
        match self.rng.below(5) {
            0 => {
                self.put(if *t == T::I64 { "i64(" } else { "u64(" });
                let of = if self.rng.chance(50) { T::I64 } else { T::U64 };
                if self.rng.chance(10) {
                    self.never(d);
                } else {
                    self.expr(&of, d, Place::FREE);
                }
                self.put(")");
            }
            1 if *t == T::I64 => {
                // `u64(-1)` is an error, but this is an `i64` first.
                self.put(if place.typed { "-(" } else { "-(0 + " });
                self.expr(t, d, place.operand());
                self.put(")");
            }
            2 | 3 => {
                self.put("(");
                let op = self.rng.pick(&["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>"]);
                self.expr(t, d, place.operand());
                self.put(&format!(" {op} "));
                // How far to shift needn't be of the same type, so nothing says of which a literal is.
                self.expr(t, d, if matches!(op, "<<" | ">>") { Place::FREE } else { place.operand() });
                self.put(")");
            }
            _ => self.literal(t, place),
        }
    }

    fn truth(&mut self, d: usize, place: Place) {
        self.put("(");
        match self.rng.below(3) {
            0 => {
                let t = if self.rng.chance(50) { T::I64 } else { T::U64 };
                let op = self.rng.pick(&["==", "!=", "<", "<=", ">", ">="]);
                self.expr(&t, d, Place::FREE);
                self.put(&format!(" {op} "));
                self.expr(&t, d, Place::OPERAND);
            }
            1 => {
                self.put("!");
                self.put("(");
                // `!0` is right too.
                if place.never && self.rng.chance(15) {
                    self.never(d);
                } else {
                    self.expr(&T::Bool, d, Place::FREE);
                }
                self.put(")");
            }
            _ => {
                let op = self.rng.pick(&["&&", "||", "&", "|", "^", "==", "!="]);
                // The others take integers too, so one side has to say that it is a `bool`.
                let (left, right) = if matches!(op, "&&" | "||") { (Place::TYPED, Place::TYPED) } else { (Place::FREE, Place::OPERAND) };
                self.expr(&T::Bool, d, left);
                self.put(&format!(" {op} "));
                self.expr(&T::Bool, d, right);
            }
        }
        self.put(")");
    }

    fn reference(&mut self, mutable: bool, to: &T, depth: usize) {
        let mut ways = Vec::new();
        for (name, t, _) in self.visible() {
            if let T::Ref(m, of) = t
                && (*m || !mutable)
                && (**of == *to || matches!((&**of, to), (T::Array(a, _), T::Slice(b)) if a == b))
            {
                ways.push(name.clone());
            }
        }
        if !ways.is_empty() && self.rng.chance(60) {
            let way = ways.swap_remove(self.rng.below(ways.len()));
            self.used(&way);
            return self.put(&way);
        }
        if matches!(to, T::Slice(_)) && self.rng.chance(30) {
            // `&mut` whatever is wanted.
            self.put("alloc_array(");
            self.index(depth);
            return self.put(")");
        }
        self.put(if mutable { "&mut (" } else { "&(" });
        if let T::Slice(elem) = to {
            let value = T::Array(elem.clone(), 1 + self.rng.below(3));
            self.expr(&value, depth.min(1), Place::SLICED);
        } else {
            self.expr(to, depth.min(1), Place::BEHIND);
        }
        self.put(")");
    }

    fn index_type(&mut self) -> T {
        if self.rng.chance(50) { T::I64 } else { T::U64 }
    }

    /// Of an `if`: in parentheses, so that what it starts with doesn't matter.
    fn condition(&mut self, depth: usize) {
        self.put("(");
        self.expr(&T::Bool, depth, Place::TYPED);
        self.put(")");
    }

    // Statements.

    fn scoped(&mut self, f: impl FnOnce(&mut Self)) {
        let vars = self.vars.len();
        f(self);
        self.vars.truncate(vars);
    }

    fn block(&mut self, depth: usize) {
        self.put("{ ");
        self.scoped(|g| (0..g.rng.below(3)).for_each(|_| g.stmt(depth)));
        self.put("} ");
    }

    fn stmt(&mut self, depth: usize) {
        let d = depth.saturating_sub(1);
        match self.rng.below(if depth == 0 { 4 } else { 11 }) {
            0..=2 => {
                let t = self.param_type();
                // Sometimes one that hides another.
                let n = if self.next > 0 && self.rng.chance(20) { self.rng.below(self.next) } else { self.next };
                self.next += 1;
                let name = format!("{}v{n}", self.prefix());
                self.put(&format!("let mut {name}"));
                let place = if matches!(t, T::Ref(..)) || self.rng.chance(50) { Place::TYPED } else { Place::FREE };
                if place.typed {
                    self.put(&format!(": {}", t.show()));
                }
                self.put(" = ");
                self.expr(&t, depth, place);
                self.put("; ");
                self.variable(name, t);
            }
            3 | 4 => {
                let t = self.index_type();
                if let Some(var) = self.found(&t) {
                    let op = self.rng.pick(ASSIGN);
                    self.put(&format!("{var} {op} "));
                    self.expr(&t, depth, if op == "=" { Place::TYPED } else { assigned(op) });
                    self.put("; ");
                } else {
                    self.assign_temporary(&t, d);
                }
            }
            5 => {
                self.put("if ");
                self.condition(d);
                self.put(" ");
                self.block(d);
                if self.rng.chance(50) {
                    self.put("else ");
                    self.block(d);
                }
            }
            6 => {
                self.put("while ");
                // No `break` can be in there.
                let loops = std::mem::take(&mut self.loops);
                self.condition(d);
                self.loops = loops;
                self.put(" ");
                self.loops += 1;
                self.block(d);
                self.loops -= 1;
            }
            7 if self.rng.chance(50) && self.loops > 0 => {
                let word = self.rng.pick(&["if true { break; } ", "if true { continue; } "]);
                self.put(word);
            }
            7 => {
                let ret = self.ret.clone();
                self.put("if true { return ");
                if ret != T::Unit {
                    self.expr(&ret, d, Place::TYPED);
                }
                self.put("; } ");
            }
            8 => {
                let t = self.param_type();
                if matches!(t, T::Ref(..)) || self.rng.chance(30) {
                    self.put(&format!("let _: {} = ", t.show()));
                    self.expr(&t, d, Place::TYPED);
                } else {
                    self.ignored(|g| g.expr(&t, d, Place::FREE));
                }
                self.put("; ");
            }
            9 => {
                let t = self.index_type();
                self.assign_temporary(&t, d);
            }
            _ => {
                if !self.funcs.is_empty() {
                    let f = self.rng.below(self.funcs.len());
                    if self.funcs[f].ret == T::Unit {
                        self.call(f, d);
                    } else {
                        self.ignored(|g| g.call(f, d));
                    }
                    self.put("; ");
                }
                let text = self.rng.pick(&[
                    "print(\"é\\n\"); ",
                    "print(\"\"); ",
                    "print_i64(1); ",
                    "debug(1); ",
                    "debug(7u64 > 2); ",
                    "debug(\"é\"); ",
                ]);
                self.put(text);
            }
        }
    }

    /// A value that nothing uses. It has to say so, unless control never comes out of it.
    fn ignored(&mut self, value: impl FnOnce(&mut Self)) {
        let (start, endless) = (self.out.len(), self.endless);
        self.put("let _ = ");
        let end = self.out.len();
        value(self);
        if self.endless == endless {
            self.mistakes.push((start, end, ""));
        }
    }

    /// An assignment to a part of a value that no variable holds. One of its two sides says of which type it is.
    fn assign_temporary(&mut self, t: &T, d: usize) {
        let op = self.rng.pick(ASSIGN);
        let (left, right) = match op {
            // Either side can say it, so no word in them is surely wrong.
            "=" => (Place::FREE, Place::FREE),
            "<<=" | ">>=" => (Place::FREE, assigned(op)),
            _ if self.rng.chance(50) => (Place::PLAIN, Place::FREE),
            _ => (Place::FREE, assigned(op)),
        };
        match self.rng.below(3) {
            0 => {
                self.put("*&mut (");
                self.expr(t, d, left);
                self.put(")");
            }
            1 if *t == T::I64 || op == "=" => {
                self.put("alloc_array(");
                self.index(d);
                self.put(")[");
                self.index(d);
                self.put("]");
            }
            _ => {
                self.put("(&mut [");
                let n = 1 + self.rng.below(2);
                self.list(n, |g, _| g.expr(t, d, left));
                self.put("])[");
                self.index(d);
                self.put("]");
            }
        }
        self.put(&format!(" {op} "));
        self.expr(t, d, right);
        self.put("; ");
    }

    fn func(&mut self, f: usize) {
        let params = self.funcs[f].params.clone();
        self.ret = self.funcs[f].ret.clone();
        self.vars.clear();
        self.reads.clear();
        let names: Vec<String> = (0..params.len()).map(|i| format!("{}p{i}", self.prefix())).collect();
        self.next = 0;
        self.put(&format!("fn f{f}("));
        self.list(params.len(), |g, i| g.put(&format!("{}: {}", names[i], params[i].show())));
        self.put(")");
        if self.ret != T::Unit {
            let ret = self.ret.show();
            self.put(&format!(" -> {ret}"));
        }
        self.put(" {\n    ");
        for (name, t) in names.into_iter().zip(params) {
            self.variable(name, t);
        }
        for _ in 0..self.rng.below(5) {
            self.stmt(2);
        }
        let ret = self.ret.clone();
        if ret != T::Unit {
            // In parentheses, for an expression that starts with a block would end there.
            self.put("(");
            self.expr(&ret, 3, Place::TYPED);
            self.put(")");
        }
        self.put("\n}\n\n");
        // Without the one statement that reads it, a variable is unused.
        self.mistakes.extend(self.reads.drain(..).flatten().map(|(start, end)| (start, end, "")));
    }
}

const ASSIGN: &[&str] = &["=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];

/// The place after an operator that assigns, when what is before it has a type.
fn assigned(op: &str) -> Place {
    if matches!(op, "<<=" | ">>=") { Place::FREE } else { Place::OPERAND }
}

/// Expressions of every kind, `@` where another goes. The first few have no other in them.
const FORMS: &[&str] = &[
    "_x",
    "_p",
    "_r",
    "_s",
    "_m",
    "_a",
    "1",
    "2u64",
    "18446744073709551615",
    "true",
    "return",
    "loop {}",
    "[]",
    "break",
    "alloc_array(1)[0]",
    "*@",
    "*&@",
    "*&mut @",
    "&@",
    "&mut @",
    "-@",
    "!@",
    "@[@]",
    "@.f",
    "@.g",
    "@(@)",
    "h(@, @)",
    "S { f: @, g: @ }",
    "[@]",
    "[@, @]",
    "[@; 2]",
    "alloc_array(@)",
    "*alloc_array(@)",
    "i64(@)",
    "print_i64(@)",
    "debug(@)",
    "print(\"\")",
    "@.len()",
    "@.copy()",
    "_p.copy()",
    "_a.len()",
    "_r.len()",
    "{ @ }",
    "{ @; }",
    "{ let _ = @; }",
    "{ let _ = @; @ }",
    "if @ { @ } else { @ }",
    "if @ { @ }",
    "while @ { @ }",
    "while @ { let _ = @; break; }",
    "loop { @ }",
    "loop { let _ = @; break @; }",
    "loop { if @ { break @; } break @; }",
    "return @",
    "break @",
    "continue",
    "@ + @",
    "@ == @",
    "@ < @",
    "@ && @",
    "@ << @",
    "@ & @",
    "@ = @",
    "@ += @",
    "@ <<= @",
    "{ let v = @; v }",
    "{ let mut v = @; v = @; v }",
    "{ let _v: i64 = @; @ }",
    "{ let v: [u64; 1] = @; v }",
    "{ let v: &[bool] = @; v }",
];
const LEAVES: usize = 15;

/// A function of expressions put together without a look at their types, and right as syntax: most are wrong, and
/// a few are right in ways that nobody would write.
pub(crate) fn mixed(seed: u64) -> String {
    fn fill(rng: &mut Rng, depth: usize, out: &mut String) {
        let n = if depth == 0 { LEAVES } else { FORMS.len() };
        // In parentheses, so that what is around it doesn't matter.
        out.push('(');
        for (i, part) in FORMS[rng.below(n)].split('@').enumerate() {
            if i > 0 {
                fill(rng, depth - 1, out);
            }
            out.push_str(part);
        }
        out.push(')');
    }
    let mut rng = Rng(seed);
    let mut out = String::from("struct S { f: i64, g: [u64; 1] }\nfn h(_x: u64, _r: &[i64]) -> bool { true }\n");
    let ret = rng.pick(&["", " -> i64", " -> [u64; 1]", " -> &[i64]", " -> S"]);
    out.push_str(&format!("fn f(mut _x: i64, _p: &mut S, _r: &mut [i64], mut _s: S, _m: &u64, mut _a: [u64; 1]){ret} {{ "));
    for _ in 0..rng.below(2) {
        out.push_str(if rng.chance(80) { "let _ = " } else { "" });
        fill(&mut rng, 2, &mut out);
        out.push_str("; ");
    }
    let start = rng.pick(&["", "", "let _ = ", "return "]);
    out.push_str(start);
    let depth = 1 + rng.below(3);
    fill(&mut rng, depth, &mut out);
    out.push_str(if start.is_empty() && rng.chance(75) { " }\n" } else { "; }\n" });
    out
}

/// A program of a few structs and functions that use each other, whichever file they are in.
pub(crate) fn typed(seed: u64) -> Program {
    let mut g = Gen {
        rng: Rng(seed),
        structs: Vec::new(),
        funcs: Vec::new(),
        vars: Vec::new(),
        reads: Vec::new(),
        next: 0,
        loops: 0,
        endless: 0,
        ret: T::Unit,
        out: String::new(),
        mistakes: Vec::new(),
    };
    for i in 0..g.rng.below(4) {
        let fields = (0..g.rng.below(4)).map(|_| g.value_type(i, 2)).collect();
        g.structs.push(fields);
    }
    for _ in 0..=g.rng.below(6) {
        let params = (0..g.rng.below(4)).map(|_| g.param_type()).collect();
        let n = g.structs.len();
        let ret = if g.rng.chance(25) { T::Unit } else { g.value_type(n, 1) };
        g.funcs.push(Func { params, ret });
    }
    let mut p = Program { files: vec![String::new(); 1 + g.rng.below(3)], mistakes: Vec::new() };
    let items = g.structs.len() + g.funcs.len();
    for i in 0..items {
        if let Some(fields) = g.structs.get(i) {
            let fields = fields.iter().enumerate().map(|(i, t)| format!("    f{i}: {},\n", t.show())).collect::<Vec<_>>().concat();
            g.put(&format!("struct S{i} {{\n{fields}}}\n\n"));
        } else {
            g.func(i - g.structs.len());
        }
        let file = g.rng.below(p.files.len());
        let at = p.files[file].len();
        p.mistakes.extend(g.mistakes.drain(..).map(|(start, end, word)| Mistake { file, start: at + start, end: at + end, word }));
        p.files[file].push_str(&std::mem::take(&mut g.out));
    }
    p
}
