//! Hand-assembled aarch64 programs for the linker's tests and benchmark, until there is a back end (#6), and
//! what each one prints. A program is a list of functions from `u64` to `u64`, each a list of steps.

use rok::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, Epilogue, Origin, Prologue, Reloc, RelocKind, SourceMark, SymbolId};
use rok::target::Target;

/// `SplitMix64`: enough randomness for test input, and no dependency.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n.max(1)).unwrap()).unwrap()
    }
}

/// One step of a function, on its one variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Add(u16),
    Xor(u16),
    Mul(u16),
    /// Adds a constant from the read-only data.
    Load(usize),
    /// Replaces the variable by what a function returns for it.
    Call(usize),
    /// A check that always holds, and else would call the panic function.
    Check,
}

#[derive(Clone, Debug)]
pub(crate) struct Program {
    pub(crate) functions: Vec<Vec<Step>>,
    pub(crate) data: Vec<u64>,
    pub(crate) message: String,
}

/// A function's code as it is written.
pub(crate) struct Code {
    bytes: Vec<u8>,
    relocs: Vec<Reloc>,
    prologue: Prologue,
    epilogues: Vec<Epilogue>,
    frame: u32,
}

impl Code {
    /// A function that has set up its frame.
    pub(crate) fn new() -> Self {
        let prologue = Prologue { frame_at: 0, end: 0, saved: 0 };
        let mut code = Self { bytes: Vec::new(), relocs: Vec::new(), prologue, epilogues: Vec::new(), frame: 0 };
        code.prologue();
        code
    }

    fn at(&self) -> u32 {
        u32::try_from(self.bytes.len()).unwrap()
    }

    pub(crate) fn word(&mut self, w: u32) {
        self.bytes.extend_from_slice(&w.to_le_bytes());
    }

    pub(crate) fn words(&mut self, words: &[u32]) {
        self.bytes.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    }

    pub(crate) fn reloc(&mut self, w: u32, kind: RelocKind, target: SymbolId) {
        self.relocs.push(Reloc { offset: self.at(), kind, target, addend: 0 });
        self.word(w);
    }

    pub(crate) fn call(&mut self, target: SymbolId) {
        self.reloc(0x9400_0000, RelocKind::Call, target);
    }

    /// `stp x20, x19, [sp, #-32]!; stp x29, x30, [sp, #16]; add x29, sp, #16`, as `Prologue` says.
    fn prologue(&mut self) {
        self.words(&[0xa9be_4ff4, 0xa901_7bfd, 0x9100_43fd]);
        self.prologue = Prologue { frame_at: 12, end: 12, saved: 1 };
        self.frame = 32;
    }

    /// `sub sp, sp, #16`: room for a local. Right after `prologue`.
    pub(crate) fn local(&mut self) {
        self.word(0xd100_43ff);
        self.prologue.end = 16;
        self.frame = 48;
    }

    /// `ldp x29, x30, [sp, #16]; ldp x20, x19, [sp], #32; ret`
    fn epilogue(&mut self) {
        self.word(0xa941_7bfd);
        let start = self.at();
        self.words(&[0xa8c2_4ff4, 0xd65f_03c0]);
        self.epilogues.push(Epilogue { start, end: self.at() });
    }

    pub(crate) fn push(&self, to: &mut Artifacts, symbol: SymbolId) -> ArtifactId {
        to.push(Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes: &self.bytes,
            relocs: &self.relocs,
            bindings: &[],
            source_map: &[SourceMark { code: 0, source: 0, of: symbol }, SourceMark { code: 12, source: 20, of: symbol }],
            prologue: Some(self.prologue),
            epilogues: &self.epilogues,
            frame_size: self.frame,
            calls_indirectly: false,
        })
        .unwrap()
    }
}

/// `movz x<register>, #value`
pub(crate) fn movz(register: u32, value: u16) -> u32 {
    0xd280_0000 | (u32::from(value) << 5) | register
}

pub(crate) const PANIC: &str = "rok.panic";
pub(crate) const MAIN: &str = "rok.main";

pub(crate) fn function_name(i: usize) -> String {
    format!("rok.program.f{i}")
}

pub(crate) fn data_name(i: usize) -> String {
    format!("rok.program.data{i}")
}

pub(crate) fn rok(store: &mut Artifacts, name: &str) -> SymbolId {
    store.intern(name, Origin::Rok).unwrap()
}

impl Program {
    /// `functions` functions of up to `steps` steps. Function `i` calls at most two of the first `i / 2`, so
    /// a run stays short.
    pub(crate) fn random(rng: &mut Rng, functions: usize, steps: usize) -> Self {
        let data: Vec<u64> = (0..5).map(|_| rng.next()).collect();
        let functions = (0..functions).map(|i| Self::random_function(rng, i, steps)).collect();
        Self { functions, data, message: "from read-only data\n".to_string() }
    }

    pub(crate) fn random_function(rng: &mut Rng, i: usize, steps: usize) -> Vec<Step> {
        let mut calls = if i < 2 { 0 } else { 2 };
        (0..rng.below(steps + 1))
            .map(|_| {
                let n = rng.next().to_le_bytes();
                let n = u16::from_le_bytes([n[0], n[1]]);
                match rng.below(6) {
                    0 => Step::Add(n),
                    1 => Step::Xor(n),
                    2 => Step::Mul(n | 1),
                    3 => Step::Load(rng.below(5)),
                    4 if calls > 0 => {
                        calls -= 1;
                        Step::Call(rng.below(i / 2))
                    }
                    _ => Step::Check,
                }
            })
            .collect()
    }

    /// Adds function `i` to `to`.
    pub(crate) fn function(&self, to: &mut Artifacts, i: usize) -> ArtifactId {
        let mut c = Code::new();
        c.word(0xaa00_03f3); // mov x19, x0
        for step in &self.functions[i] {
            match *step {
                Step::Add(n) => c.words(&[movz(9, n), 0x8b09_0273]), // add x19, x19, x9
                Step::Xor(n) => c.words(&[movz(9, n), 0xca09_0273]), // eor x19, x19, x9
                Step::Mul(n) => c.words(&[movz(9, n), 0x9b09_7e73]), // mul x19, x19, x9
                Step::Load(k) => {
                    let data = rok(to, &data_name(k));
                    c.reloc(0x9000_0009, RelocKind::Page, data); // adrp x9
                    c.reloc(0xf940_0129, RelocKind::PageOffset, data); // ldr x9, [x9]
                    c.word(0x8b09_0273);
                }
                Step::Call(j) => {
                    c.word(0xaa13_03e0); // mov x0, x19
                    c.call(rok(to, &function_name(j)));
                    c.word(0xaa00_03f3);
                }
                Step::Check => {
                    c.word(0x3600_005f); // tbz wzr, #0, .+8
                    c.call(rok(to, PANIC));
                }
            }
        }
        c.word(0xaa13_03e0); // mov x0, x19
        c.epilogue();
        let symbol = rok(to, &function_name(i));
        c.push(to, symbol)
    }

    /// Adds constant `i` to `to`.
    pub(crate) fn constant(&self, to: &mut Artifacts, i: usize) -> ArtifactId {
        Self::bytes(to, &data_name(i), &self.data[i].to_le_bytes())
    }

    pub(crate) fn bytes(to: &mut Artifacts, name: &str, bytes: &[u8]) -> ArtifactId {
        let data = Artifact {
            symbol: rok(to, name),
            kind: ArtifactKind::ReadOnlyData,
            align: 8,
            bytes,
            relocs: &[],
            bindings: &[],
            source_map: &[],
            prologue: None,
            epilogues: &[],
            frame_size: 0,
            calls_indirectly: false,
        };
        to.push(data).unwrap()
    }

    /// Every function and constant, and a `main` that prints what the last function returns for 1, in 8 bytes,
    /// then the message, and exits with the low byte.
    pub(crate) fn build(&self) -> (Artifacts, SymbolId) {
        let mut all = Artifacts::new(Target::AARCH64_MACOS);
        let main = self.start(&mut all);
        for i in 0..self.functions.len() {
            self.function(&mut all, i);
        }
        self.constants(&mut all);
        (all, main)
    }

    /// Adds `main` and the panic function.
    pub(crate) fn start(&self, to: &mut Artifacts) -> SymbolId {
        let main = rok(to, MAIN);
        let write = to.intern("_write", Origin::System).unwrap();
        let exit = to.intern("_exit", Origin::System).unwrap();
        let message = rok(to, "rok.message");

        let mut c = Code::new();
        c.local();
        c.word(movz(0, 1));
        c.call(rok(to, &function_name(self.functions.len() - 1)));
        // mov x19, x0; str x0, [sp]; mov x1, sp
        c.words(&[0xaa00_03f3, 0xf900_03e0, movz(0, 1), 0x9100_03e1, movz(2, 8)]);
        c.call(write);
        c.word(movz(0, 1));
        c.reloc(0x9000_0001, RelocKind::Page, message); // adrp x1
        c.reloc(0x9100_0021, RelocKind::PageOffset, message); // add x1, x1
        c.word(movz(2, u16::try_from(self.message.len()).unwrap()));
        c.call(write);
        c.word(0x9240_1e60); // and x0, x19, #0xff
        c.call(exit);
        c.push(to, main);

        let mut c = Code::new();
        c.word(movz(0, 101));
        c.call(exit);
        let panic = rok(to, PANIC);
        c.push(to, panic);
        main
    }

    /// Adds the message and the constants.
    pub(crate) fn constants(&self, to: &mut Artifacts) {
        Self::bytes(to, "rok.message", self.message.as_bytes());
        for i in 0..self.data.len() {
            self.constant(to, i);
        }
    }

    /// A program that only prints: `_write(1, text, its length)`, with the text in read-only data, and exit code 0.
    pub(crate) fn print(text: &str) -> (Artifacts, SymbolId) {
        let mut all = Artifacts::new(Target::AARCH64_MACOS);
        let (string, _) = all.constant(text.as_bytes(), 1).unwrap();
        let main = rok(&mut all, MAIN);
        let mut c = Code::new();
        c.word(movz(0, 1));
        c.reloc(0x9000_0001, RelocKind::Page, string); // adrp x1
        c.reloc(0x9100_0021, RelocKind::PageOffset, string); // add x1, x1
        c.word(movz(2, u16::try_from(text.len()).unwrap()));
        c.call(all.intern("_write", Origin::System).unwrap());
        c.word(movz(0, 0));
        c.call(all.intern("_exit", Origin::System).unwrap());
        c.push(&mut all, main);
        (all, main)
    }

    fn value(&self, i: usize, mut x: u64) -> u64 {
        for step in &self.functions[i] {
            x = match *step {
                Step::Add(n) => x.wrapping_add(n.into()),
                Step::Xor(n) => x ^ u64::from(n),
                Step::Mul(n) => x.wrapping_mul(n.into()),
                Step::Load(k) => x.wrapping_add(self.data[k]),
                Step::Call(j) => self.value(j, x),
                Step::Check => x,
            };
        }
        x
    }

    /// What the program prints, and its exit code.
    pub(crate) fn expected(&self) -> (Vec<u8>, i32) {
        let x = self.value(self.functions.len() - 1, 1);
        let mut out = x.to_le_bytes().to_vec();
        out.extend_from_slice(self.message.as_bytes());
        (out, i32::from(x.to_le_bytes()[0]))
    }
}
