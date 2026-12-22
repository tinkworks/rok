//! Reads the text form of MIR, for tests that need no front end. docs/mir.md describes it.

use std::collections::HashMap;
use std::fmt;

use super::number::Int;
use super::{Arg, BinOp, Body, Builder, Builtin, CmpOp, Defs, Fit, Label, LocalId, Overflow, Proj, validate, validate_calls};
use crate::check::{Scalar, ScalarKind, Space, Ty, TypeKind, Types};
use crate::query::DefId;
use crate::syntax::{NodeId, unescape};

/// As deep as types may nest.
const MAX_DEPTH: usize = 256;

/// The functions of a text. A definition's number is its place among all that the text names, structs included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub names: Vec<String>,
    /// Those with a body, in order.
    pub bodies: Vec<(DefId, Body)>,
}

impl Program {
    pub fn def(&self, name: &str) -> Option<DefId> {
        self.names.iter().position(|n| n == name).map(|i| DefId(super::index(i)))
    }

    /// As text again.
    pub fn print(&self) -> String {
        let bodies: Vec<_> = self.bodies.iter().map(|(d, b)| (*d, b)).collect();
        super::print(&bodies, &|d| self.names.get(d.0 as usize).cloned().unwrap_or_else(|| format!("d{}", d.0)))
    }
}

impl super::Code for Program {
    fn body(&self, def: DefId) -> Option<&Body> {
        self.bodies.binary_search_by_key(&def, |b| b.0).ok().map(|i| &self.bodies[i].1)
    }
}

/// What is wrong with a text, or with the MIR in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// From 1.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

/// Reads functions, and checks that they are valid and agree with each other.
pub fn parse(text: &str) -> Result<Program, ParseError> {
    let tokens = tokens(text)?;
    let mut p = Parser { tokens: &tokens, at: 0, decls: Decls::default() };
    let starts = p.items()?;
    let mut bodies: Vec<(DefId, Body)> = Vec::new();
    let mut lines_of = Vec::new();
    let mut builder = Builder::new();
    for (def, at) in starts {
        p.at = at;
        let line = p.line();
        let (body, lines) = p.body(def, &mut builder)?;
        validate(&body).map_err(|e| ParseError { line: e.at.map_or(line, |i| lines[i.index()]), message: e.why })?;
        bodies.push((def, body));
        lines_of.push(lines);
    }
    let program = Program { names: p.decls.items.into_iter().map(|d| d.name).collect(), bodies };
    for ((_, body), lines) in program.bodies.iter().zip(&lines_of) {
        validate_calls(body, &|d| super::Code::body(&program, d))
            .map_err(|e| ParseError { line: e.at.map_or(1, |i| lines[i.index()]), message: e.why })?;
    }
    Ok(program)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'t> {
    /// Letters, digits and `_`.
    Word(&'t str),
    /// With its quotes.
    Str(&'t str),
    Sign(char),
    Arrow,
    End,
}

/// Every token and its line; the last is `End`.
fn tokens(text: &str) -> Result<Vec<(Token<'_>, usize)>, ParseError> {
    let mut out = Vec::new();
    let mut line = 1;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let word = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let (token, len) = if c == '\n' {
            line += 1;
            (None, 1)
        } else if c.is_whitespace() {
            (None, c.len_utf8())
        } else if rest.starts_with("//") {
            (None, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("->") {
            (Some(Token::Arrow), 2)
        } else if word > 0 {
            (Some(Token::Word(&rest[..word])), word)
        } else if c == '"' {
            let mut escaped = false;
            let end = rest[1..].find(|c| {
                let ends = c == '\n' || (c == '"' && !escaped);
                escaped = c == '\\' && !escaped;
                ends
            });
            let end = end.map(|e| e + 2).filter(|&e| rest[..e].ends_with('"'));
            let end = end.ok_or_else(|| ParseError { line, message: "a string doesn't end".into() })?;
            (Some(Token::Str(&rest[..end])), end)
        } else {
            (Some(Token::Sign(c)), c.len_utf8())
        };
        out.extend(token.map(|t| (t, line)));
        rest = &rest[len..];
    }
    out.push((Token::End, line));
    Ok(out)
}

struct Decl {
    name: String,
    /// A struct's fields or a function's parameters.
    parts: Vec<Ty>,
    /// Of a function.
    ret: Option<Ty>,
    exits: Vec<Ty>,
}

/// What comes before a function's body.
struct Header {
    params: Vec<(Ty, NodeId)>,
    ret: Ty,
    exits: Vec<Ty>,
}

/// Everything a text names.
#[derive(Default)]
struct Decls {
    types: Types,
    items: Vec<Decl>,
}

impl Defs for Decls {
    fn types(&self, _: DefId) -> Option<&Types> {
        Some(&self.types)
    }

    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        self.items.get(def.0 as usize)?.parts.get(i).copied()
    }

    fn ret(&self, def: DefId) -> Ty {
        self.items.get(def.0 as usize).and_then(|d| d.ret).unwrap_or(Ty::ERROR)
    }

    fn exit(&self, def: DefId, i: usize) -> Option<Ty> {
        self.items.get(def.0 as usize)?.exits.get(i).copied()
    }
}

type Parse<T = ()> = Result<T, ParseError>;

struct Parser<'t> {
    tokens: &'t [(Token<'t>, usize)],
    at: usize,
    decls: Decls,
}

/// An open region of the text.
enum Region<'t> {
    If,
    Else,
    Loop(&'t str, Label),
    OnExit,
}

/// What a line of a body names.
#[derive(Default)]
struct Names<'t> {
    values: HashMap<&'t str, Arg>,
    regions: Vec<Region<'t>>,
}

/// A place, as it is written.
type Path = (LocalId, Vec<Proj>);

impl<'t> Parser<'t> {
    fn peek(&self) -> Token<'t> {
        self.tokens[self.at].0
    }

    fn line(&self) -> usize {
        self.tokens[self.at].1
    }

    /// The token here, and moves on but at the end.
    fn next(&mut self) -> Token<'t> {
        let t = self.peek();
        self.at = (self.at + 1).min(self.tokens.len() - 1);
        t
    }

    fn fail<T>(&self, message: impl Into<String>) -> Parse<T> {
        // Most mistakes are found just after them.
        Err(ParseError { line: self.tokens[self.at.saturating_sub(1)].1, message: message.into() })
    }

    fn eat(&mut self, t: Token<'_>) -> bool {
        let is = self.peek() == t;
        if is {
            self.next();
        }
        is
    }

    fn sign(&mut self, c: char) -> Parse {
        let found = self.next();
        if found == Token::Sign(c) { Ok(()) } else { self.fail(format!("expected `{c}`, found {found:?}")) }
    }

    fn word(&mut self) -> Parse<&'t str> {
        match self.next() {
            Token::Word(w) => Ok(w),
            t => self.fail(format!("expected a word, found {t:?}")),
        }
    }

    fn keyword(&mut self, want: &str) -> Parse {
        let found = self.next();
        if found == Token::Word(want) { Ok(()) } else { self.fail(format!("expected `{want}`, found {found:?}")) }
    }

    fn number<T: std::str::FromStr>(&mut self) -> Parse<T> {
        let w = self.word()?;
        w.parse().or_else(|_| self.fail(format!("`{w}` is no number that can be here")))
    }

    /// The node a line ends with, or none.
    fn node(&mut self) -> Parse<NodeId> {
        if self.eat(Token::Sign('@')) { self.number().map(NodeId) } else { Ok(NodeId(0)) }
    }

    fn list<T>(&mut self, close: char, mut one: impl FnMut(&mut Self) -> Parse<T>) -> Parse<Vec<T>> {
        let mut all = Vec::new();
        while !self.eat(Token::Sign(close)) {
            if !all.is_empty() {
                self.sign(',')?;
            }
            all.push(one(self)?);
        }
        Ok(all)
    }

    // Definitions.

    /// Reads the names and headers, and gives where each body starts.
    fn items(&mut self) -> Parse<Vec<(DefId, usize)>> {
        // The names first: a header may use one that comes later.
        let mut depth = 0;
        for i in 0..self.tokens.len() {
            match self.tokens[i].0 {
                Token::Sign('{') => depth += 1,
                Token::Sign('}') => depth -= 1,
                Token::Word(w @ ("fn" | "struct")) if depth == 0 => {
                    self.at = i + 1;
                    let name = self.word()?;
                    if self.decls.items.iter().any(|d| d.name == name) {
                        return self.fail(format!("`{name}` is defined twice"));
                    }
                    let ret = (w == "fn").then_some(Ty::UNIT);
                    self.decls.items.push(Decl { name: name.into(), parts: Vec::new(), ret, exits: Vec::new() });
                }
                _ => {}
            }
        }
        self.at = 0;
        let mut starts = Vec::new();
        for i in 0.. {
            if self.peek() == Token::End {
                break;
            }
            let start = self.at;
            match self.word()? {
                "struct" => {
                    self.word()?;
                    self.sign('{')?;
                    self.decls.items[i].parts = self.list('}', |p| p.ty(0))?;
                }
                "fn" => {
                    let Header { params, ret, exits } = self.header()?;
                    let name = std::mem::take(&mut self.decls.items[i].name);
                    self.decls.items[i] = Decl { name, parts: params.into_iter().map(|p| p.0).collect(), ret: Some(ret), exits };
                    if !self.eat(Token::Sign(';')) {
                        starts.push((DefId(super::index(i)), start));
                        self.skip_body()?;
                    }
                }
                w => return self.fail(format!("expected `fn` or `struct`, found `{w}`")),
            }
        }
        self.finite()?;
        Ok(starts)
    }

    fn skip_body(&mut self) -> Parse {
        self.sign('{')?;
        let mut depth = 1;
        while depth > 0 {
            match self.next() {
                Token::Sign('{') => depth += 1,
                Token::Sign('}') => depth -= 1,
                Token::End => return self.fail("a function doesn't end"),
                _ => {}
            }
        }
        Ok(())
    }

    /// An error if a struct contains itself.
    fn finite(&self) -> Parse {
        let Decls { types, items } = &self.decls;
        let inner = |mut ty: Ty| loop {
            match types.kind(ty) {
                TypeKind::Array { elem, .. } => ty = elem,
                TypeKind::Struct(def) => return Some(def.0 as usize),
                _ => return None,
            }
        };
        let mut done: Vec<bool> = items.iter().map(|d| d.ret.is_some()).collect();
        while let Some(i) = done.iter().position(|d| !d) {
            let next = (i..items.len()).find(|&i| !done[i] && items[i].parts.iter().all(|&t| inner(t).is_none_or(|d| done[d])));
            let Some(next) = next else { return self.fail(format!("`{}` contains itself", items[i].name)) };
            done[next] = true;
        }
        Ok(())
    }

    /// From a function's name to its result.
    fn header(&mut self) -> Parse<Header> {
        self.word()?;
        self.sign('(')?;
        let mut n = 0;
        let params = self.list(')', |p| {
            if p.eat(Token::Word(&format!("_{n}"))) {
                p.sign(':')?;
            }
            n += 1;
            Ok((p.ty(0)?, p.node()?))
        })?;
        let ret = if self.eat(Token::Arrow) { self.ty(0)? } else { Ty::UNIT };
        let exits = if self.eat(Token::Word("exits")) { self.exits()? } else { Vec::new() };
        Ok(Header { params, ret, exits })
    }

    /// How many exits there are, or what each carries: `2`, or `(_, i64)`.
    fn exits(&mut self) -> Parse<Vec<Ty>> {
        if self.eat(Token::Sign('(')) {
            return self.list(')', |p| if p.eat(Token::Word("_")) { Ok(Ty::UNIT) } else { p.ty(0) });
        }
        let n: u16 = self.number()?;
        Ok(vec![Ty::UNIT; n.into()])
    }

    // Types.

    /// A type of [`Decls::types`].
    fn ty(&mut self, depth: usize) -> Parse<Ty> {
        if depth == MAX_DEPTH {
            return self.fail("a type nests too deep");
        }
        let kind = match self.next() {
            Token::Sign('&') => {
                let mutable = self.eat(Token::Word("mut"));
                TypeKind::Ref { space: Space::Host, mutable, to: self.ty(depth + 1)? }
            }
            Token::Sign('[') => {
                let elem = self.ty(depth + 1)?;
                let kind =
                    if self.eat(Token::Sign(';')) { TypeKind::Array { elem, len: self.number()? } } else { TypeKind::Slice { elem } };
                self.sign(']')?;
                kind
            }
            Token::Word(w) => return self.named_ty(w),
            t => return self.fail(format!("expected a type, found {t:?}")),
        };
        Ok(self.decls.types.add_kind(kind))
    }

    fn named_ty(&mut self, name: &str) -> Parse<Ty> {
        match (name, scalar(name)) {
            ("bool", _) => return Ok(Ty::BOOL),
            ("str", _) => return Ok(Ty::STR),
            ("i64", _) => return Ok(Ty::I64),
            ("u64", _) => return Ok(Ty::U64),
            (_, Some(s)) => return Ok(self.decls.types.add_kind(TypeKind::Scalar(s))),
            _ => {}
        }
        match self.decls.items.iter().position(|d| d.name == name && d.ret.is_none()) {
            Some(i) => Ok(self.decls.types.add_kind(TypeKind::Struct(DefId(super::index(i))))),
            None => self.fail(format!("no type is named `{name}`")),
        }
    }

    // Bodies.

    /// A function, and the line of each of its operations.
    fn body(&mut self, def: DefId, b: &mut Builder) -> Parse<(Body, Vec<usize>)> {
        *b = Builder::new();
        self.keyword("fn")?;
        let Header { params, ret, exits } = self.header()?;
        for (ty, node) in params {
            let ty = b.ty(&self.decls.types, ty, &self.decls);
            b.param(ty, node);
        }
        debug_assert_eq!(self.decls.ret(def), ret);
        let ret = b.ty(&self.decls.types, ret, &self.decls);
        b.returns(ret);
        let exits: Vec<Ty> = exits.into_iter().map(|ty| b.ty(&self.decls.types, ty, &self.decls)).collect();
        b.exits(&exits);
        self.sign('{')?;
        let mut names = Names::default();
        let mut lines = Vec::new();
        loop {
            let line = self.line();
            let closes = self.peek() == Token::Sign('}');
            if closes && names.regions.is_empty() {
                self.next();
                break;
            }
            if !closes && !b.reachable() {
                self.next();
                return self.fail("this is never reached");
            }
            // The node is at the line's end, but the builder has to know it first.
            let start = self.at;
            b.at(self.node_ahead()?);
            self.at = start;
            let before = b.count();
            self.line_of(b, &mut names)?;
            self.node()?;
            if b.count() != before + 1 {
                return self.fail("this does nothing");
            }
            lines.push(line);
        }
        Ok((b.take(), lines))
    }

    /// The node at the end of the line of text here.
    fn node_ahead(&mut self) -> Parse<NodeId> {
        let line = self.line();
        while self.peek() != Token::End && self.line() == line && self.peek() != Token::Sign('@') {
            self.next();
        }
        if self.line() == line { self.node() } else { Ok(NodeId(0)) }
    }

    fn line_of(&mut self, b: &mut Builder, names: &mut Names<'t>) -> Parse {
        match self.next() {
            Token::Sign('}') => self.close(b, names)?,
            Token::Sign('%') => {
                let name = self.word()?;
                self.sign('=')?;
                let value = self.value(b, names)?;
                if names.values.insert(name, value).is_some() {
                    return self.fail(format!("%{name} is made twice"));
                }
            }
            Token::Word(w) if w.starts_with('_') && w != "_" => self.assignment(w, b, names)?,
            Token::Word("live") => {
                let ty = self.new_local(b)?;
                b.local(ty);
            }
            Token::Word("dead") => {
                let w = self.word()?;
                let l = self.local(w, b)?;
                b.dead(l);
            }
            Token::Word("call") => {
                if self.call(b, names, None)?.is_some() {
                    return self.fail("the call's value needs a name");
                }
            }
            Token::Word("print") => {
                let of = self.arg(b, names)?;
                b.print(of);
            }
            Token::Word("print_i64") => {
                let of = self.arg(b, names)?;
                b.print_i64(of);
            }
            Token::Word("debug") => {
                let of = self.arg(b, names)?;
                b.debug(of);
            }
            Token::Word("discard") => {
                let of = self.arg(b, names)?;
                b.discard(of);
            }
            Token::Word("if") => {
                let cond = self.arg(b, names)?;
                self.sign('{')?;
                b.begin_if(cond);
                names.regions.push(Region::If);
            }
            Token::Word("loop") => {
                self.sign('\'')?;
                let name = self.word()?;
                self.sign('{')?;
                names.regions.push(Region::Loop(name, b.begin_loop()));
            }
            Token::Word("on_exit") => {
                let exit = self.number()?;
                let carries = if self.eat(Token::Sign(',')) { self.new_local(b)? } else { Ty::UNIT };
                self.sign('{')?;
                b.begin_on_exit(exit, carries);
                names.regions.push(Region::OnExit);
            }
            Token::Word("break") => {
                let from = self.label(names)?;
                if self.eat(Token::Word("unless")) {
                    let cond = self.arg(b, names)?;
                    b.break_unless(cond, from);
                } else {
                    b.break_(from);
                }
            }
            Token::Word("continue") => {
                let with = self.label(names)?;
                b.continue_(with);
            }
            Token::Word("return") => {
                let line = self.tokens[self.at - 1].1;
                let none = self.line() != line || matches!(self.peek(), Token::Sign('}' | '@') | Token::End);
                let value = if none { None } else { Some(self.arg(b, names)?) };
                b.ret(value);
            }
            Token::Word("exit") => {
                let exit = self.number()?;
                let value = if self.eat(Token::Sign(',')) { Some(self.arg(b, names)?) } else { None };
                b.exit(exit, value);
            }
            t => return self.fail(format!("no operation begins with {t:?}")),
        }
        Ok(())
    }

    /// The next local's name and type, which it gives.
    fn new_local(&mut self, b: &mut Builder) -> Parse<Ty> {
        let w = self.word()?;
        if w != format!("_{}", b.locals()) {
            return self.fail(format!("the next local is _{}", b.locals()));
        }
        self.sign(':')?;
        let ty = self.ty(0)?;
        Ok(b.ty(&self.decls.types, ty, &self.decls))
    }

    fn close(&mut self, b: &mut Builder, names: &mut Names<'t>) -> Parse {
        let open = names.regions.pop();
        if self.eat(Token::Word("else")) {
            if !matches!(open, Some(Region::If)) {
                return self.fail("an `else` without an `if`");
            }
            self.sign('{')?;
            b.begin_else();
            names.regions.push(Region::Else);
        } else {
            b.end();
        }
        Ok(())
    }

    fn label(&mut self, names: &Names<'t>) -> Parse<Label> {
        self.sign('\'')?;
        let name = self.word()?;
        let found = names.regions.iter().rev().find_map(|r| match r {
            Region::Loop(n, label) if *n == name => Some(*label),
            _ => None,
        });
        found.map_or_else(|| self.fail(format!("no loop around this is named '{name}")), Ok)
    }

    fn local(&self, word: &str, b: &Builder) -> Parse<LocalId> {
        let i = word.strip_prefix('_').and_then(|n| n.parse().ok()).filter(|&i: &u32| (i as usize) < b.locals());
        i.map_or_else(|| self.fail(format!("`{word}` is no local that has begun")), |i| Ok(LocalId(i)))
    }

    /// A line that begins with a local.
    fn assignment(&mut self, word: &str, b: &mut Builder, names: &Names<'t>) -> Parse {
        let (to, path) = self.path(word, b, names)?;
        self.sign('=')?;
        if self.eat(Token::Word("copy")) {
            let w = self.word()?;
            let (from, from_path) = self.path(w, b, names)?;
            b.copy(to, &path, from, &from_path);
        } else if !path.is_empty() {
            let value = self.arg(b, names)?;
            b.store(to, &path, value);
        } else if self.eat(Token::Word("call")) {
            self.call(b, names, Some(to))?;
        } else if self.eat(Token::Word("fill")) {
            let value = self.arg(b, names)?;
            b.fill(to, value);
        } else if self.eat(Token::Word("make")) {
            self.sign('(')?;
            let parts = self.list(')', |p| p.arg(b, names))?;
            b.make(to, &parts);
        } else {
            let value = self.arg(b, names)?;
            b.set(to, value);
        }
        Ok(())
    }

    /// The way from a local, whose name was just read.
    fn path(&mut self, word: &str, b: &mut Builder, names: &Names<'t>) -> Parse<Path> {
        let local = self.local(word, b)?;
        let mut path = Vec::new();
        loop {
            path.push(if self.eat(Token::Sign('.')) {
                if self.eat(Token::Sign('*')) { Proj::Deref } else { Proj::Field(self.number()?) }
            } else if self.eat(Token::Sign('[')) {
                let i = self.arg(b, names)?;
                self.sign(']')?;
                Proj::Index(i)
            } else {
                return Ok((local, path));
            });
        }
    }

    fn arg(&mut self, b: &mut Builder, names: &Names<'t>) -> Parse<Arg> {
        match self.next() {
            Token::Sign('%') => {
                let name = self.word()?;
                names.values.get(name).map_or_else(|| self.fail(format!("%{name} isn't made before this")), |&v| Ok(v))
            }
            Token::Word("true") => Ok(Arg::bool(true)),
            Token::Word("false") => Ok(Arg::bool(false)),
            Token::Word("move") => {
                let w = self.word()?;
                self.local(w, b).map(Arg::Move)
            }
            Token::Word(w) if w.starts_with('_') => self.local(w, b).map(Arg::Copy),
            Token::Word(w) => self.int(w, false, b),
            Token::Sign('-') => {
                let w = self.word()?;
                self.int(w, true, b)
            }
            Token::Str(s) => Ok(b.text(&unescape(s))),
            t => self.fail(format!("expected an operand, found {t:?}")),
        }
    }

    /// A number and its type: `7i64`.
    fn int(&mut self, word: &str, negative: bool, b: &mut Builder) -> Parse<Arg> {
        let digits = word.find(|c: char| !c.is_ascii_digit()).unwrap_or(word.len());
        let (Ok(n), Some(s)) = (word[..digits].parse::<u64>(), scalar(&word[digits..])) else {
            return self.fail(format!("`{word}` is no operand; a number is written with its type, as `7i64`"));
        };
        let n = if negative { -i128::from(n) } else { i128::from(n) };
        let (bits, fits) = Int { signed: s.kind == ScalarKind::Signed, bits: s.bits }.write(n);
        if !fits {
            return self.fail(format!("{n} doesn't fit"));
        }
        let ty = self.named_ty(&word[digits..])?;
        Ok(Arg::Bits(b.ty(&self.decls.types, ty, &self.decls), bits))
    }

    /// What comes after `call`.
    fn call(&mut self, b: &mut Builder, names: &Names<'t>, to: Option<LocalId>) -> Parse<Option<Arg>> {
        let name = self.word()?;
        let Some(i) = self.decls.items.iter().position(|d| d.name == name && d.ret.is_some()) else {
            return self.fail(format!("no function is named `{name}`"));
        };
        let def = DefId(super::index(i));
        self.sign('(')?;
        let args = self.list(')', |p| p.arg(b, names))?;
        if args.len() != self.decls.items[i].parts.len() {
            return self.fail(format!("`{name}` takes {} arguments", self.decls.items[i].parts.len()));
        }
        Ok(match to {
            Some(to) => {
                b.call_into(to, def, &self.decls, &args);
                None
            }
            None => b.call(def, &self.decls, &args),
        })
    }

    /// What gives a value, after `%0 =`.
    fn value(&mut self, b: &mut Builder, names: &Names<'t>) -> Parse<Arg> {
        let word = self.word()?;
        let (how, rest) = match word.split_once('_') {
            Some((how, rest)) => (Some(how), rest),
            None => (None, word),
        };
        let overflow = Overflow::ALL.iter().copied().find(|o| Some(o.name()) == how);
        if let Some(op) = BinOp::ALL.iter().copied().find(|o| o.name() == rest && o.can_overflow() == overflow.is_some()) {
            let (left, right) = self.two(b, names)?;
            return Ok(b.binary(op, overflow.unwrap_or(Overflow::Wraps), left, right));
        }
        if let Some(op) = CmpOp::ALL.iter().copied().find(|o| o.name() == word) {
            let (left, right) = self.two(b, names)?;
            return Ok(b.compare(op, left, right));
        }
        if let (Some(fit), "convert") = (Fit::ALL.iter().copied().find(|f| Some(f.name()) == how), rest) {
            let of = self.arg(b, names)?;
            let ty = self.to(b)?;
            return Ok(b.convert(fit, of, ty));
        }
        if let (Some(overflow), "neg") = (overflow, rest) {
            let of = self.arg(b, names)?;
            return Ok(b.neg(overflow, of));
        }
        Ok(match word {
            "load" => {
                let w = self.word()?;
                let (from, path) = self.path(w, b, names)?;
                b.load(from, &path)
            }
            "ref" => {
                let mutable = self.eat(Token::Word("mut"));
                let w = self.word()?;
                let (to, path) = self.path(w, b, names)?;
                b.reference(mutable, to, &path)
            }
            "coerce" => {
                let of = self.arg(b, names)?;
                let ty = self.to(b)?;
                b.coerce(of, ty)
            }
            "len" => {
                let of = self.arg(b, names)?;
                b.len(of)
            }
            "bounds" => {
                let (index, len) = self.two(b, names)?;
                b.bounds(index, len)
            }
            "not" => {
                let of = self.arg(b, names)?;
                b.not(of)
            }
            "alloc_array" => {
                let len = self.arg(b, names)?;
                let ty = self.to(b)?;
                b.builtin(Builtin::AllocArray, ty, len)
            }
            "call" => match self.call(b, names, None)? {
                Some(v) => v,
                None => return self.fail("the call gives no value"),
            },
            w => return self.fail(format!("no operation is named `{w}`")),
        })
    }

    fn two(&mut self, b: &mut Builder, names: &Names<'t>) -> Parse<(Arg, Arg)> {
        let left = self.arg(b, names)?;
        self.sign(',')?;
        Ok((left, self.arg(b, names)?))
    }

    /// The type after `to`.
    fn to(&mut self, b: &mut Builder) -> Parse<Ty> {
        self.keyword("to")?;
        let ty = self.ty(0)?;
        Ok(b.ty(&self.decls.types, ty, &self.decls))
    }
}

/// A scalar or vector by its name: `u8`, `i32x4`.
fn scalar(name: &str) -> Option<Scalar> {
    let kind = match name.as_bytes().first()? {
        b'i' => ScalarKind::Signed,
        b'u' => ScalarKind::Unsigned,
        _ => return None,
    };
    let (bits, lanes) = name[1..].split_once('x').unwrap_or((&name[1..], "1"));
    let bits = bits.parse().ok().filter(|b| (1..=64).contains(b))?;
    Some(Scalar { kind, bits, lanes: lanes.parse().ok()? })
}
