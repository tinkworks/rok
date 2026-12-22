//! Generated MIR, as text, that aims at what a one-pass back end finds hard: more values and locals at once than there
//! are registers, values that wait while something is called or a region runs, many arguments, structs of every size by
//! value, deep nesting, and every way out of a region. And a shrinker for what fails.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::Rng;

const INTS: [&str; 8] = ["i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8"];
/// Every struct and its fields: from none to 328 bytes, on both sides of what registers take.
const STRUCTS: [(&str, &[&str]); 9] = [
    ("Empty", &[]),
    ("One", &["u8"]),
    ("Three", &["i8", "bool", "u8"]),
    ("Twelve", &["i32", "u16", "i32"]),
    ("Two", &["i64", "u64"]),
    ("Mixed", &["u8", "i64", "i16"]),
    ("Nested", &["Two", "Mixed"]),
    ("Large", &["[i64; 40]", "Three", "u16"]),
    ("Odd", &["[Three; 3]", "u16"]),
];
const ARRAYS: [(&str, &str, u64); 8] = [
    ("[i64; 40]", "i64", 40),
    ("[Three; 3]", "Three", 3),
    ("[u16; 5]", "u16", 5),
    ("[i64; 2]", "i64", 2),
    ("[u8; 200]", "u8", 200),
    ("[Twelve; 11]", "Twelve", 11),
    ("[Nested; 9]", "Nested", 9),
    ("[Large; 3]", "Large", 3),
];
const SLICES: [(&str, &str, &str); 3] =
    [("&mut [i64]", "i64", "[i64; 40]"), ("&[Twelve]", "Twelve", "[Twelve; 11]"), ("&mut [u16]", "u16", "[u16; 5]")];
const REFS: [(&str, &str); 3] = [("&mut i64", "i64"), ("&mut Mixed", "Mixed"), ("&Large", "Large")];

#[derive(Clone)]
struct Function {
    params: Vec<&'static str>,
    ret: Option<&'static str>,
    /// What each carries, if anything.
    exits: Vec<Option<&'static str>>,
}

#[derive(Clone)]
struct Var {
    name: String,
    ty: &'static str,
    /// A loop's counter isn't written to.
    fixed: bool,
}

struct Gen<'r> {
    rng: &'r mut Rng,
    out: String,
    /// How many lines that has.
    lines: usize,
    functions: Vec<Function>,
    now: Function,
    vars: Vec<Var>,
    locals: usize,
    /// Those that didn't end, by number.
    live: Vec<usize>,
    values: usize,
    labels: usize,
    loops: Vec<usize>,
    /// How many statements it may still make, and calls.
    room: usize,
    calls: usize,
}

/// What `repeats` works on.
struct Repeats {
    /// Places: slices behind a reference, and arrays.
    slices: Vec<String>,
    len: &'static str,
    indices: Vec<String>,
    /// A number of type `ty` in each element.
    field: String,
    ty: &'static str,
    sum: String,
}

fn is_int(ty: &str) -> bool {
    INTS.contains(&ty)
}

/// A program of up to `size` statements a function.
pub(crate) fn program(rng: &mut Rng, size: usize) -> String {
    let now = Function { params: Vec::new(), ret: None, exits: Vec::new() };
    let mut g = Gen {
        rng,
        out: String::new(),
        lines: 0,
        functions: Vec::new(),
        now,
        vars: Vec::new(),
        locals: 0,
        live: Vec::new(),
        values: 0,
        labels: 0,
        loops: Vec::new(),
        room: 0,
        calls: 0,
    };
    for (name, fields) in STRUCTS {
        g.write(&format!("struct {name} {{{}}}", fields.join(", ")));
    }
    let n = 1 + g.rng.below(4);
    for i in 0..n {
        let params = if g.rng.below(3) == 0 { 6 + g.rng.below(9) } else { g.rng.below(6) };
        let params = (0..params).map(|_| g.any()).collect();
        let ret = [None, Some(g.sized()), Some(g.int())][g.rng.below(3)];
        let exits = if g.rng.below(3) == 0 { 1 + g.rng.below(3) } else { 0 };
        let exits = (0..exits).map(|_| if g.chance(40) { None } else { Some(g.sized()) }).collect();
        g.now = Function { params, ret, exits };
        g.function(&format!("f{i}"), size);
        let f = g.now.clone();
        g.functions.push(f);
    }
    g.now = Function { params: Vec::new(), ret: None, exits: Vec::new() };
    g.function("main", size);
    g.out
}

impl Gen<'_> {
    fn chance(&mut self, percent: usize) -> bool {
        self.rng.below(100) < percent
    }

    // Types.

    fn int(&mut self) -> &'static str {
        if self.chance(40) { "i64" } else { INTS[self.rng.below(INTS.len())] }
    }

    fn sized(&mut self) -> &'static str {
        match self.rng.below(5) {
            0 | 1 => STRUCTS[self.rng.below(STRUCTS.len())].0,
            2 => ARRAYS[self.rng.below(ARRAYS.len())].0,
            3 => "bool",
            _ => self.int(),
        }
    }

    fn any(&mut self) -> &'static str {
        match self.rng.below(8) {
            0 => SLICES[self.rng.below(SLICES.len())].0,
            1 => REFS[self.rng.below(REFS.len())].0,
            2 => "str",
            _ => self.sized(),
        }
    }

    // Text.

    /// Writes one line. All that is written goes through here, so that nobody has to count the lines again.
    fn write(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
        self.lines += 1;
    }

    fn line(&mut self, text: &str) {
        // A node of its own for each, so that a stop has one place.
        self.write(&format!("{text} @{}", self.lines));
    }

    fn value(&mut self, what: &str) -> String {
        let name = format!("%{}", self.values);
        self.values += 1;
        self.line(&format!("{name} = {what}"));
        name
    }

    fn local(&mut self, ty: &str) -> String {
        let name = format!("_{}", self.locals);
        self.live.push(self.locals);
        self.locals += 1;
        self.line(&format!("live {name}: {ty}"));
        name
    }

    fn var(&mut self, ty: &str) -> Option<String> {
        let of: Vec<usize> = (0..self.vars.len()).filter(|&i| self.vars[i].ty == ty).collect();
        (!of.is_empty()).then(|| self.vars[of[self.rng.below(of.len())]].name.clone())
    }

    /// One that may be written to.
    fn target(&mut self, ty: &str) -> Option<String> {
        let of: Vec<usize> = (0..self.vars.len()).filter(|&i| self.vars[i].ty == ty && !self.vars[i].fixed).collect();
        (!of.is_empty()).then(|| self.vars[of[self.rng.below(of.len())]].name.clone())
    }

    // Functions.

    fn function(&mut self, name: &str, size: usize) {
        (self.vars, self.values, self.labels) = (Vec::new(), 0, 0);
        self.calls = 3;
        let params: Vec<String> = self.now.params.iter().enumerate().map(|(i, t)| format!("_{i}: {t}")).collect();
        self.vars.extend(self.now.params.iter().enumerate().map(|(i, &ty)| Var { name: format!("_{i}"), ty, fixed: false }));
        self.locals = params.len();
        self.live.clear();
        let ret = self.now.ret.map_or(String::new(), |t| format!(" -> {t}"));
        let exits: Vec<&str> = self.now.exits.iter().map(|e| e.unwrap_or("_")).collect();
        let exits = if exits.is_empty() { String::new() } else { format!(" exits ({})", exits.join(", ")) };
        self.write(&format!("fn {name}({}){ret}{exits} {{", params.join(", ")));
        self.room = 1 + self.rng.below(size);
        let locals = if self.chance(30) { 14 + self.rng.below(12) } else { self.rng.below(8) };
        for _ in 0..locals.min(2 * size) {
            let ty = self.any();
            self.declare(ty);
        }
        self.statements(0);
        self.leave();
        self.write("}");
    }

    /// Prints what the numbers are, and returns.
    fn leave(&mut self) {
        for v in self.vars.clone() {
            if is_int(v.ty) && self.chance(60) {
                let n = if v.ty == "i64" { v.name } else { self.value(&format!("wrapping_convert {} to i64", v.name)) };
                self.line(&format!("print_i64 {n}"));
            }
        }
        match self.now.ret {
            Some(ty) => {
                let v = self.operand(ty, 0);
                self.line(&format!("return {v}"));
            }
            None => self.line("return"),
        }
    }

    /// A new variable that holds something.
    fn declare(&mut self, ty: &'static str) -> String {
        if let Some(&(_, _, array)) = SLICES.iter().find(|s| s.0 == ty) {
            if ty.starts_with("&mut") && self.chance(30) {
                let n = self.rng.below(5);
                let v = self.value(&format!("alloc_array {n}i64 to {ty}"));
                return self.set_new(ty, &v);
            }
            let of = self.declare(array);
            let mutable = if ty.starts_with("&mut") { "mut " } else { "" };
            let r = self.value(&format!("ref {mutable}{of}"));
            let v = self.value(&format!("coerce {r} to {ty}"));
            return self.set_new(ty, &v);
        }
        if let Some(&(_, to)) = REFS.iter().find(|r| r.0 == ty) {
            let of = self.declare(to);
            let mutable = if ty.starts_with("&mut") { "mut " } else { "" };
            let v = self.value(&format!("ref {mutable}{of}"));
            return self.set_new(ty, &v);
        }
        if let Some(&(_, fields)) = STRUCTS.iter().find(|s| s.0 == ty) {
            let parts: Vec<String> = fields.iter().map(|f| self.operand(f, 1)).collect();
            let name = self.local(ty);
            self.line(&format!("{name} = make({})", parts.join(", ")));
            self.vars.push(Var { name: name.clone(), ty, fixed: false });
            return name;
        }
        if let Some(&(_, elem, len)) = ARRAYS.iter().find(|a| a.0 == ty) {
            let of = if len < 6 && self.chance(50) {
                let parts: Vec<String> = (0..len).map(|_| self.operand(elem, 1)).collect();
                format!("make({})", parts.join(", "))
            } else {
                format!("fill {}", self.operand(elem, 1))
            };
            let name = self.local(ty);
            self.line(&format!("{name} = {of}"));
            self.vars.push(Var { name: name.clone(), ty, fixed: false });
            return name;
        }
        let v = self.operand(ty, 0);
        self.set_new(ty, &v)
    }

    fn set_new(&mut self, ty: &'static str, v: &str) -> String {
        let name = self.local(ty);
        self.line(&format!("{name} = {v}"));
        self.vars.push(Var { name: name.clone(), ty, fixed: false });
        name
    }

    /// Something of this type, to be used in this region.
    fn operand(&mut self, ty: &'static str, depth: usize) -> String {
        if let Some(v) = self.var(ty)
            && (depth > 3 || self.chance(50))
        {
            return v;
        }
        if is_int(ty) {
            return self.number(ty, depth);
        }
        match ty {
            "bool" => self.boolean(depth),
            "str" => ["\"\"", "\"a\"", "\"Hello, world!\"", "\"h\\u{e9}\""][self.rng.below(4)].into(),
            _ => self.declare(ty),
        }
    }

    fn constant(&mut self, ty: &str) -> String {
        let bits: u32 = ty[1..].parse().unwrap();
        let x = match self.rng.below(4) {
            0 => self.rng.next(),
            1 => [0, 1, u64::MAX, 1 << (bits - 1), (1 << (bits - 1)) - 1][self.rng.below(5)],
            _ => self.rng.next() % 100,
        };
        let x = x << (64 - bits);
        if ty.starts_with('i') { format!("{}{ty}", x.cast_signed() >> (64 - bits)) } else { format!("{}{ty}", x >> (64 - bits)) }
    }

    fn boolean(&mut self, depth: usize) -> String {
        if depth > 3 || self.chance(10) {
            return ["true", "false"][self.rng.below(2)].into();
        }
        match self.rng.below(5) {
            0 => {
                let v = self.operand("bool", depth + 1);
                self.value(&format!("not {v}"))
            }
            1 => {
                let (l, r) = (self.operand("bool", depth + 1), self.operand("bool", depth + 1));
                let op = ["and", "or", "xor", "eq", "ne"][self.rng.below(5)];
                self.value(&format!("{op} {l}, {r}"))
            }
            _ => {
                let ty = self.int();
                let (l, r) = (self.operand(ty, depth + 1), self.operand(ty, depth + 1));
                let op = ["eq", "ne", "lt", "le", "gt", "ge"][self.rng.below(6)];
                self.value(&format!("{op} {l}, {r}"))
            }
        }
    }

    /// Mostly forms that go on, or few programs would come far.
    fn stops(&mut self) -> &'static str {
        if self.chance(3) { "checked" } else { "wrapping" }
    }

    fn number(&mut self, ty: &'static str, depth: usize) -> String {
        if depth > 3 || self.chance(15) {
            return self.constant(ty);
        }
        match self.rng.below(9) {
            0 => {
                if let Some(v) = self.part(ty) {
                    return v;
                }
                self.constant(ty)
            }
            1 => {
                let v = self.operand(ty, depth + 1);
                self.value(&format!("not {v}"))
            }
            2 => {
                let (v, how) = (self.operand(ty, depth + 1), self.stops());
                self.value(&format!("{how}_neg {v}"))
            }
            3 => {
                let others: Vec<&'static str> = INTS.into_iter().filter(|t| *t != ty).collect();
                let from = others[self.rng.below(others.len())];
                let v = self.operand(from, depth + 1);
                let how = if self.chance(5) { "checked" } else { ["wrapping", "clamping"][self.rng.below(2)] };
                self.value(&format!("{how}_convert {v} to {ty}"))
            }
            4 => {
                let by = INTS[self.rng.below(8)];
                let (l, r, how) = (self.operand(ty, depth + 1), self.operand(by, depth + 1), self.stops());
                let op = ["shl", "shr"][self.rng.below(2)];
                self.value(&format!("{how}_{op} {l}, {r}"))
            }
            5 => {
                let (l, how, op) = (self.operand(ty, depth + 1), self.stops(), ["div", "rem"][self.rng.below(2)]);
                let bits: usize = ty[1..].parse().unwrap();
                let r = if self.chance(40) {
                    format!("{}{ty}", 1u64 << self.rng.below(bits - 1))
                } else {
                    let r = self.operand(ty, depth + 1);
                    if self.chance(90) { self.value(&format!("or {r}, 1{ty}")) } else { r }
                };
                self.value(&format!("{how}_{op} {l}, {r}"))
            }
            _ => {
                let (l, r, how) = (self.operand(ty, depth + 1), self.operand(ty, depth + 1), self.stops());
                let op = ["add", "sub", "mul", "and", "or", "xor"][self.rng.below(6)];
                self.value(&if matches!(op, "and" | "or" | "xor") { format!("{op} {l}, {r}") } else { format!("{how}_{op} {l}, {r}") })
            }
        }
    }

    /// A path to a number in some variable, with its indices checked.
    fn path(&mut self, ty: &str, write: bool) -> Option<String> {
        let vars = self.vars.clone();
        for _ in 0..6 {
            if vars.is_empty() {
                return None;
            }
            let v = &vars[self.rng.below(vars.len())];
            let (mut at, mut now) = (v.name.clone(), v.ty);
            for _ in 0..5 {
                if now == ty && at != v.name {
                    return Some(at);
                }
                if let Some(&(_, fields)) = STRUCTS.iter().find(|s| s.0 == now) {
                    if fields.is_empty() {
                        break;
                    }
                    let i = self.rng.below(fields.len());
                    // Straight there, if it is a field.
                    let i = fields.iter().position(|f| *f == ty).unwrap_or(i);
                    (at, now) = (format!("{at}.{i}"), fields[i]);
                } else if let Some(&(_, elem, len)) = ARRAYS.iter().find(|a| a.0 == now) {
                    if elem != ty && !matches!(elem, "Three" | "Twelve") {
                        break;
                    }
                    let i = self.index(&format!("{len}u64"));
                    if elem != ty {
                        let fields = STRUCTS.iter().find(|s| s.0 == elem).unwrap().1;
                        let field = fields.iter().position(|f| *f == ty).unwrap_or(0);
                        if fields[field] != ty {
                            // Made, so it has to be used.
                            self.line(&format!("discard {i}"));
                            break;
                        }
                        return Some(format!("{at}[{i}].{field}"));
                    }
                    return Some(format!("{at}[{i}]"));
                } else if let Some(&(_, elem, _)) = SLICES.iter().find(|s| s.0 == now) {
                    if elem != ty || write && !now.starts_with("&mut") {
                        break;
                    }
                    let len = self.value(&format!("len {at}"));
                    let i = self.index(&len);
                    return Some(format!("{at}.*[{i}]"));
                } else if let Some(&(_, to)) = REFS.iter().find(|r| r.0 == now) {
                    if write && !now.starts_with("&mut") {
                        break;
                    }
                    (at, now) = (format!("{at}.*"), to);
                } else {
                    break;
                }
            }
        }
        None
    }

    fn index(&mut self, len: &str) -> String {
        let var = self.var("u64");
        let i = match (var, self.rng.below(20)) {
            (Some(v), 0..8) => self.value(&format!("and {v}, 1u64")),
            (_, 8) => self.operand("u64", 3),
            _ => format!("{}u64", self.rng.below(2)),
        };
        self.value(&format!("bounds {i}, {len}"))
    }

    fn part(&mut self, ty: &str) -> Option<String> {
        let path = self.path(ty, false)?;
        Some(self.value(&format!("load {path}")))
    }

    // Statements.

    fn statements(&mut self, depth: usize) {
        for _ in 0..=self.rng.below(5) {
            if self.room == 0 {
                return;
            }
            self.room -= 1;
            self.statement(depth);
        }
    }

    /// A region's: the variables it makes end with it, unless it is left.
    fn block(&mut self, depth: usize, leave: bool) {
        let first = self.vars.len();
        let before = self.live.len();
        self.statements(depth + 1);
        if leave {
            self.jump();
        } else {
            for i in self.live.split_off(before).into_iter().rev() {
                self.line(&format!("dead _{i}"));
            }
        }
        self.live.truncate(before);
        self.vars.truncate(first);
    }

    fn jump(&mut self) {
        match self.rng.below(5) {
            0 | 1 if !self.loops.is_empty() => {
                let l = self.loops[self.rng.below(self.loops.len())];
                self.line(&format!("break '{l}"));
            }
            2 if !self.loops.is_empty() => {
                let l = self.loops[self.rng.below(self.loops.len())];
                self.line(&format!("continue '{l}"));
            }
            3 if !self.now.exits.is_empty() => {
                let e = self.rng.below(self.now.exits.len());
                let value = self.now.exits[e].map_or(String::new(), |ty| format!(", {}", self.operand(ty, 0)));
                self.line(&format!("exit {}{value}", e + 1));
            }
            _ => self.leave(),
        }
    }

    fn statement(&mut self, depth: usize) {
        match self.rng.below(16) {
            0 | 1 => self.waiting(depth),
            2 if depth < 6 => self.branch(depth),
            3 if depth < 6 && self.loops.len() < 3 => self.count(depth),
            4 | 5 => self.call(depth),
            6 | 7 => {
                let ty = self.int();
                let v = self.operand(ty, 0);
                if let Some(to) = self.target(ty) {
                    self.line(&format!("{to} = {v}"));
                } else {
                    self.set_new(ty, &v);
                }
            }
            8 => {
                let ty = self.int();
                let v = self.operand(ty, 0);
                match self.path(ty, true) {
                    Some(path) => self.line(&format!("{path} = {v}")),
                    None => _ = self.set_new(ty, &v),
                }
            }
            9 => {
                let ty = self.sized();
                let v = self.operand(ty, 0);
                match self.target(ty) {
                    Some(to) if to != v => self.line(&format!("{to} = {v}")),
                    _ => _ = self.set_new(ty, &v),
                }
            }
            10 => {
                let v = self.operand("str", 0);
                self.line(&format!("print {v}"));
            }
            11 => {
                let ty = self.any();
                self.declare(ty);
            }
            12 => self.again(),
            13 => self.deep(),
            14 => self.grid(),
            _ => self.repeats(depth),
        }
    }

    /// Makes an array anew where it is: a parameter's is behind an address, which may be on the stack, as its element's may be.
    fn again(&mut self) {
        let (ty, elem, _) = ARRAYS[self.rng.below(ARRAYS.len())];
        let v = self.operand(elem, 1);
        let old = self.target(ty);
        let name = old.clone().unwrap_or_else(|| self.local(ty));
        self.line(&format!("{name} = fill {v}"));
        if old.is_none() {
            self.vars.push(Var { name, ty, fixed: false });
        }
    }

    /// References to references, to a number or to a slice.
    fn deep(&mut self) {
        let slice = self.chance(50);
        let mut ty = if slice { "&mut [i64]" } else { "i64" }.to_owned();
        let mut last = self.declare(if slice { "&mut [i64]" } else { "i64" });
        let n = 1 + self.rng.below(12);
        for _ in 0..n {
            let r = self.value(&format!("ref mut {last}"));
            ty = format!("&mut {ty}");
            last = self.local(&ty);
            self.line(&format!("{last} = {r}"));
        }
        let all = last + &".*".repeat(n);
        let place = |g: &mut Self| {
            if !slice {
                return all.clone();
            }
            let v = g.value(&format!("load {all}"));
            let len = g.value(&format!("len {v}"));
            let i = g.index(&len);
            format!("{all}.*[{i}]")
        };
        let from = place(self);
        let v = self.value(&format!("load {from}"));
        let to = place(self);
        self.line(&format!("{to} = {v}"));
        if slice {
            // The slice itself, from as deep.
            let v = self.value(&format!("ref mut {all}.*"));
            self.set_new("&mut [i64]", &v);
        }
    }

    /// The same elements by the same indices, again and again, while the indices, the slice, regions and calls change what is
    /// still true of them.
    fn repeats(&mut self, depth: usize) {
        let (elem, array, field, ty) = [
            ("Twelve", "[Twelve; 11]", 0, "i32"),
            ("Nested", "[Nested; 9]", 0, "i64"),
            ("Large", "[Large; 3]", 2, "u16"),
            ("Three", "[Three; 3]", 2, "u8"),
            ("Two", "[Two; 2]", 1, "u64"),
        ][self.rng.below(5)];
        let field = if elem == "Nested" { "0.0".into() } else { field.to_string() };
        let slices: Vec<String> = (0..=self.rng.below(2))
            .map(|_| {
                let v = self.operand(elem, 1);
                let of = self.local(array);
                self.line(&format!("{of} = fill {v}"));
                if self.chance(25) {
                    return of;
                }
                let r = self.value(&format!("ref mut {of}"));
                let v = self.value(&format!("coerce {r} to &mut [{elem}]"));
                let slice = self.local(&format!("&mut [{elem}]"));
                self.line(&format!("{slice} = {v}"));
                slice + ".*"
            })
            .collect();
        let len = array[1..array.len() - 1].split_once("; ").unwrap().1;
        let indices: Vec<String> = (0..=self.rng.below(3))
            .map(|_| {
                let i = self.local("u64");
                let to = self.rng.below(2);
                self.line(&format!("{i} = {to}u64"));
                i
            })
            .collect();
        let sum = self.local(ty);
        self.line(&format!("{sum} = 1{ty}"));
        let left = 3 + self.rng.below(12);
        let known = Repeats { slices, len, indices, field, ty, sum: sum.clone() };
        self.repeated(&known, depth, left);
        self.vars.push(Var { name: sum, ty, fixed: false });
    }

    /// The same in a region, whose locals end with it.
    fn repeated_inside(&mut self, of: &Repeats, depth: usize, steps: usize) {
        let (first, before) = (self.vars.len(), self.live.len());
        self.repeated(of, depth + 1, steps);
        for i in self.live.split_off(before).into_iter().rev() {
            self.line(&format!("dead _{i}"));
        }
        self.vars.truncate(first);
    }

    fn repeated(&mut self, of: &Repeats, depth: usize, steps: usize) {
        for _ in 0..steps {
            let i = of.indices[self.rng.below(of.indices.len())].clone();
            match self.rng.below(16) {
                0 | 1 => {
                    let v = self.value(&format!("xor {i}, 1u64"));
                    self.line(&format!("{i} = {v}"));
                }
                2 => {
                    let from = &of.indices[self.rng.below(of.indices.len())];
                    if *from != i {
                        self.line(&format!("{i} = {from}"));
                    }
                }
                3 => {
                    let [a, b] = [0, 1].map(|n| of.slices[n % of.slices.len()].strip_suffix(".*"));
                    if let (Some(a), Some(b)) = (a, b)
                        && a != b
                    {
                        self.line(&format!("{a} = {b}"));
                    }
                }
                4 if depth < 6 => {
                    let cond = self.value(&format!("eq {i}, 0u64"));
                    self.line(&format!("if {cond} {{"));
                    self.repeated_inside(of, depth, 3);
                    if self.chance(50) {
                        self.line("} else {");
                        self.repeated_inside(of, depth, 3);
                    }
                    self.line("}");
                }
                5 if depth < 6 && self.loops.len() < 3 => {
                    let label = self.labels;
                    self.labels += 1;
                    let counter = self.local("u64");
                    self.line(&format!("{counter} = 0u64"));
                    self.line(&format!("loop '{label} {{"));
                    let more = self.value(&format!("lt {counter}, 2u64"));
                    self.line(&format!("break '{label} unless {more}"));
                    let next = self.value(&format!("wrapping_add {counter}, 1u64"));
                    self.line(&format!("{counter} = {next}"));
                    self.loops.push(label);
                    self.repeated_inside(of, depth, 4);
                    self.loops.pop();
                    self.line("}");
                }
                6 if self.loops.is_empty() => self.call(depth),
                7 => self.waiting(depth.max(6)),
                n => {
                    let slice = &of.slices[self.rng.below(of.slices.len())];
                    let len = match slice.strip_suffix(".*") {
                        Some(slice) => self.value(&format!("len {slice}")),
                        None => format!("{}u64", of.len),
                    };
                    let at = self.value(&format!("bounds {i}, {len}"));
                    let place = format!("{slice}[{at}].{}", of.field);
                    let sum = &of.sum;
                    if n < 12 {
                        let v = self.value(&format!("load {place}"));
                        let v = self.value(&format!("wrapping_mul {v}, 3{}", of.ty));
                        let v = self.value(&format!("wrapping_add {sum}, {v}"));
                        self.line(&format!("{sum} = {v}"));
                    } else {
                        self.line(&format!("{place} = {sum}"));
                    }
                }
            }
        }
    }

    /// An element of an array of arrays of arrays to another, each index known only when it runs.
    fn grid(&mut self) {
        let elem = ["Twelve", "Three", "Nested", "Large"][self.rng.below(4)];
        let mut ty = elem.to_owned();
        let mut last = self.operand(elem, 1);
        for _ in 0..3 {
            ty = format!("[{ty}; 2]");
            let name = self.local(&ty);
            self.line(&format!("{name} = fill {last}"));
            last = name;
        }
        if self.chance(60) {
            let r = self.value(&format!("ref mut {last}"));
            let slice = format!("&mut [{}]", &ty[1..ty.len() - 4]);
            let v = self.value(&format!("coerce {r} to {slice}"));
            let name = self.local(&slice);
            self.line(&format!("{name} = {v}"));
            last = name + ".*";
        }
        let place = |g: &mut Self| (0..3).fold(last.clone(), |at, _| format!("{at}[{}]", g.index("2u64")));
        let v = self.operand(elem, 1);
        let (to, from) = (place(self), place(self));
        self.line(&format!("{to} = {v}"));
        let to = place(self);
        self.line(&format!("{to} = copy {from}"));
        let from = place(self);
        let name = self.local(elem);
        self.line(&format!("{name} = copy {from}"));
        self.vars.push(Var { name, ty: elem, fixed: false });
    }

    /// Makes many values, does something else, and only then uses them, in an order of its own.
    fn waiting(&mut self, depth: usize) {
        let ty = self.int();
        let n = if self.chance(30) { 8 + self.rng.below(8) } else { 1 + self.rng.below(5) };
        let mut all: Vec<String> = (0..n)
            .map(|_| match self.var(ty) {
                Some(v) if self.chance(60) => self.value(&format!("load {v}")),
                _ => {
                    let v = self.operand(ty, 1);
                    self.value(&format!("wrapping_add {v}, 1{ty}"))
                }
            })
            .collect();
        for _ in 0..self.rng.below(3) {
            match self.rng.below(4) {
                0 if depth < 6 => self.branch(depth),
                1 if depth < 6 && self.loops.len() < 3 => self.count(depth),
                2 => self.call(depth),
                _ => {
                    // What some of them are may still be in this one's register.
                    let v = self.constant(ty);
                    if let Some(to) = self.target(ty) {
                        self.line(&format!("{to} = {v}"));
                    }
                }
            }
        }
        while all.len() > 1 {
            let l = all.swap_remove(self.rng.below(all.len()));
            let r = all.swap_remove(self.rng.below(all.len()));
            let op = ["wrapping_add", "wrapping_sub", "xor", "wrapping_mul"][self.rng.below(4)];
            let v = self.value(&format!("{op} {l}, {r}"));
            all.push(v);
        }
        self.set_new(ty, &all[0].clone());
    }

    fn branch(&mut self, depth: usize) {
        let cond = self.operand("bool", 1);
        self.line(&format!("if {cond} {{"));
        let leave = self.chance(25);
        self.block(depth, leave);
        if self.chance(50) {
            self.line("} else {");
            let leave = self.chance(15) && !leave;
            self.block(depth, leave);
        }
        self.line("}");
    }

    /// A loop of a few turns.
    fn count(&mut self, depth: usize) {
        let label = self.labels;
        self.labels += 1;
        let counter = self.local("u64");
        self.line(&format!("{counter} = 0u64"));
        self.vars.push(Var { name: counter.clone(), ty: "u64", fixed: true });
        self.line(&format!("loop '{label} {{"));
        let turns = 1 + self.rng.below(3);
        let more = self.value(&format!("lt {counter}, {turns}u64"));
        self.line(&format!("break '{label} unless {more}"));
        let next = self.value(&format!("wrapping_add {counter}, 1u64"));
        self.line(&format!("{counter} = {next}"));
        self.loops.push(label);
        let leave = self.chance(10);
        self.block(depth, leave);
        self.loops.pop();
        self.line("}");
    }

    fn call(&mut self, depth: usize) {
        if self.functions.is_empty() || self.calls == 0 {
            return;
        }
        self.calls -= 1;
        let i = self.rng.below(self.functions.len());
        let f = self.functions[i].clone();
        let args: Vec<String> = f.params.iter().map(|p| self.operand(p, 1)).collect();
        let call = format!("call f{i}({})", args.join(", "));
        let value = f.ret.is_none_or(|t| is_int(t) || t == "bool");
        let mut to = None;
        let v = match f.ret {
            None => {
                self.line(&call);
                None
            }
            Some(_) if value => Some(self.value(&call)),
            Some(ty) => {
                let name = self.local(ty);
                self.line(&format!("{name} = {call}"));
                to = Some(Var { name, ty, fixed: false });
                None
            }
        };
        for (e, carried) in (1..).zip(&f.exits) {
            let first = self.vars.len();
            if let Some(ty) = *carried {
                let name = format!("_{}", self.locals);
                self.locals += 1;
                self.line(&format!("on_exit {e}, {name}: {ty} {{"));
                self.vars.push(Var { name, ty, fixed: false });
            } else {
                self.line(&format!("on_exit {e} {{"));
            }
            self.block(depth.max(5), true);
            self.vars.truncate(first);
            self.line("}");
        }
        self.vars.extend(to);
        if let (Some(v), Some(ty)) = (v, f.ret) {
            if self.chance(20) {
                self.line(&format!("discard {v}"));
            } else {
                self.set_new(ty, &v);
            }
        }
    }
}

/// Takes out whatever it can while `fails` holds, which says no to a text that is no program.
pub(crate) fn shrink(text: &str, fails: &dyn Fn(&str) -> bool) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    loop {
        let before = lines.len();
        let mut size = lines.len() / 2;
        while size > 0 {
            let mut at = 0;
            while at + size <= lines.len() {
                let mut less = lines.clone();
                less.drain(at..at + size);
                let less = numbered(&less);
                if fails(&(less.join("\n") + "\n")) {
                    lines = less;
                } else {
                    at += size.div_ceil(2);
                }
            }
            size /= 2;
        }
        // A local's whole life at once: its lines are far apart.
        for l in 0..60 {
            let name = format!("_{l}");
            for f in 0..5 {
                let mut function = 0;
                let less: Vec<String> = lines
                    .iter()
                    .filter(|line| {
                        function += usize::from(line.starts_with("fn "));
                        let head = line.trim_start().trim_start_matches("live ").trim_start_matches("dead ");
                        let whole = head.split([' ', ':', '.', '[']).next() == Some(name.as_str());
                        function != f || !whole
                    })
                    .cloned()
                    .collect();
                if less.len() < lines.len() {
                    let less = numbered(&less);
                    if fails(&(less.join("\n") + "\n")) {
                        lines = less;
                    }
                }
            }
        }
        // A value for a constant.
        let mut at = 0;
        while at < lines.len() {
            let made = lines[at].trim_start().split_once(" = ").filter(|(name, _)| name.starts_with('%')).map(|(name, _)| name.to_owned());
            let smaller = made.and_then(|name| {
                let same = |c: Option<char>| !c.is_some_and(|c| c.is_ascii_digit());
                INTS.iter().map(|ty| format!("1{ty}")).chain(["true".into()]).find_map(|constant| {
                    let mut less = lines.clone();
                    less.remove(at);
                    // Its use is after it, in the same function, and there is one.
                    let user =
                        less[at..].iter_mut().find(|l| l.match_indices(&name).any(|(i, _)| same(l[i + name.len()..].chars().next())))?;
                    *user = user.replacen(&name, &constant, 1);
                    fails(&(less.join("\n") + "\n")).then_some(less)
                })
            });
            match smaller {
                Some(less) => lines = less,
                None => at += 1,
            }
        }
        if lines.len() == before {
            return lines.join("\n") + "\n";
        }
    }
}

/// The lines with each function's locals numbered in their order again.
fn numbered(lines: &[String]) -> Vec<String> {
    let mut names = HashMap::new();
    let mut out = Vec::new();
    for line in lines {
        if line.starts_with("fn ") {
            names = (0..line.matches(": ").count()).map(|i| (i.to_string(), i)).collect();
        } else if let Some(rest) = line.strip_prefix("live _").or_else(|| line.strip_prefix("on_exit ")?.split_once(", _").map(|e| e.1)) {
            let n = names.values().max().map_or(0, |n| n + 1);
            names.insert(rest.split(':').next().unwrap().to_owned(), n);
        }
        let mut parts = line.split(" _").map(str::to_owned).collect::<Vec<_>>();
        if let Some(first) = parts[0].strip_prefix('_') {
            parts[0] = first.to_owned();
            parts.insert(0, String::new());
        }
        let mut text = parts[0].clone();
        for p in &parts[1..] {
            let end = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
            let lead = if text.is_empty() && !line.starts_with(' ') { "" } else { " " };
            let n = names.get(&p[..end]).map_or_else(|| p[..end].to_owned(), usize::to_string);
            write!(text, "{lead}_{n}{}", &p[end..]).unwrap();
        }
        out.push(text);
    }
    out
}
