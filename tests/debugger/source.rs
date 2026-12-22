//! Programs to debug: those of `tests/program`, with source text and a mark for each line, and among their functions
//! some with what those lack: recursion, early returns, loops, calls through a register, tail calls, inlined code,
//! a saved pair more, and a panic. Everything a test needs to know about them is worked out here, without the debugger.

use std::collections::HashMap;
use std::sync::Arc;

use rok::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, Epilogue, Prologue, Reloc, RelocKind, SourceMark, SymbolId};
use rok::artifact::{Origin, Origin::Rok};
use rok::debug::{Definition, File, Program as Map};
use rok::link::{Image, Options};
use rok::target::Target;

use super::process::BASE;
use crate::emulator;
use crate::program::{MAIN, PANIC, Program, Rng, Step, function_name};

/// The panic function, by the name the debugger knows the runtime's by.
pub(crate) const FAIL: &str = "rok.rt.panic";

/// One function: its code, and its text.
#[derive(Clone, Debug, Default)]
pub(crate) struct Function {
    pub(crate) name: String,
    pub(crate) code: Vec<u32>,
    /// Offset, kind and the name it goes to.
    relocs: Vec<(u32, RelocKind, String, Origin)>,
    /// From this offset on: whose text, and the byte in it.
    pub(crate) marks: Vec<(u32, String, u32)>,
    pub(crate) prologue: (u32, u32, u16),
    pub(crate) epilogues: Vec<(u32, u32)>,
    pub(crate) frame: u32,
    /// The instruction that failed checks of several places share, which is of no line.
    shared: Option<u32>,
    pub(crate) text: String,
    /// A patch put it elsewhere than where it was linked.
    pub(crate) moved: bool,
    /// It has no source, whatever its text.
    pub(crate) hidden: bool,
    /// `None` for one without source, such as the runtime's.
    pub(crate) file: Option<usize>,
    /// Where its text starts in the file.
    pub(crate) start: u32,
    /// Where it is, before the slide.
    pub(crate) at: u64,
}

fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap()
}

fn movz(register: u32, value: u32) -> u32 {
    0xd280_0000 | (value << 5) | register
}

const BL: u32 = 0x9400_0000;
const X0_FROM_X19: u32 = 0xaa13_03e0;
const X19_FROM_X0: u32 = 0xaa00_03f3;

impl Function {
    fn offset(&self) -> u32 {
        u32_of(self.code.len() * 4)
    }

    /// What follows comes from this new line of its text.
    fn line(&mut self, text: &str) {
        let indent = text.len() - text.trim_start().len();
        let mark = (self.offset(), self.name.clone(), u32_of(self.text.len() + indent));
        self.marks.push(mark);
        self.text.push_str(text);
        self.text.push('\n');
    }

    /// Starts over, with the body's first line. The prologue saves what `random`'s does.
    pub(crate) fn begin(name: &str) -> Self {
        let mut f = Self { name: name.to_string(), prologue: (16, 16, 3), frame: 48, ..Self::default() };
        f.line("fn f(x: u64) -> u64 {");
        f.code.extend([0xa9bd_57f6, 0xa901_4ff4, 0xa902_7bfd, 0x9100_83fd]);
        f.line("    let mut v = x; let n = x & 3;");
        f.code.extend([X19_FROM_X0, 0x9240_0414]);
        f
    }

    pub(crate) fn line_of(&mut self, text: &str, code: &[u32]) {
        self.line(text);
        self.code.extend(code);
    }

    pub(crate) fn end(&mut self) {
        self.line_of("    v", &[X0_FROM_X19]);
        self.line("}");
        self.ret();
    }

    pub(crate) fn call_line(&mut self, text: &str, before: &[u32], to: &str, after: &[u32]) {
        self.line_of(text, before);
        self.call(BL, RelocKind::Call, to);
        self.code.extend(after);
    }

    /// Another call on the same line, of what the last one gave.
    pub(crate) fn call_on(&mut self, to: &str) {
        self.call(BL, RelocKind::Call, to);
    }

    fn call(&mut self, word: u32, kind: RelocKind, to: &str) {
        self.relocs.push((self.offset(), kind, to.to_string(), Rok));
        self.code.push(word);
    }

    /// `if n == 0 { return v; }`
    pub(crate) fn return_early(&mut self) {
        self.line_of("    if n == 0 { return v; }", &[0xb500_00d4, X0_FROM_X19]); // cbnz x20, .+24
        self.ret();
    }

    /// A line that fails if `n` is 0. Give what this gives to `failures` at the end.
    pub(crate) fn check(&mut self, text: &str) -> (usize, (u32, String, u32)) {
        self.line_of(text, &[0]);
        (self.code.len() - 1, self.marks.last().unwrap().clone())
    }

    /// `return g(v);`
    pub(crate) fn end_with(&mut self, g: &str) {
        self.line_of("    return g(v);", &[X0_FROM_X19]);
        self.epilogue();
        self.call(0x1400_0000, RelocKind::Call, g);
        self.epilogues.last_mut().unwrap().1 = self.offset();
    }

    /// Restores x29 and x30, then the rest, with x21 and x22 beside what `tests/program` saves.
    fn epilogue(&mut self) {
        if self.frame == 64 {
            self.code.push(0x9100_43ff); // add sp, sp, #16
        }
        self.code.push(0xa942_7bfd); // ldp x29, x30, [sp, #32]
        let start = self.offset();
        // ldp x20, x19, [sp, #16]; ldp x22, x21, [sp], #48
        self.code.extend([0xa941_4ff4, 0xa8c3_57f6]);
        self.epilogues.push((start, start));
    }

    fn ret(&mut self) {
        self.epilogue();
        self.code.push(0xd65f_03c0);
        self.epilogues.last_mut().unwrap().1 = self.offset();
    }

    #[expect(clippy::too_many_lines, reason = "a list of statements")]
    /// A function of random statements that calls some of `before`. x19 is `v`, x20 is `n`, x21 counts.
    fn random(rng: &mut Rng, name: &str, before: &[Function]) -> Self {
        let mut f = Self { name: name.to_string(), ..Self::default() };
        f.line("fn f(x: u64) -> u64 {");
        // stp x22, x21, [sp, #-48]!; stp x20, x19, [sp, #16]; stp x29, x30, [sp, #32]; add x29, sp, #32
        f.code.extend([0xa9bd_57f6, 0xa901_4ff4, 0xa902_7bfd, 0x9100_83fd]);
        (f.prologue, f.frame) = ((16, 16, 3), 48);
        if rng.below(2) == 0 {
            f.code.push(0xd100_43ff); // sub sp, sp, #16
            (f.prologue.1, f.frame) = (20, 64);
        }
        if rng.below(5) == 0 {
            f.inlined(rng, before);
        }
        f.line("    let mut v = x; let n = x & 3;");
        f.code.extend([X19_FROM_X0, 0x9240_0414]);
        let recursive = rng.below(2) == 0;
        if recursive || rng.below(3) == 0 {
            if rng.below(2) == 0 {
                f.line("    if n == 0 { return v; }");
            } else {
                f.line("    if n == 0 {");
            }
            let test = f.code.len();
            f.code.push(0);
            if f.text.ends_with("{\n") {
                f.line("        return v;");
            }
            f.code.push(X0_FROM_X19);
            f.ret();
            f.code[test] = 0xb500_0014 | (u32_of(f.code.len() - test) << 5); // cbnz x20
        }
        let mut panics = Vec::new();
        let mut calls = 0;
        let callee = |rng: &mut Rng, calls: &mut i32| {
            *calls += 1;
            (*calls <= 3).then(|| before[rng.below(before.len())].name.clone())
        };
        for _ in 0..rng.below(8) {
            match rng.below(12) {
                0 if recursive => {
                    f.line("    v += f(n - 1);");
                    f.code.push(0xd100_0680); // sub x0, x20, #1
                    f.call(BL, RelocKind::Call, name);
                    f.code.push(0x8b00_0273); // add x19, x19, x0
                }
                1 => {
                    if let Some(g) = callee(rng, &mut calls) {
                        f.line("    v = g(v);");
                        f.code.push(X0_FROM_X19);
                        f.call(BL, RelocKind::Call, &g);
                        f.code.push(X19_FROM_X0);
                    }
                }
                2 => {
                    if let Some((g, h)) = callee(rng, &mut calls).zip(callee(rng, &mut calls)) {
                        // The last call ends the line: the next line starts where it returns to.
                        f.line("    out(h(g(v)));");
                        f.code.push(X0_FROM_X19);
                        f.call(BL, RelocKind::Call, &g);
                        f.call(BL, RelocKind::Call, &h);
                    }
                }
                3 => {
                    f.line("    for _ in 0..3 {");
                    f.code.push(movz(21, 3));
                    let top = f.code.len();
                    f.line("        v += 7;");
                    f.code.extend([movz(9, 7), 0x8b09_0273]);
                    f.line("        v ^= 5;");
                    f.code.extend([movz(9, 5), 0xca09_0273]);
                    f.line("    }");
                    f.repeat(top);
                }
                4 => {
                    if let Some(g) = callee(rng, &mut calls) {
                        f.line("    for _ in 0..3 { v = g(v); }");
                        f.code.push(movz(21, 3));
                        let top = f.code.len();
                        f.code.push(X0_FROM_X19);
                        f.call(BL, RelocKind::Call, &g);
                        f.code.push(X19_FROM_X0);
                        f.repeat(top);
                    }
                }
                5 => {
                    f.line("    assert(n != 0);");
                    panics.push((f.code.len(), f.marks.last().unwrap().clone()));
                    f.code.push(0);
                }
                6 => {
                    if let Some(g) = callee(rng, &mut calls) {
                        f.line("    v = pick(g)(v);");
                        f.code.push(X0_FROM_X19);
                        f.call(0x9000_0009, RelocKind::Page, &g); // adrp x9
                        f.call(0x9100_0129, RelocKind::PageOffset, &g); // add x9, x9
                        f.code.extend([0xd63f_0120, X19_FROM_X0]); // blr x9
                    }
                }
                7 => {
                    f.line("    match n {");
                    // adr x9, .+8 or .+12; br x9
                    let far = u32_of(rng.below(2));
                    f.code.extend([0x1000_0049 + (far << 5), 0xd61f_0120, 0xd503_201f]);
                    if rng.below(2) == 0 {
                        f.line("        _ => v += 1,");
                    }
                    f.code.extend([movz(9, 1), 0x8b09_0273]);
                }
                8 | 9 => {
                    f.line("    v = inlined(v);");
                    f.code.push(0xd503_201f);
                    f.inlined(rng, before);
                }
                _ => {
                    f.line("    v *= 3;");
                    f.code.extend([movz(9, 3), 0x9b09_7e73]);
                }
            }
        }
        if rng.below(4) == 0 {
            f.end_with(&before[rng.below(before.len())].name);
        } else {
            f.line("    v");
            f.code.push(X0_FROM_X19);
            f.line("}");
            f.ret();
        }
        f.failures(&panics);
        f
    }

    /// Two instructions of another function's text.
    fn inlined(&mut self, rng: &mut Rng, before: &[Function]) {
        let g = &before[rng.below(before.len())];
        let from = g.marks[rng.below(g.marks.len())].clone();
        if from.1 == g.name {
            self.marks.push((self.offset(), from.1, from.2));
            self.code.extend([movz(9, 3), 0xd503_201f]);
        }
    }

    /// Where failed checks go, after the last return: each is an instruction and its mark. As the back end does it, all
    /// share the first one's call, which then is of no place. It may be the last instruction, so that it returns to
    /// the next function's address.
    pub(crate) fn failures(&mut self, checks: &[(usize, (u32, String, u32))]) {
        for (i, (test, (_, of, source))) in checks.iter().enumerate() {
            self.code[*test] = 0xb400_0014 | (u32_of(self.code.len() - test) << 5); // cbz x20
            self.marks.push((self.offset(), of.clone(), *source));
            self.code.push(movz(1, *source));
            if i > 0 {
                let back = u32_of(self.code.len()) - self.shared.unwrap() / 4;
                self.code.push(0x1800_0000 - back); // b
                continue;
            }
            if checks.len() > 1 {
                self.shared = Some(self.offset());
                self.marks.push((self.offset(), self.name.clone(), 0));
            }
            self.call(BL, RelocKind::Call, FAIL);
        }
    }

    /// Back to `top` until x21 is 0.
    fn repeat(&mut self, top: usize) {
        self.code.push(0xd100_06b5); // sub x21, x21, #1
        let back = u32_of(self.code.len() - top);
        self.code.push(0xb500_0015 | ((0x8_0000 - back) << 5)); // cbnz x21
    }

    /// One of `tests/program`, as its artifact has it, with a line for each step.
    fn plain(store: &Artifacts, a: &Artifact<'_>, steps: &[Step]) -> Self {
        let mut f = Self { name: store.name(a.symbol).to_string(), ..Self::default() };
        f.text = "fn plain(x: u64) -> u64 {\n    let mut v = x;\n".to_string();
        f.marks = vec![(0, f.name.clone(), 0), (12, f.name.clone(), 30)];
        let mut at = 16;
        for step in steps {
            f.marks.push((at, f.name.clone(), u32_of(f.text.len() + 4)));
            f.text.push_str("    step(v);\n");
            at += if matches!(step, Step::Load(_) | Step::Call(_)) { 12 } else { 8 };
        }
        f.marks.push((at, f.name.clone(), u32_of(f.text.len())));
        f.text.push_str("}\n");
        f.with(store, a)
    }

    /// The code of `a`, whose lines are there already.
    fn with(mut self, store: &Artifacts, a: &Artifact<'_>) -> Self {
        self.code = a.bytes.as_chunks().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
        let origin = |s| if store.name(s).starts_with('_') { Origin::System } else { Rok };
        let name = |s| if store.name(s) == PANIC { FAIL } else { store.name(s) };
        self.relocs = a.relocs.iter().map(|r| (r.offset, r.kind, name(r.target).to_string(), origin(r.target))).collect();
        let p = a.prologue.unwrap();
        self.prologue = (p.frame_at, p.end, p.saved);
        self.epilogues = a.epilogues.iter().map(|e| (e.start, e.end)).collect();
        self.frame = a.frame_size;
        self
    }

    fn push(&self, to: &mut Artifacts) -> ArtifactId {
        let symbol = |to: &mut Artifacts, name: &str, origin| -> SymbolId { to.intern(name, origin).unwrap() };
        let relocs: Vec<Reloc> = self
            .relocs
            .iter()
            .map(|(offset, kind, name, origin)| Reloc { offset: *offset, kind: *kind, target: symbol(to, name, *origin), addend: 0 })
            .collect();
        let marks: Vec<SourceMark> =
            self.marks.iter().map(|(code, of, source)| SourceMark { code: *code, source: *source, of: symbol(to, of, Rok) }).collect();
        let (frame_at, end, saved) = self.prologue;
        let epilogues: Vec<Epilogue> = self.epilogues.iter().map(|(start, end)| Epilogue { start: *start, end: *end }).collect();
        let bytes: Vec<u8> = self.code.iter().flat_map(|w| w.to_le_bytes()).collect();
        let symbol = symbol(to, &self.name, Rok);
        to.push(Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes: &bytes,
            relocs: &relocs,
            bindings: &[],
            source_map: &marks,
            prologue: Some(Prologue { frame_at, end, saved }),
            epilogues: &epilogues,
            frame_size: self.frame,
            calls_indirectly: self.code.contains(&0xd63f_0120),
        })
        .unwrap()
    }

    pub(crate) fn body(&self) -> u32 {
        self.prologue.1
    }
}

/// A linked program, and all there is to know about it.
#[derive(Clone)]
pub(crate) struct Linked {
    pub(crate) image: Vec<u8>,
    /// By address.
    pub(crate) functions: Vec<Function>,
    pub(crate) files: Vec<File>,
    stores: Vec<Arc<Artifacts>>,
    ids: Vec<ArtifactId>,
}

/// A line of a file, both numbers as the debugger gives them.
pub(crate) type At = (usize, u32);

impl Linked {
    /// About `count` functions, of which `rich` in 10 are this file's. Some have no source, and some are patched into
    /// the linked file, so that they moved away from their addresses.
    pub(crate) fn random(rng: &mut Rng, count: usize, rich: usize) -> Self {
        let p = Program::random(rng, count, 8);
        let (all, _) = p.build();
        let of = |name: &str| all.iter().find(|a| all.name(a.symbol) == name).unwrap();
        let mut functions: Vec<Function> = Vec::new();
        for (i, steps) in p.functions.iter().enumerate() {
            let name = function_name(i);
            functions.push(if i > 0 && rng.below(10) < rich {
                Function::random(rng, &name, &functions)
            } else {
                Function::plain(&all, &of(&name), steps)
            });
        }
        functions.extend(Self::start(&all));
        let moved: Vec<bool> = functions.iter().map(|_| rng.below(5) == 0).collect();
        let mut files: Vec<File> = ["/w/one.rok", "/w/two.rok"].map(|path| File { path: path.into(), text: "// é\n\n".into() }).to_vec();
        for f in &mut functions {
            if f.name == FAIL || f.name != MAIN && rng.below(6) == 0 {
                continue;
            }
            let file = rng.below(2);
            (f.file, f.start) = (Some(file), u32_of(files[file].text.len()));
            files[file].text.push_str(&f.text);
            files[file].text.push('\n');
        }
        Self::link(functions, files, &moved, &p)
    }

    /// `main` and the panic function.
    fn start(all: &Artifacts) -> [Function; 2] {
        let of = |name: &str| all.iter().find(|a| all.name(a.symbol) == name).unwrap();
        let mut main = Function { name: MAIN.to_string(), ..Function::default() };
        main.text = "fn main() {\n    let r = last(1);\n    out(r); out(message);\n    exit(r & 255);\n}\n".to_string();
        main.marks = [(0, 0), (16, 16), (24, 37), (68, 63)].map(|(code, source)| (code, MAIN.to_string(), source)).to_vec();
        let main = main.with(all, &of(MAIN));
        // A panic as the runtime's: `brk #1`.
        let mut panic = Function { name: FAIL.to_string(), ..Function::default() }.with(all, &of(PANIC));
        panic.code.truncate(3);
        panic.code.push(0xd420_0020);
        panic.relocs.clear();
        [main, panic]
    }

    /// The program as it is, one file for all, with `change` made to its functions.
    pub(crate) fn plain(p: &Program, change: impl FnOnce(&mut Vec<Function>)) -> Self {
        let (all, _) = p.build();
        let of: HashMap<&str, Artifact<'_>> = all.iter().map(|a| (all.name(a.symbol), a)).collect();
        let mut functions: Vec<Function> =
            p.functions.iter().enumerate().map(|(i, steps)| Function::plain(&all, &of[function_name(i).as_str()], steps)).collect();
        functions.extend(Self::start(&all));
        change(&mut functions);
        let mut file = File { path: "/w/one.rok".into(), text: String::new() };
        for f in functions.iter_mut().filter(|f| f.name != FAIL && !f.hidden) {
            (f.file, f.start) = (Some(0), u32_of(file.text.len()));
            file.text.push_str(&f.text);
        }
        let moved: Vec<bool> = functions.iter().map(|f| f.moved).collect();
        Self::link(functions, vec![file], &moved, p)
    }

    /// The same with other functions.
    pub(crate) fn changed(&self, change: impl FnOnce(&mut Vec<Function>)) -> Self {
        let program = Program { functions: vec![Vec::new(); 2], data: Vec::new(), message: "héllo\n".into() };
        Self::plain(&program, |functions| {
            for f in functions.iter_mut().filter(|f| f.name != MAIN && f.name != FAIL) {
                *f = Function { file: None, ..self.named(&f.name).clone() };
            }
            change(functions);
        })
    }

    pub(crate) fn link(mut functions: Vec<Function>, files: Vec<File>, moved: &[bool], p: &Program) -> Self {
        let mut store = Artifacts::new(Target::AARCH64_MACOS);
        let mut second = Artifacts::new(Target::AARCH64_MACOS);
        let (mut first, mut ids, mut patches) = (Vec::new(), Vec::new(), Vec::new());
        for (f, moved) in functions.iter().zip(moved) {
            let last = if *moved && f.name != MAIN {
                // The old version, which is shorter.
                let old = Function { code: vec![0xa9bf_7bfd, 0x9100_03fd, 0xd420_0020], ..Function::default() };
                first.push(Function { name: f.name.clone(), prologue: (8, 8, 0), frame: 16, ..old }.push(&mut store));
                patches.push(f.push(&mut second));
                *patches.last().unwrap()
            } else {
                first.push(f.push(&mut store));
                *first.last().unwrap()
            };
            ids.push(last);
        }
        let before = store.len();
        p.constants(&mut store);
        first.extend(store.ids().skip(before));
        ids.extend(store.ids().skip(before));
        let entry = store.intern(MAIN, Rok).unwrap();
        let options = Options { entry, identifier: "debugged", spare: 1 << 20, threads: 1 };
        let (mut image, _) = Image::link(&[&store], &first, &options).unwrap();
        image.patch(&[&second], &patches).unwrap();
        let image = image.bytes().to_vec();
        let places = emulator::symbols(&image).into_iter().filter_map(|s| Some((s.name, BASE + s.at? as u64)));
        let places: HashMap<String, u64> = places.collect();
        for f in &mut functions {
            f.at = places[&f.name];
        }
        functions.sort_by_key(|f| f.at);
        Self { image, functions, files, stores: vec![Arc::new(store), Arc::new(second)], ids }
    }

    /// What the debugger is given.
    pub(crate) fn map(&self) -> Map {
        let definitions = self.functions.iter().filter_map(|f| {
            let definition = Definition { file: f.file?, start: f.start, end: f.start + u32_of(f.text.len()) };
            Some((f.name.clone(), definition))
        });
        let places: HashMap<&str, u64> = self.functions.iter().map(|f| (f.name.as_str(), f.at)).collect();
        let place = |name: &str| places.get(name).copied();
        Map::new(self.stores.clone(), &self.ids, self.files.clone(), definitions, place)
            .unwrap()
            .with_starts(|text| (0..=u32_of(text.len())).collect())
    }

    pub(crate) fn named(&self, name: &str) -> &Function {
        self.functions.iter().find(|f| f.name == name).unwrap()
    }

    /// The function at an address before the slide, and the offset.
    pub(crate) fn find(&self, at: u64) -> Option<(usize, u32)> {
        let i = self.functions.partition_point(|f| f.at <= at).checked_sub(1)?;
        let offset = u32::try_from(at - self.functions[i].at).ok()?;
        (offset < u32_of(self.functions[i].code.len() * 4)).then_some((i, offset))
    }

    /// The line of an instruction, counted from the text.
    pub(crate) fn line(&self, i: usize, offset: u32) -> Option<At> {
        let (_, of, source) = self.functions[i].marks.iter().rfind(|(code, ..)| *code <= offset)?;
        let f = self.named(of);
        let text = &self.files[f.file?].text[..(f.start + source) as usize];
        Some((f.file?, u32_of(text.matches('\n').count() + 1)))
    }

    /// The same, for a step or a breakpoint: `None` for what is of no line.
    pub(crate) fn stops(&self, i: usize, offset: u32) -> Option<At> {
        self.line(i, offset).filter(|_| self.functions[i].shared != Some(offset))
    }

    /// Where a breakpoint on a line has to stop, and which line that is, by looking at every instruction.
    pub(crate) fn addresses(&self, (file, line): At) -> Option<(At, Vec<u64>)> {
        let holds = |f: &&Function| {
            let first = |at: u32| u32_of(self.files[file].text[..at as usize].matches('\n').count() + 1);
            // The text ends with its last line's end.
            f.file == Some(file) && (first(f.start)..first(f.start + u32_of(f.text.len()))).contains(&line)
        };
        let of = self.functions.iter().find(holds)?;
        // Every instruction of the definition from the line on: its line, and whether its address counts.
        let mut found: Vec<(At, u64)> = Vec::new();
        for (i, f) in self.functions.iter().enumerate() {
            let whose = |offset: u32| f.marks.iter().rfind(|(code, ..)| *code <= offset).map(|(_, of, _)| of);
            let mut given = Vec::new();
            for offset in (0..u32_of(f.code.len() * 4)).step_by(4) {
                if whose(offset) != Some(&of.name) {
                    if f.name != of.name {
                        given.clear();
                    }
                    continue;
                }
                let Some(at) = self.stops(i, offset) else { continue };
                if at.1 >= line && !given.contains(&at) {
                    given.push(at);
                    found.push((at, f.at + u64::from(offset.max(f.body()))));
                }
            }
        }
        let best = found.iter().map(|(at, _)| *at).min()?;
        let mut all: Vec<u64> = found.iter().filter(|(at, _)| *at == best).map(|(_, address)| *address).collect();
        all.sort_unstable();
        all.dedup();
        Some((best, all))
    }
}
