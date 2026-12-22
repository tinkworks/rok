//! Runs a linked test program on any host: reads the file as the system does, by its load commands, and
//! interprets the integer instructions there are in `src/codegen` and in the linker's stubs. So CI, which has no
//! Mac, checks what a linked or patched program does, not only its bytes. The decoder shares nothing with the encoder.
#![expect(clippy::many_single_char_names, clippy::similar_names, reason = "the names in the architecture's manual")]

pub(crate) const BASE: u64 = 1 << 32;
pub(crate) const STACK: u64 = 0x10_0000;
pub(crate) const STACK_SIZE: usize = 1 << 20;
/// Where the system's functions are: the first import bound is here, the next one instruction on.
pub(crate) const SYSTEM: u64 = 0x10;
/// What `_mmap` hands out, up to `HEAP_SIZE` in all.
const HEAP: u64 = 0x70_0000_0000;
const HEAP_SIZE: u64 = 16 << 20;
/// macOS keeps one page unmapped below a stack, of this size.
const GUARD: u64 = 0x4000;

/// Where the system's variables are, and what each holds.
const VARIABLE: u64 = 0x60_0000_0000;
const TRUE: u64 = 0x7e57;

const CORE_FOUNDATION: &str = "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation";
const METAL: &str = "/System/Library/Frameworks/Metal.framework/Versions/A/Metal";

/// The library that has a symbol. Of libSystem, any name but those that say they are missing.
fn library_of(name: &str) -> Option<&'static str> {
    match name {
        "_CFBooleanGetValue" | "_kCFBooleanTrue" => Some(CORE_FOUNDATION),
        "_MTLCreateSystemDefaultDevice" => Some(METAL),
        name if name.contains("missing") => None,
        _ => Some("/usr/lib/libSystem.B.dylib"),
    }
}

/// What the system puts in the pointer of import number `i`, a symbol of the library at `path`.
fn bind(name: &str, path: &str, weak: bool, i: usize) -> u64 {
    match library_of(name) {
        Some(library) if library == path && name.starts_with("_k") => VARIABLE,
        Some(library) if library == path => SYSTEM + 4 * i as u64,
        _ if weak => 0,
        _ => panic!("{path} has no {name}"),
    }
}

fn u32_at(b: &[u8], at: u64) -> u32 {
    let at = usize::try_from(at).unwrap();
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: u64) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

fn text(b: &[u8], at: u64) -> String {
    let rest = &b[usize::try_from(at).unwrap()..];
    String::from_utf8(rest[..rest.iter().position(|c| *c == 0).unwrap()].to_vec()).unwrap()
}

/// The load command `id` of the file, by its offset.
fn command(b: &[u8], id: u32) -> u64 {
    let mut at = 32;
    while u32_at(b, at) != id {
        at += u64::from(u32_at(b, at + 4));
    }
    at
}

/// A symbol as the file lists it.
pub(crate) struct Listed {
    pub(crate) name: String,
    /// Its address, from the image's start. An import has none.
    pub(crate) at: Option<usize>,
    /// Where the file lists it: its name's offset is here, and its address 8 bytes on.
    pub(crate) row: usize,
}

pub(crate) fn symbols(b: &[u8]) -> Vec<Listed> {
    let table = command(b, 2);
    let word = |i| u64::from(u32_at(b, table + i));
    let row = |i| word(8) + 16 * i;
    let one = |i| Listed {
        name: text(b, word(16) + u64::from(u32_at(b, row(i)))),
        at: u64_at(b, row(i) + 8).checked_sub(BASE).map(|at| usize::try_from(at).unwrap()),
        row: usize::try_from(row(i)).unwrap(),
    };
    (0..word(12)).map(one).collect()
}

/// The file with its pointers bound, its segments, its entry and the functions bound, in order.
#[derive(Clone)]
pub(crate) struct Loaded {
    pub(crate) file: Vec<u8>,
    /// Start, end, file offset, protection.
    segments: Vec<(u64, u64, u64, u32)>,
    pub(crate) entry: u64,
    pub(crate) bound: Vec<String>,
}

/// Loads a file `slide` bytes from where it asks to be.
pub(crate) fn load(b: &[u8], slide: u64) -> Loaded {
    let (mut segments, mut libraries, mut entry, mut fixups) = (Vec::new(), Vec::new(), None, None);
    let mut at = 32;
    for _ in 0..u32_at(b, 16) {
        match u32_at(b, at) {
            0x19 => {
                let start = u64_at(b, at + 24);
                segments.push((start, start + u64_at(b, at + 32), u64_at(b, at + 40), u32_at(b, at + 60)));
            }
            0xc | 0x8000_0018 => libraries.push(text(b, at + u64::from(u32_at(b, at + 8)))),
            0x8000_0028 => entry = Some(BASE + u64_at(b, at + 8)),
            0x8000_0034 => fixups = Some(u64::from(u32_at(b, at + 8))),
            _ => {}
        }
        at += u64::from(u32_at(b, at + 4));
    }
    // The chained fixups: every segment's pages, each a chain of pointers to bind.
    let fixups = fixups.expect("the file has fixups");
    let part = |i| fixups + u64::from(u32_at(b, fixups + i));
    let (starts, imports, names) = (part(4), part(8), part(12));
    let (mut file, mut bound) = (b.to_vec(), Vec::new());
    assert_eq!(u32_at(b, starts) as usize, segments.len());
    for segment in 0..segments.len() as u64 {
        let info = match u32_at(b, starts + 4 + 4 * segment) {
            0 => continue,
            offset => starts + u64::from(offset),
        };
        let page_size = u64::from(u32_at(b, info + 4) & 0xffff);
        let start = u64_at(b, info + 8);
        assert_eq!(BASE + start, segments[usize::try_from(segment).unwrap()].0);
        for page in 0..u64::from(u32_at(b, info + 20) & 0xffff) {
            let first = u32_at(b, info + 22 + 2 * page) & 0xffff;
            if first == 0xffff {
                continue;
            }
            let mut pointer = start + page * page_size + u64::from(first);
            loop {
                assert_eq!((pointer - start) / page_size, page, "a chain runs on into the next page");
                let value = u64_at(b, pointer);
                assert_eq!(value >> 63, 1, "every pointer is a bind");
                let import = u32_at(b, imports + 4 * (value & 0xff_ffff));
                let library = &libraries[(import & 0xff) as usize - 1];
                let name = text(b, names + u64::from(import >> 9));
                let address = bind(&name, library, import & 0x100 != 0, bound.len());
                let at = usize::try_from(pointer).unwrap();
                file[at..at + 8].copy_from_slice(&address.to_le_bytes());
                bound.push(name);
                match (value >> 51) & 0xfff {
                    0 => break,
                    // A chain ends with its page: the system starts the next page's chain itself.
                    next => pointer += 4 * next,
                }
            }
        }
    }
    let segments = segments.into_iter().map(|(start, end, file, protection)| (start + slide, end + slide, file, protection)).collect();
    Loaded { file, segments, entry: entry.expect("the file has an entry") + slide, bound }
}

pub(crate) struct Machine {
    pub(crate) image: Loaded,
    stack: Vec<u8>,
    /// Where the stack is.
    stack_at: u64,
    /// The lowest address of the stack written to so far.
    lowest: u64,
    heap: Vec<u8>,
    /// x0 to x30, and the stack pointer.
    pub(crate) x: [u64; 32],
    /// Negative, zero, carry, overflow.
    flags: [bool; 4],
}

/// How a program ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// With an exit code, from `_exit` or by returning from its entry.
    Exit(i32),
    /// At a `brk` with this number.
    Trap(u32),
}

/// A program that ended, and what it wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ended {
    pub(crate) output: Vec<u8>,
    pub(crate) errors: Vec<u8>,
    pub(crate) how: How,
}

/// What the system does with writes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Writes {
    /// The most bytes it takes at once.
    pub(crate) most: usize,
    /// How many writes to the output work before all fail, and what those give.
    pub(crate) works: usize,
    pub(crate) then: i64,
    /// What each write to the error output gives if none works.
    pub(crate) errors: Option<i64>,
}

impl Writes {
    pub(crate) const ALL: Self = Self { most: usize::MAX, works: usize::MAX, then: -1, errors: None };
}

/// The lowest `bits` of `x`, with copies of the highest of them above.
fn signed(x: u64, bits: u32) -> u64 {
    ((x << (64 - bits)).cast_signed() >> (64 - bits)).cast_unsigned()
}

fn low(x: u64, bits: u32) -> u64 {
    if bits >= 64 { x } else { x & ((1 << bits) - 1) }
}

/// Bits `at` to `at + len` of an instruction.
fn field(w: u32, at: u32, len: u32) -> u64 {
    low(u64::from(w >> at), len)
}

/// `a + b`, or `a - b`, and the flags.
fn sum(bits: u32, a: u64, b: u64, subtract: bool) -> (u64, [bool; 4]) {
    let b = low(if subtract { !b } else { b }, bits);
    let a = low(a, bits);
    let whole = u128::from(a) + u128::from(b) + u128::from(subtract);
    let sum = low(u64::try_from(whole & u128::from(u64::MAX)).unwrap(), bits);
    let sign = |x: u64| x >> (bits - 1) & 1 == 1;
    (sum, [sign(sum), sum == 0, whole >> bits != 0, sign(a) == sign(b) && sign(a) != sign(sum)])
}

impl Machine {
    /// At the start of a program or a thread, with an empty stack at `stack_at`.
    pub(crate) fn new(image: Loaded, stack_at: u64) -> Self {
        let top = stack_at + STACK_SIZE as u64;
        let mut x = [0; 32];
        x[31] = top;
        Self { image, stack: vec![0; STACK_SIZE], stack_at, lowest: top, heap: Vec::new(), x, flags: [false; 4] }
    }

    /// Runs the instruction `w`, which is at `pc` and is no `brk`, and gives where to go on.
    pub(crate) fn instruction(&mut self, pc: u64, w: u32) -> u64 {
        match w >> 25 & 0xf {
            _ if w == 0xd503_201f => {}
            0b1000 | 0b1001 => self.immediate(pc, w),
            0b1010 | 0b1011 => return self.branch(pc, w),
            0b0101 | 0b1101 => self.registers(pc, w),
            _ if w >> 27 & 1 == 1 && w >> 25 & 1 == 0 && w >> 26 & 1 == 0 => self.access(pc, w),
            _ => panic!("{w:#010x} at {pc:#x} is not known here"),
        }
        pc + 4
    }

    /// The bytes at an address in a segment with this protection, on the stack or in the heap.
    pub(crate) fn memory(&self, at: u64, need: u32) -> &[u8] {
        self.find(at, need).unwrap_or_else(|| panic!("{at:#x} is not mapped for {need}"))
    }

    /// `memory`, if there is any.
    pub(crate) fn find(&self, at: u64, need: u32) -> Option<&[u8]> {
        if at == VARIABLE && need == 1 {
            return Some(const { &TRUE.to_le_bytes() });
        }
        for (start, bytes) in [(self.stack_at, &self.stack), (HEAP, &self.heap)] {
            if (start..start + bytes.len() as u64).contains(&at) {
                return Some(&bytes[usize::try_from(at - start).unwrap()..]);
            }
        }
        let segment = self.image.segments.iter().find(|(start, end, _, protection)| (*start..*end).contains(&at) && protection & need != 0);
        let (start, _, file, _) = segment?;
        self.image.file.get(usize::try_from(at - start + file).unwrap()..)
    }

    pub(crate) fn load(&self, at: u64) -> u64 {
        self.read(at, 8)
    }

    fn read(&self, at: u64, size: usize) -> u64 {
        self.memory(at, 1)[..size].iter().rev().fold(0, |x, b| x << 8 | u64::from(*b))
    }

    fn write(&mut self, at: u64, value: u64, size: usize) {
        let (start, bytes) = if at >= HEAP { (HEAP, &mut self.heap) } else { (self.stack_at, &mut self.stack) };
        if start == self.stack_at {
            // Else a full stack could grow past its guard page unseen.
            assert!(at + GUARD >= self.lowest, "a write at {at:#x} is more than a page below the last, {:#x}", self.lowest);
            self.lowest = self.lowest.min(at);
        }
        let at = usize::try_from(at.checked_sub(start).expect("a write to memory that can be written")).unwrap();
        bytes[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
    }

    /// A register that isn't the stack pointer.
    fn get(&self, n: u64) -> u64 {
        if n == 31 { 0 } else { self.x[usize::try_from(n).unwrap()] }
    }

    fn set(&mut self, n: u64, value: u64) {
        if n != 31 {
            self.x[usize::try_from(n).unwrap()] = value;
        }
    }

    /// A register that may be the stack pointer.
    fn sp(&mut self, n: u64) -> &mut u64 {
        &mut self.x[usize::try_from(n).unwrap()]
    }

    fn holds(&self, cond: u64) -> bool {
        let [n, z, c, v] = self.flags;
        let holds = match cond >> 1 {
            0 => z,
            1 => c,
            2 => n,
            3 => v,
            4 => c && !z,
            5 => n == v,
            6 => n == v && !z,
            _ => panic!("a condition that is always so"),
        };
        holds != (cond & 1 == 1)
    }

    /// Adds or subtracts, as bits 29 and 30 of the instruction say. Without flags the result may go to the stack
    /// pointer, if the form allows that.
    fn arithmetic(&mut self, w: u32, a: u64, b: u64, to_sp: bool) {
        let bits = if w >> 31 == 1 { 64 } else { 32 };
        let (sum, flags) = sum(bits, a, b, w >> 30 & 1 == 1);
        let d = field(w, 0, 5);
        if w >> 29 & 1 == 1 {
            self.flags = flags;
            self.set(d, sum);
        } else if to_sp {
            *self.sp(d) = sum;
        } else {
            self.set(d, sum);
        }
    }

    fn logic(&mut self, w: u32, a: u64, b: u64, to_sp: bool) {
        let bits = if w >> 31 == 1 { 64 } else { 32 };
        let operation = w >> 29 & 3;
        let value = low([a & b, a | b, a ^ b, a & b][operation as usize], bits);
        let d = field(w, 0, 5);
        if operation == 3 {
            self.flags = [value >> (bits - 1) & 1 == 1, value == 0, false, false];
        }
        if to_sp && operation != 3 {
            *self.sp(d) = value;
        } else {
            self.set(d, value);
        }
    }

    /// Runs an instruction with immediates: bits 26 to 28 are 100.
    fn immediate(&mut self, pc: u64, w: u32) {
        let (d, n, bits) = (field(w, 0, 5), field(w, 5, 5), if w >> 31 == 1 { 64 } else { 32 });
        let (immr, imms) = (u32::try_from(field(w, 16, 6)).unwrap(), u32::try_from(field(w, 10, 6)).unwrap());
        match field(w, 23, 3) {
            0 | 1 => {
                let by = signed(field(w, 5, 19) << 2 | field(w, 29, 2), 21);
                let address = if w >> 31 == 1 { (pc & !0xfff).wrapping_add(by << 12) } else { pc.wrapping_add(by) };
                self.set(d, address);
            }
            2 => {
                let imm = field(w, 10, 12) << (12 * field(w, 22, 1));
                let a = *self.sp(n);
                self.arithmetic(w, a, imm, true);
            }
            4 => {
                // The element's size is where the highest one of N and the inverse of `imms` is.
                let size = 1u32 << (u32::try_from(field(w, 22, 1)).unwrap() << 6 | (!imms & 63)).ilog2();
                let ones = low(u64::MAX, (imms & (size - 1)) + 1);
                let turn = immr & (size - 1);
                let element = low(ones >> turn | ones << ((size - turn) % size), size);
                let mask = (0..64 / size).fold(0, |all, i| all | element << (i * size));
                self.logic(w, self.get(n), low(mask, bits), true);
            }
            5 => {
                let (shift, imm) = (16 * u32::try_from(field(w, 21, 2)).unwrap(), field(w, 5, 16));
                let value = match w >> 29 & 3 {
                    0 => !(imm << shift),
                    2 => imm << shift,
                    3 => self.get(d) & !(0xffff << shift) | imm << shift,
                    _ => panic!("{w:#010x} is reserved"),
                };
                self.set(d, low(value, bits));
            }
            6 => {
                let from = low(self.get(n), bits);
                // Either a field from `immr` on goes to the bottom, or the lowest bits go up.
                let (len, at) = if imms >= immr { (imms - immr + 1, 0) } else { (imms + 1, bits - immr) };
                let part = low(if at == 0 { from >> immr } else { from }, len);
                let value = match w >> 29 & 3 {
                    0 => signed(part, len) << at,
                    1 => self.get(d) & !(low(u64::MAX, len) << at) | part << at,
                    2 => part << at,
                    _ => panic!("{w:#010x} is reserved"),
                };
                self.set(d, low(value, bits));
            }
            7 => {
                let whole = u128::from(low(self.get(n), bits)) << bits | u128::from(low(self.get(field(w, 16, 5)), bits));
                self.set(d, low(u64::try_from(whole >> imms & u128::from(u64::MAX)).unwrap(), bits));
            }
            _ => panic!("{w:#010x} at {pc:#x} is not known here"),
        }
    }

    /// Runs an instruction on registers: bits 25 to 27 are 101.
    fn registers(&mut self, pc: u64, w: u32) {
        let (d, n, m, bits) = (field(w, 0, 5), field(w, 5, 5), field(w, 16, 5), if w >> 31 == 1 { 64 } else { 32 });
        let (a, b) = (low(self.get(n), bits), low(self.get(m), bits));
        let amount = u32::try_from(field(w, 10, 6)).unwrap();
        let shifted = |kind: u64, by: u32| {
            assert!(by < bits, "{w:#010x} is reserved");
            let up = if by == 0 { 0 } else { b << (bits - by) };
            low(
                [b << by, b >> by, (signed(b, bits).cast_signed() >> by).cast_unsigned(), b >> by | up][usize::try_from(kind).unwrap()],
                bits,
            )
        };
        match w >> 21 & 0xff {
            0x50..=0x57 => {
                let b = shifted(field(w, 22, 2), amount);
                self.logic(w, a, if w >> 21 & 1 == 1 { !b } else { b }, false);
            }
            0x58 | 0x5a | 0x5c => self.arithmetic(w, a, shifted(field(w, 22, 2), amount), false),
            0x59 => {
                let (option, part) = (field(w, 13, 3), 8 << (field(w, 13, 2)));
                let b = self.get(m);
                let b = if option >> 2 == 1 { signed(b, part) } else { low(b, part) };
                let a = *self.sp(n);
                self.arithmetic(w, a, b << field(w, 10, 3), true);
            }
            0xd2 => {
                let b = if w >> 11 & 1 == 1 { m } else { b };
                if self.holds(field(w, 12, 4)) {
                    self.flags = sum(bits, a, b, true).1;
                } else {
                    self.flags = [3, 2, 1, 0].map(|i| w >> i & 1 == 1);
                }
            }
            0xd4 => {
                let other = if w >> 30 & 1 == 1 { !b } else { b };
                let value = if self.holds(field(w, 12, 4)) { a } else { other.wrapping_add(field(w, 10, 1)) };
                self.set(d, low(value, bits));
            }
            0xd6 => {
                let by = u32::try_from(b % u64::from(bits)).unwrap();
                let quotient = |a: i64, b: i64| if b == 0 { 0 } else { a.wrapping_div(b).cast_unsigned() };
                let value = match amount {
                    2 => a.checked_div(b).unwrap_or(0),
                    3 => quotient(signed(a, bits).cast_signed(), signed(b, bits).cast_signed()),
                    // The shifted register is the first here.
                    8 => a << by,
                    9 => a >> by,
                    10 => (signed(a, bits).cast_signed() >> by).cast_unsigned(),
                    11 => a >> by | if by == 0 { 0 } else { a << (bits - by) },
                    _ => panic!("{w:#010x} at {pc:#x} is not known here"),
                };
                self.set(d, low(value, bits));
            }
            0xd8..=0xdf => {
                let (words, third) = ((signed(a, 32), signed(b, 32)), self.get(field(w, 10, 5)));
                let high = |x: u128| u64::try_from(x >> 64).unwrap();
                let product = match w >> 21 & 7 {
                    0 => a.wrapping_mul(b),
                    1 => words.0.wrapping_mul(words.1),
                    2 => high((i128::from(a.cast_signed()) * i128::from(b.cast_signed())).cast_unsigned()),
                    5 => low(a, 32) * low(b, 32),
                    6 => high(u128::from(a) * u128::from(b)),
                    _ => panic!("{w:#010x} at {pc:#x} is not known here"),
                };
                let high_half = matches!(w >> 21 & 7, 2 | 6);
                let third = if high_half { 0 } else { third };
                let value = if w >> 15 & 1 == 1 { third.wrapping_sub(product) } else { third.wrapping_add(product) };
                self.set(d, low(value, bits));
            }
            _ => panic!("{w:#010x} at {pc:#x} is not known here"),
        }
    }

    /// Runs a load or a store: bit 27 is one and bit 25 zero.
    fn access(&mut self, pc: u64, w: u32) {
        let (t, n) = (field(w, 0, 5), field(w, 5, 5));
        let base = *self.sp(n);
        assert!(n != 31 || base.is_multiple_of(16), "the stack pointer is aligned");
        if w >> 25 & 0x1f == 0b10100 {
            let (size, u) = if w >> 31 == 1 { (8, field(w, 10, 5)) } else { (4, field(w, 10, 5)) };
            let by = signed(field(w, 15, 7), 7).wrapping_mul(size);
            let mode = field(w, 23, 2);
            let at = if mode == 1 { base } else { base.wrapping_add(by) };
            let width = usize::try_from(size).unwrap();
            if w >> 22 & 1 == 1 {
                let (low, high) = (self.read(at, width), self.read(at + size, width));
                self.set(t, low);
                self.set(u, high);
            } else {
                // The way a push goes: from the top down.
                self.write(at + size, self.get(u), width);
                self.write(at, self.get(t), width);
            }
            if mode & 1 == 1 {
                *self.sp(n) = base.wrapping_add(by);
            }
            return;
        }
        assert_eq!(w >> 26 & 0xf, 0b1110, "{w:#010x} at {pc:#x} is not known here");
        let scale = w >> 30;
        let by = signed(field(w, 12, 9), 9);
        let (at, after) = if w >> 24 & 1 == 1 {
            (base + (field(w, 10, 12) << scale), base)
        } else {
            match (w >> 21 & 1, w >> 10 & 3) {
                (0, 0) => (base.wrapping_add(by), base),
                (0, 1) => (base, base.wrapping_add(by)),
                (0, 3) => (base.wrapping_add(by), base.wrapping_add(by)),
                (1, 2) => {
                    let (option, index) = (field(w, 13, 3), self.get(field(w, 16, 5)));
                    let index = match option {
                        2 => low(index, 32),
                        3 | 7 => index,
                        6 => signed(index, 32),
                        _ => panic!("{w:#010x} is reserved"),
                    };
                    (base.wrapping_add(index << (scale * (w >> 12 & 1))), base)
                }
                _ => panic!("{w:#010x} at {pc:#x} is not known here"),
            }
        };
        let size = 1 << scale;
        match w >> 22 & 3 {
            0 => self.write(at, self.get(t), size),
            1 => self.set(t, self.read(at, size)),
            operation => {
                let value = signed(self.read(at, size), 8 << scale);
                self.set(t, if operation == 2 { value } else { low(value, 32) });
            }
        }
        if after != base {
            *self.sp(n) = after;
        }
    }

    /// Runs a branch, which bits 26 to 28 say it is, and gives where to go on.
    fn branch(&mut self, pc: u64, w: u32) -> u64 {
        let (t, next) = (self.get(field(w, 0, 5)), pc + 4);
        let to = |bits: u32, at: u32| pc.wrapping_add(signed(field(w, at, bits), bits) << 2);
        let short = |taken: bool| if taken { to(19, 5) } else { next };
        match w >> 24 {
            0x14..=0x17 => to(26, 0),
            0x94..=0x97 => {
                self.x[30] = next;
                to(26, 0)
            }
            0x54 => short(self.holds(field(w, 0, 4))),
            0x34 | 0xb4 | 0x35 | 0xb5 => {
                let zero = low(t, if w >> 31 == 1 { 64 } else { 32 }) == 0;
                short(zero != (w >> 24 & 1 == 1))
            }
            0x36 | 0xb6 | 0x37 | 0xb7 => {
                let bit = field(w, 31, 1) << 5 | field(w, 19, 5);
                if t >> bit & 1 == u64::from(w >> 24 & 1) { to(14, 5) } else { next }
            }
            0xd6 => {
                let to = self.get(field(w, 5, 5));
                match w & 0xffff_fc1f {
                    0xd61f_0000 | 0xd65f_0000 => {}
                    0xd63f_0000 => self.x[30] = next,
                    _ => panic!("{w:#010x} at {pc:#x} is not known here"),
                }
                to
            }
            _ => panic!("{w:#010x} at {pc:#x} is not known here"),
        }
    }
}

/// Runs the program to its end: what it wrote to its output, and its exit code.
pub(crate) fn run(file: &[u8]) -> (Vec<u8>, i32) {
    watch(file, |_, _| {})
}

/// `run`, and shows each instruction's address and the state before it to `see`.
pub(crate) fn watch(file: &[u8], see: impl FnMut(u64, &Machine)) -> (Vec<u8>, i32) {
    let ended = execute(file, Writes::ALL, see);
    let How::Exit(code) = ended.how else { panic!("{ended:?}") };
    assert!(ended.errors.is_empty(), "{ended:?}");
    (ended.output, code)
}

/// A call that hasn't returned: where it returns to, the stack pointer then, and what the caller had in x19 to x28
/// and the flags.
struct Call {
    back: u64,
    sp: u64,
    to: u64,
    kept: [u64; 10],
    flags: [bool; 4],
    number: u64,
}

/// What the convention says a call loses: a number for register `r` in the call `number`, which no address is.
fn lost(number: u64, r: usize) -> u64 {
    0x7a6b_0000_0000_0000 | (number & 0xffff_ffff) << 8 | r as u64
}

/// x9 to x17 are never arguments, and x2 to x7, x9 to x17 and the flags never results: a result is in x0 and x1, an
/// exit's number in x8. So a call loses them, and a caller that keeps a value there across one finds another.
/// x19 to x28 are the caller's: the callee is given others and has to leave them as they were, or have saved them.
const NO_ARGUMENT: std::ops::RangeInclusive<usize> = 9..=17;
const NO_RESULT: [usize; 15] = [2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17];
const KEPT: std::ops::RangeInclusive<usize> = 19..=28;

impl Call {
    /// At the callee's first instruction.
    fn enter(cpu: &mut Machine, back: u64, to: u64, number: u64) -> Self {
        let kept = std::array::from_fn(|i| cpu.x[19 + i]);
        for r in NO_ARGUMENT.chain(KEPT) {
            cpu.x[r] = lost(number, r);
        }
        Self { back, sp: cpu.x[31], to, kept, flags: cpu.flags, number }
    }

    /// Back in the caller. Its flags come back with Z, C and V inverted, whatever the callee did with them: each
    /// condition that reads one of those then reads otherwise for some of the numbers compared. `mi` and `pl` read N
    /// alone, and stay.
    fn leave(self, cpu: &mut Machine) {
        let (to, back) = (self.to, self.back - 4);
        assert_eq!(cpu.x[31], self.sp, "the call of {to:#x} at {back:#x} returns with another stack pointer");
        for r in KEPT {
            assert_eq!(cpu.x[r], lost(self.number, r), "x{r} changed in the call of {to:#x} at {back:#x}, which doesn't save it");
            cpu.x[r] = self.kept[r - 19];
        }
        for r in NO_RESULT {
            cpu.x[r] = lost(self.number, r);
        }
        let [n, z, c, v] = self.flags;
        cpu.flags = [n, !z, !c, !v];
    }
}

/// Whether `w` is `bl` or `blr`.
fn is_call(w: u32) -> bool {
    w >> 26 == 0b10_0101 || w & 0xffff_fc1f == 0xd63f_0000
}

/// Whether `w` is `ret`.
fn is_ret(w: u32) -> bool {
    w & 0xffff_fc1f == 0xd65f_0000
}

/// A return to `to`: if that is where the last call returns to, it has ended.
fn returned(open: &mut Vec<Call>, cpu: &mut Machine, to: u64) {
    if let Some(call) = open.pop_if(|call| call.back == to) {
        call.leave(cpu);
    }
}

/// Runs the program to its end, whatever that is. Each call loses what the convention lets it lose (`Call`), and
/// it panics if one changes what it has to keep.
pub(crate) fn execute(file: &[u8], writes: Writes, mut see: impl FnMut(u64, &Machine)) -> Ended {
    let mut cpu = Machine::new(load(file, 0), STACK);
    let mut pc = cpu.image.entry;
    let (mut open, mut made): (Vec<Call>, u64) = (Vec::new(), 0);
    let (mut output, mut errors, mut calls) = (Vec::new(), Vec::new(), 0);
    let exit = |x: u64| How::Exit(i32::try_from(x & 0xff).unwrap());
    for _ in 0..50_000_000 {
        assert_eq!(cpu.x[31] % 16, 0, "the stack pointer is aligned");
        if pc == 0 {
            // The entry returned: the system's own code exits then.
            assert!(open.is_empty(), "the entry returned inside {} calls", open.len());
            return Ended { output, errors, how: exit(cpu.x[0]) };
        }
        if let Some(name) = cpu.image.bound.iter().zip(0..).find(|(_, i)| pc == SYSTEM + 4 * i).map(|(name, _)| name.as_str()) {
            let result = match name {
                "_write" => {
                    let bytes = &cpu.memory(cpu.x[1], 1)[..usize::try_from(cpu.x[2]).unwrap()];
                    match cpu.x[0] {
                        1 if calls >= writes.works => writes.then.cast_unsigned(),
                        1 => {
                            calls += 1;
                            let bytes = &bytes[..bytes.len().min(writes.most)];
                            output.extend_from_slice(bytes);
                            bytes.len() as u64
                        }
                        2 if writes.errors.is_some() => writes.errors.unwrap().cast_unsigned(),
                        2 => {
                            let bytes = &bytes[..bytes.len().min(writes.most)];
                            errors.extend_from_slice(bytes);
                            bytes.len() as u64
                        }
                        file => panic!("a write to file {file}"),
                    }
                }
                "_mmap" => {
                    let [0, len, 3, 0x1002, u64::MAX, 0] = cpu.x[..6] else { panic!("mmap of {:x?}", &cpu.x[..6]) };
                    assert!(len > 0);
                    let at = cpu.heap.len() as u64;
                    match len.checked_next_multiple_of(0x4000).filter(|len| at + len <= HEAP_SIZE) {
                        Some(len) => {
                            cpu.heap.resize(usize::try_from(at + len).unwrap(), 0);
                            HEAP + at
                        }
                        None => u64::MAX,
                    }
                }
                "_exit" => return Ended { output, errors, how: exit(cpu.x[0]) },
                "_CFBooleanGetValue" => u64::from(cpu.x[0] == TRUE),
                "_MTLCreateSystemDefaultDevice" => 1 << 40,
                name => panic!("a call of {name}"),
            };
            // A call may lose all of these.
            cpu.x[..18].fill(0xdead_dead_dead_dead);
            cpu.flags = cpu.flags.map(|f| !f);
            cpu.x[0] = result;
            pc = cpu.x[30];
            returned(&mut open, &mut cpu, pc);
            continue;
        }
        see(pc, &cpu);
        let w = u32_at(cpu.memory(pc, 4), 0);
        if w & 0xffe0_001f == 0xd420_0000 {
            return Ended { output, errors, how: How::Trap(w >> 5 & 0xffff) };
        }
        let next = cpu.instruction(pc, w);
        if is_call(w) {
            made += 1;
            open.push(Call::enter(&mut cpu, pc + 4, next, made));
        } else if is_ret(w) {
            returned(&mut open, &mut cpu, next);
        }
        pc = next;
    }
    panic!("the program doesn't end");
}
