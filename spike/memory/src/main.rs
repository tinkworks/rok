//! `program NAME THREADS` acts like a compiler, a server or a tool, or makes trees, on the allocator it was built with.
//! macOS only: it asks the system there for its own memory. Every design is compiled in each build, used or not.
#![allow(dead_code)]
use std::alloc::{GlobalAlloc, Layout};
use std::collections::HashMap;
use std::fmt::Write;
use std::hint::black_box;
use std::sync::Mutex;
use std::time::Instant;
mod arena;
mod lists;
mod pages;
mod sys;
#[cfg(not(any(feature = "lists", feature = "pages", feature = "arena", feature = "mimalloc")))]
#[global_allocator]
static G: std::alloc::System = std::alloc::System;
#[cfg(feature = "lists")]
#[global_allocator]
static G: lists::Lists = lists::Lists;
#[cfg(feature = "pages")]
#[global_allocator]
static G: pages::Pages = pages::Pages;
#[cfg(feature = "arena")]
#[global_allocator]
static G: arena::Arenas = arena::Arenas;
#[cfg(feature = "mimalloc")]
#[global_allocator]
static G: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(feature = "arena")]
use arena::{keep, scope};
#[cfg(not(feature = "arena"))]
fn scope<R>(f: impl FnOnce() -> R) -> R {
    f()
}
#[cfg(not(feature = "arena"))]
fn keep<R>(f: impl FnOnce() -> R) -> R {
    f()
}
/// What an arena's scope holds isn't walked to free it.
fn done<T>(x: T) {
    if cfg!(feature = "arena") { std::mem::forget(x) } else { drop(x) }
}
unsafe fn regrow(a: &impl GlobalAlloc, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
    unsafe {
        if l.align() <= 16 && sys::in_place(p, l.size(), n) {
            return p;
        }
        let q = a.alloc(Layout::from_size_align_unchecked(n, l.align()));
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(n));
            a.dealloc(p, l)
        }
        q
    }
}
unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, out: *mut u64) -> i32;
}
struct Use {
    now: u64,
    peak: u64,
    instructions: u64,
    cycles: u64,
}
fn usage() -> Use {
    let mut b = [0u64; 80];
    assert_eq!(unsafe { proc_pid_rusage(std::process::id() as i32, 4, b.as_mut_ptr()) }, 0);
    let f = &b[2..];
    Use { now: f[7], peak: f[28], instructions: f[29], cycles: f[30] }
}
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 8) % n
    }
}

// A compiler: tokens, a tree of boxes, names in a map, and a flat result that is kept.
enum Expr {
    Num(i64),
    Name(String),
    Bin(u8, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}
enum Stmt {
    Let(String, Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Do(Expr),
}
fn source(r: &mut Rng, id: u64) -> String {
    let mut s = format!("fn f{id} ");
    fn expr(r: &mut Rng, s: &mut String, depth: u32) {
        match if depth == 0 { r.below(2) } else { r.below(5) } {
            0 => {
                let _ = write!(s, "{} ", r.below(1000));
            }
            1 => {
                let _ = write!(s, "name_{} ", r.below(30));
            }
            2 | 3 => {
                s.push_str("( ");
                expr(r, s, depth - 1);
                s.push_str("+ ");
                expr(r, s, depth - 1);
                s.push_str(") ");
            }
            _ => {
                let _ = write!(s, "call_{} [ ", r.below(500));
                for _ in 0..r.below(4) {
                    expr(r, s, depth - 1)
                }
                s.push_str("] ");
            }
        }
    }
    fn stmts(r: &mut Rng, s: &mut String, n: u64, depth: u32) {
        for _ in 0..n {
            match r.below(if depth == 0 { 6 } else { 8 }) {
                0..4 => {
                    let _ = write!(s, "let name_{} ", r.below(30));
                    expr(r, s, 3)
                }
                4..6 => {
                    s.push_str("do ");
                    expr(r, s, 4)
                }
                _ => {
                    s.push_str("if ");
                    expr(r, s, 2);
                    s.push_str("{ ");
                    stmts(r, s, 3, depth - 1);
                    s.push_str("} { ");
                    stmts(r, s, 2, depth - 1);
                    s.push_str("} ");
                }
            }
        }
    }
    stmts(r, &mut s, 12, 2);
    s
}
struct Parser<'a> {
    t: Vec<&'a str>,
    at: usize,
}
impl Parser<'_> {
    fn expr(&mut self) -> Expr {
        let t = self.t[self.at];
        self.at += 1;
        match t.as_bytes()[0] {
            b'0'..=b'9' => Expr::Num(t.parse().unwrap()),
            b'(' => {
                let a = self.expr();
                self.at += 1;
                let b = self.expr();
                self.at += 1;
                Expr::Bin(b'+', Box::new(a), Box::new(b))
            }
            b'c' => {
                self.at += 1;
                let mut v = Vec::new();
                while self.t[self.at] != "]" {
                    v.push(self.expr())
                }
                self.at += 1;
                Expr::Call(t.to_string(), v)
            }
            _ => Expr::Name(t.to_string()),
        }
    }
    fn stmts(&mut self) -> Vec<Stmt> {
        let mut v = Vec::new();
        while self.at < self.t.len() && self.t[self.at] != "}" {
            let t = self.t[self.at];
            self.at += 1;
            v.push(match t {
                "let" => {
                    let n = self.t[self.at].to_string();
                    self.at += 1;
                    Stmt::Let(n, self.expr())
                }
                "do" => Stmt::Do(self.expr()),
                _ => {
                    let c = self.expr();
                    self.at += 1;
                    let a = self.stmts();
                    self.at += 2;
                    let b = self.stmts();
                    self.at += 1;
                    Stmt::If(c, a, b)
                }
            });
        }
        v
    }
}
#[derive(Default)]
struct Lower {
    names: HashMap<String, u32>,
    code: Vec<(u32, u32)>,
    scopes: Vec<Vec<String>>,
}
impl Lower {
    fn name(&mut self, n: &str) -> u32 {
        if let Some(&i) = self.names.get(n) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.insert(n.to_string(), i);
        i
    }
    fn expr(&mut self, e: &Expr) -> u32 {
        let x = match e {
            Expr::Num(n) => (1, *n as u32),
            Expr::Name(n) => (2, self.name(n)),
            Expr::Bin(o, a, b) => {
                let a = self.expr(a);
                let b = self.expr(b);
                (*o as u32 | a << 8, b)
            }
            Expr::Call(n, v) => {
                let args: Vec<u32> = v.iter().map(|a| self.expr(a)).collect();
                let n = self.name(n);
                for a in &args {
                    self.code.push((3, *a))
                }
                (4, n)
            }
        };
        self.code.push(x);
        self.code.len() as u32 - 1
    }
    fn stmts(&mut self, v: &[Stmt]) {
        self.scopes.push(Vec::new());
        for s in v {
            match s {
                Stmt::Let(n, e) => {
                    let e = self.expr(e);
                    let i = self.name(n);
                    self.scopes.last_mut().unwrap().push(n.clone());
                    self.code.push((i, e))
                }
                Stmt::Do(e) => {
                    self.expr(e);
                }
                Stmt::If(c, a, b) => {
                    self.expr(c);
                    self.stmts(a);
                    self.stmts(b)
                }
            }
        }
        self.scopes.pop();
    }
}
struct Made {
    name: String,
    code: Box<[(u32, u32)]>,
    uses: Vec<String>,
}
fn compile(src: &str) -> Made {
    scope(|| {
        let mut p = Parser { t: src.split_ascii_whitespace().collect(), at: 2 };
        let tree = p.stmts();
        let mut l = Lower::default();
        l.stmts(&tree);
        let mut uses: Vec<&String> = l.names.keys().filter(|k| k.starts_with('c')).collect();
        uses.sort();
        let made =
            keep(|| Made { name: p.t[1].to_string(), code: l.code.as_slice().into(), uses: uses.iter().map(|s| s.to_string()).collect() });
        done(tree);
        done(l);
        done(p);
        made
    })
}
fn compiler(threads: usize) -> (u64, Vec<u32>) {
    let mut r = Rng(42);
    let sources: Vec<String> = (0..24_000).map(|i| source(&mut r, i)).collect();
    let made: Vec<Mutex<Option<Made>>> = sources.iter().map(|_| Mutex::new(None)).collect();
    let (sources, made): (&'static Vec<String>, _) = (Box::leak(Box::new(sources)), &made);
    begin();
    std::thread::scope(|s| {
        for t in 0..threads {
            s.spawn(move || {
                for i in (t..sources.len()).step_by(threads) {
                    *made[i].lock().unwrap() = Some(compile(&sources[i]))
                }
            });
        }
    });
    // Edits: every twentieth definition again, on another thread than the one that made it.
    for round in 0..10 {
        std::thread::scope(|s| {
            for t in 0..threads {
                s.spawn(move || {
                    for i in (t + round..sources.len()).step_by(threads * 20 + 1) {
                        let m = compile(&sources[i]);
                        *made[i].lock().unwrap() = Some(m)
                    }
                });
            }
        });
    }
    let sum = made
        .iter()
        .map(|m| {
            let m = m.lock().unwrap();
            let m = m.as_ref().unwrap();
            m.code.len() as u64 + m.uses.len() as u64 + m.name.len() as u64
        })
        .sum();
    end();
    for m in made {
        *m.lock().unwrap() = None
    }
    (sum, vec![])
}

// A server: requests with headers in a map and a small body, sessions that stay, and messages to another thread.
struct Session {
    user: String,
    seen: Vec<String>,
    total: u64,
}
struct Message {
    to: u64,
    text: String,
    tags: Vec<String>,
}
fn server(threads: usize) -> (u64, Vec<u32>) {
    let mut r = Rng(7);
    let requests: Vec<String> = (0..4096)
        .map(|i| {
            let mut s = format!("POST /items/{}/{} HTTP/1.1\n", r.below(100_000), i);
            for h in 0..6 + r.below(8) {
                let _ = write!(s, "X-Header-{h}: {:0w$}\n", r.next(), w = 4 + r.below(60) as usize);
            }
            s.push('\n');
            for k in 0..r.below(30) {
                let _ = write!(s, "key{k}={:0w$}\n", r.below(1 << 30), w = 1 + r.below(40) as usize);
            }
            s
        })
        .collect();
    let boxes: Vec<Mutex<Vec<Box<Message>>>> = (0..threads).map(|_| Mutex::new(Vec::new())).collect();
    let each = 400_000;
    let (requests, boxes): (&'static Vec<String>, _) = (Box::leak(Box::new(requests)), &boxes);
    begin();
    let out = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mut r = Rng(99 + t as u64);
                    let mut sessions: HashMap<u64, Session> = HashMap::new();
                    let (mut sum, mut lat) = (0u64, keep(|| Vec::with_capacity(each)));
                    for i in 0..each {
                        let from = Instant::now();
                        scope(|| {
                            let text = &requests[r.below(4096) as usize];
                            let (head, body) = text.split_once("\n\n").unwrap();
                            let mut lines = head.lines();
                            let path = lines.next().unwrap().to_string();
                            let headers: HashMap<String, String> = lines
                                .map(|l| {
                                    let (k, v) = l.split_once(": ").unwrap();
                                    (k.to_ascii_lowercase(), v.to_string())
                                })
                                .collect();
                            let form: Vec<(String, String)> = body
                                .lines()
                                .map(|l| {
                                    let (k, v) = l.split_once('=').unwrap();
                                    (k.to_string(), v.to_string())
                                })
                                .collect();
                            let id = r.below(20_000);
                            let user = headers.get("x-header-3").unwrap();
                            keep(|| {
                                let s = sessions.entry(id).or_insert_with(|| Session { user: user.clone(), seen: Vec::new(), total: 0 });
                                s.seen.push(path.clone());
                                s.total += form.len() as u64;
                                if s.seen.len() > 12 {
                                    s.seen.drain(..6);
                                }
                                if i % 8 == 0 {
                                    let m = Box::new(Message {
                                        to: id,
                                        text: path.clone(),
                                        tags: form.iter().take(4).map(|f| f.1.clone()).collect(),
                                    });
                                    boxes[(t + 1) % threads].lock().unwrap().push(m);
                                }
                            });
                            let s = &sessions[&id];
                            let mut out = String::new();
                            let _ = write!(out, "HTTP/1.1 200 OK\nuser: {}\ntotal: {}\n\n[", s.user, s.total);
                            for (k, v) in &form {
                                let _ = write!(out, "{{\"{k}\": \"{v}\"}},");
                            }
                            out.push(']');
                            sum += out.len() as u64;
                            done(out);
                            done(form);
                            done(headers);
                            done(path);
                        });
                        if i % 64 == 0 {
                            drop(std::mem::take(&mut *boxes[t].lock().unwrap()))
                        }
                        lat.push(from.elapsed().as_nanos() as u32);
                    }
                    drop(sessions);
                    (sum, lat)
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    });
    for b in boxes {
        b.lock().unwrap().clear()
    }
    end();
    let mut lat = Vec::new();
    let mut sum = 0;
    for (s, l) in out {
        sum += s;
        lat.extend(l)
    }
    (sum, lat)
}

// A tool: lines of JSON to trees and out again, with an index that grows.
enum Json {
    Null,
    Num(f64),
    Text(String),
    List(Vec<Json>),
    Map(Vec<(String, Json)>),
}
fn json(b: &[u8], at: &mut usize) -> Json {
    match b[*at] {
        b'"' => Json::Text(text(b, at)),
        b'[' => {
            *at += 1;
            let mut v = Vec::new();
            while b[*at] != b']' {
                v.push(json(b, at));
                if b[*at] == b',' {
                    *at += 1
                }
            }
            *at += 1;
            Json::List(v)
        }
        b'{' => {
            *at += 1;
            let mut v = Vec::new();
            while b[*at] != b'}' {
                let k = text(b, at);
                *at += 1;
                v.push((k, json(b, at)));
                if b[*at] == b',' {
                    *at += 1
                }
            }
            *at += 1;
            Json::Map(v)
        }
        b'n' => {
            *at += 4;
            Json::Null
        }
        _ => {
            let mut n = 0u64;
            while b[*at].is_ascii_digit() {
                n = n * 10 + (b[*at] - b'0') as u64;
                *at += 1
            }
            Json::Num(n as f64)
        }
    }
}
fn text(b: &[u8], at: &mut usize) -> String {
    let from = *at + 1;
    let mut e = from;
    while b[e] != b'"' {
        e += 1
    }
    *at = e + 1;
    String::from_utf8(b[from..e].to_vec()).unwrap()
}
fn show(j: &Json, out: &mut String) {
    match j {
        Json::Null => out.push_str("null"),
        Json::Num(n) => {
            let _ = write!(out, "{}", *n as u64);
        }
        Json::Text(t) => {
            out.push('"');
            out.push_str(t);
            out.push('"')
        }
        Json::List(v) => {
            out.push('[');
            for x in v {
                show(x, out);
                out.push(',')
            }
            out.push(']')
        }
        Json::Map(v) => {
            out.push('{');
            for (k, x) in v {
                out.push_str(k);
                out.push(':');
                show(x, out);
                out.push(',')
            }
            out.push('}')
        }
    }
}
fn tool() -> (u64, Vec<u32>) {
    let mut r = Rng(3);
    let mut input = String::new();
    for i in 0..200_000 {
        let _ = write!(input, "{{\"id\":{i},\"name\":\"user {}\",\"tags\":[", r.below(60_000));
        for t in 0..r.below(6) {
            let _ = write!(input, "{}\"tag{}\"", if t > 0 { "," } else { "" }, r.below(5000));
        }
        let _ = write!(
            input,
            "],\"at\":{{\"city\":\"a city with a longer name {}\",\"zip\":{},\"more\":null}}}}\n",
            r.below(900),
            r.below(99999)
        );
    }
    let input: &'static str = Box::leak(input.into_boxed_str());
    begin();
    let mut index: HashMap<String, Vec<u32>> = HashMap::new();
    let mut out = String::new();
    for (i, line) in input.lines().enumerate() {
        scope(|| {
            let j = json(line.as_bytes(), &mut 0);
            if let Json::Map(m) = &j {
                for (k, v) in m {
                    if let (true, Json::Text(t)) = (k == "name", v) {
                        keep(|| {
                            if let Some(v) = index.get_mut(t) {
                                v.push(i as u32)
                            } else {
                                index.insert(t.clone(), vec![i as u32]);
                            }
                        })
                    }
                }
                keep(|| show(&j, &mut out));
            }
            done(j);
        });
    }
    let mut names: Vec<(&String, usize)> = index.iter().map(|(k, v)| (k, v.len())).collect();
    names.sort();
    let sum = out.len() as u64 + names.len() as u64 + names[0].1 as u64;
    end();
    let t = Instant::now();
    drop(names);
    drop(out);
    drop(index);
    println!("ms for the last drop: {:.2}", t.elapsed().as_secs_f64() * 1e3);
    (sum, vec![])
}

// Boxes and nothing else: trees made and dropped.
struct Tree(Option<Box<(Tree, Tree)>>);
fn grow(d: u32) -> Tree {
    if d == 0 { Tree(None) } else { Tree(Some(Box::new((grow(d - 1), grow(d - 1))))) }
}
fn count(t: &Tree) -> u64 {
    t.0.as_ref().map_or(1, |b| 1 + count(&b.0) + count(&b.1))
}
fn trees(threads: usize) -> (u64, Vec<u32>) {
    begin();
    let long = grow(18);
    let sum: u64 = std::thread::scope(|s| {
        (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut n = 0;
                    for _ in 0..60 {
                        n += scope(|| {
                            let t = grow(14);
                            let n = count(&t);
                            done(t);
                            n
                        })
                    }
                    for _ in 0..6000 {
                        n += scope(|| {
                            let t = grow(8);
                            let n = count(&t);
                            done(t);
                            n
                        })
                    }
                    n
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .sum()
    });
    let sum = sum + count(&long);
    end();
    (sum, vec![])
}

static START: Mutex<Option<(Instant, u64, u64, u64)>> = Mutex::new(None);
static END: Mutex<Option<(f64, u64, u64)>> = Mutex::new(None);
fn begin() {
    let u = usage();
    *START.lock().unwrap() = Some((Instant::now(), u.now, u.instructions, u.cycles))
}
fn end() {
    let (t, _, i, c) = START.lock().unwrap().unwrap();
    let s = t.elapsed().as_secs_f64();
    let u = usage();
    *END.lock().unwrap() = Some((s, u.instructions - i, u.cycles - c))
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let threads: usize = a.get(2).map_or(1, |t| t.parse().unwrap());
    let (sum, mut lat) = match a[1].as_str() {
        "compiler" => compiler(threads),
        "server" => server(threads),
        "tool" => tool(),
        "trees" => trees(threads),
        _ => panic!(),
    };
    black_box(&lat);
    let u = usage();
    let (_, before, ..) = START.lock().unwrap().unwrap();
    let (secs, ins, cyc) = END.lock().unwrap().unwrap();
    lat.sort_unstable();
    let at = |q: f64| if lat.is_empty() { 0 } else { lat[((lat.len() - 1) as f64 * q) as usize] };
    let mib = |b: u64| b as f64 / 1048576.0;
    println!("ms: {:.1}\nmillion cycles: {:.0}\nmillion instructions: {:.0}", secs * 1e3, cyc as f64 / 1e6, ins as f64 / 1e6);
    println!("MiB at the most: {:.1}\nMiB when all was dropped: {:.1}", mib(u.peak) - mib(before), mib(u.now) - mib(before));
    if !lat.is_empty() {
        println!("µs, median: {:.1}\nµs, 99th percentile: {:.1}", at(0.5) as f64 / 1e3, at(0.99) as f64 / 1e3);
    }
    println!("sum: {sum}");
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Blocks full of their own number, resized, and freed here or by another thread: one that overlaps another, or moves
    /// without what is in it, shows as a wrong byte.
    fn never_overlap(a: &'static (impl GlobalAlloc + Sync)) {
        type Held = (usize, Layout, u8);
        let shared: Mutex<Vec<Held>> = Mutex::new(Vec::new());
        let fill = |b: &Held| unsafe { std::ptr::write_bytes(b.0 as *mut u8, b.2, b.1.size()) };
        let check = |b: &Held, n: usize| assert!(unsafe { std::slice::from_raw_parts(b.0 as *const u8, n) }.iter().all(|x| *x == b.2));
        for round in 0..3 {
            std::thread::scope(|s| {
                for t in 0..4 {
                    let shared = &shared;
                    s.spawn(move || {
                        let mut r = Rng(round * 4 + t + 1);
                        let mut held: Vec<Held> = Vec::new();
                        let size = |r: &mut Rng| {
                            let most = match r.below(20) {
                                0 => 3 << 20,
                                1 | 2 => 100_000,
                                3..8 => 5000,
                                _ => 200,
                            };
                            1 + r.below(most) as usize
                        };
                        for i in 0..20_000u64 {
                            if held.len() < 300 && r.below(5) < 3 {
                                let l = Layout::from_size_align(size(&mut r), 8).unwrap();
                                let b = (unsafe { a.alloc(l) } as usize, l, i as u8);
                                assert!(b.0 != 0 && b.0 % 16 == 0);
                                fill(&b);
                                held.push(b);
                            } else if !held.is_empty() {
                                let at = r.below(held.len() as u64) as usize;
                                let mut b = held.swap_remove(at);
                                check(&b, b.1.size());
                                match r.below(4) {
                                    0 => {
                                        let n = size(&mut r);
                                        b.0 = unsafe { a.realloc(b.0 as *mut u8, b.1, n) } as usize;
                                        check(&b, n.min(b.1.size()));
                                        b.1 = Layout::from_size_align(n, 8).unwrap();
                                        fill(&b);
                                        held.push(b)
                                    }
                                    1 => {
                                        let mut s = shared.lock().unwrap();
                                        s.push(b);
                                        let i = r.below(s.len() as u64) as usize;
                                        held.push(s.swap_remove(i))
                                    }
                                    _ => unsafe { a.dealloc(b.0 as *mut u8, b.1) },
                                }
                            }
                        }
                        // What is left outlives its thread, and the next round frees it.
                        shared.lock().unwrap().extend(held);
                    });
                }
            });
        }
        for b in shared.into_inner().unwrap() {
            check(&b, b.1.size());
            unsafe { a.dealloc(b.0 as *mut u8, b.1) }
        }
    }
    #[test]
    fn lists_never_overlap() {
        never_overlap(&lists::Lists)
    }
    #[test]
    fn pages_never_overlap() {
        never_overlap(&pages::Pages)
    }
    #[test]
    fn a_class_holds_its_sizes() {
        for n in 1..=sys::SMALL {
            let c = sys::class(n);
            assert!(sys::size(c) >= n && (c == 0 || sys::size(c - 1) < n));
        }
    }
}
