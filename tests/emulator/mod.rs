//! Runs a linked test program on any host: reads the file as the system does, by its load commands, and
//! interprets the instructions that `tests/program` and the linker's stubs use. So CI, which has no Mac,
//! checks what a linked or patched program does, not only its bytes.

const BASE: u64 = 1 << 32;
const STACK: u64 = 0x10_0000;
const STACK_SIZE: usize = 1 << 20;
/// Where the system's functions are: the first import bound is here, the next one instruction on.
const SYSTEM: u64 = 0x10;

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
struct Loaded {
    file: Vec<u8>,
    /// Start, end, file offset, protection.
    segments: Vec<(u64, u64, u64, u32)>,
    entry: u64,
    bound: Vec<String>,
}

fn load(b: &[u8]) -> Loaded {
    let (mut segments, mut entry, mut fixups) = (Vec::new(), None, None);
    let mut at = 32;
    for _ in 0..u32_at(b, 16) {
        match u32_at(b, at) {
            0x19 => {
                let start = u64_at(b, at + 24);
                segments.push((start, start + u64_at(b, at + 32), u64_at(b, at + 40), u32_at(b, at + 60)));
            }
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
                assert_eq!(import & 0xff, 1, "from the first library");
                let at = usize::try_from(pointer).unwrap();
                file[at..at + 8].copy_from_slice(&(SYSTEM + 4 * bound.len() as u64).to_le_bytes());
                bound.push(text(b, names + u64::from(import >> 9)));
                match (value >> 51) & 0xfff {
                    0 => break,
                    // A chain ends with its page: the system starts the next page's chain itself.
                    next => pointer += 4 * next,
                }
            }
        }
    }
    Loaded { file, segments, entry: entry.expect("the file has an entry"), bound }
}

pub(crate) struct Machine {
    image: Loaded,
    stack: Vec<u8>,
    /// x0 to x30, and the stack pointer.
    pub(crate) x: [u64; 32],
}

impl Machine {
    /// The bytes at an address in a segment with this protection, or on the stack.
    fn memory(&self, at: u64, need: u32) -> &[u8] {
        if (STACK..STACK + STACK_SIZE as u64).contains(&at) {
            return &self.stack[usize::try_from(at - STACK).unwrap()..];
        }
        let segment = self.image.segments.iter().find(|(start, end, _, protection)| (*start..*end).contains(&at) && protection & need != 0);
        let (start, _, file, _) = segment.unwrap_or_else(|| panic!("{at:#x} is not mapped for {need}"));
        &self.image.file[usize::try_from(at - start + file).unwrap()..]
    }

    pub(crate) fn load(&self, at: u64) -> u64 {
        u64_at(self.memory(at, 1), 0)
    }

    fn store(&mut self, at: u64, value: u64) {
        let at = usize::try_from(at - STACK).unwrap();
        self.stack[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// A register that isn't the stack pointer.
    fn get(&self, n: u32) -> u64 {
        if n == 31 { 0 } else { self.x[n as usize] }
    }
}

/// Runs the program to its call of `_exit`: what it wrote to its output, and its exit code.
pub(crate) fn run(file: &[u8]) -> (Vec<u8>, i32) {
    watch(file, |_, _| {})
}

/// `run`, and shows each instruction's address and the state before it to `see`.
pub(crate) fn watch(file: &[u8], mut see: impl FnMut(u64, &Machine)) -> (Vec<u8>, i32) {
    let image = load(file);
    let mut pc = image.entry;
    let mut cpu = Machine { image, stack: vec![0; STACK_SIZE], x: [0; 32] };
    cpu.x[31] = STACK + STACK_SIZE as u64;
    let mut out = Vec::new();
    for _ in 0..10_000_000 {
        assert_eq!(cpu.x[31] % 16, 0, "the stack pointer is aligned");
        if let Some(name) = cpu.image.bound.iter().zip(0..).find(|(_, i)| pc == SYSTEM + 4 * i).map(|(name, _)| name.as_str()) {
            match name {
                "_write" => {
                    assert_eq!(cpu.x[0], 1);
                    let len = usize::try_from(cpu.x[2]).unwrap();
                    out.extend_from_slice(&cpu.memory(cpu.x[1], 1)[..len]);
                    cpu.x[0] = cpu.x[2];
                }
                "_exit" => return (out, i32::try_from(cpu.x[0]).unwrap()),
                name => panic!("a call of {name}"),
            }
            pc = cpu.x[30];
            continue;
        }
        see(pc, &cpu);
        let w = u32_at(cpu.memory(pc, 4), 0);
        let (d, n, k) = (w & 31, (w >> 5) & 31, (w >> 16) & 31);
        let unsigned = u64::from((w >> 10) & 0xfff);
        let branch = i64::from((w << 6).cast_signed() >> 4);
        let mut next = pc + 4;
        match w {
            // stp x20, x19, [sp, #-32]!
            0xa9be_4ff4 => {
                let sp = cpu.x[31] - 32;
                cpu.x[31] = sp;
                cpu.store(sp, cpu.x[20]);
                cpu.store(sp + 8, cpu.x[19]);
            }
            // stp x29, x30, [sp, #16]
            0xa901_7bfd => {
                cpu.store(cpu.x[31] + 16, cpu.x[29]);
                cpu.store(cpu.x[31] + 24, cpu.x[30]);
            }
            // ldp x29, x30, [sp, #16]
            0xa941_7bfd => (cpu.x[29], cpu.x[30]) = (cpu.load(cpu.x[31] + 16), cpu.load(cpu.x[31] + 24)),
            // ldp x20, x19, [sp], #32
            0xa8c2_4ff4 => {
                let sp = cpu.x[31];
                (cpu.x[20], cpu.x[19], cpu.x[31]) = (cpu.load(sp), cpu.load(sp + 8), sp + 32);
            }
            // stp x29, x30, [sp, #-16]!
            0xa9bf_7bfd => {
                let sp = cpu.x[31] - 16;
                cpu.x[31] = sp;
                cpu.store(sp, cpu.x[29]);
                cpu.store(sp + 8, cpu.x[30]);
            }
            // ldp x29, x30, [sp], #16
            0xa8c1_7bfd => {
                let sp = cpu.x[31];
                (cpu.x[29], cpu.x[30], cpu.x[31]) = (cpu.load(sp), cpu.load(sp + 8), sp + 16);
            }
            0xd503_201f => {}
            // sub sp, sp, #16
            0xd100_43ff => cpu.x[31] -= 16,
            0xd65f_03c0 => next = cpu.x[30],
            0x3600_005f => next = pc + 8,
            0x9240_1e60 => cpu.x[0] = cpu.x[19] & 0xff,
            _ if w >> 21 == 0xd280_0000 >> 21 => cpu.x[d as usize] = u64::from((w >> 5) & 0xffff),
            _ if w & 0xffe0_ffe0 == 0xaa00_03e0 => cpu.x[d as usize] = cpu.get(k),
            _ if w & 0xffe0_fc00 == 0x8b00_0000 => cpu.x[d as usize] = cpu.get(n).wrapping_add(cpu.get(k)),
            _ if w & 0xffe0_fc00 == 0xca00_0000 => cpu.x[d as usize] = cpu.get(n) ^ cpu.get(k),
            _ if w & 0xffe0_fc00 == 0x9b00_7c00 => cpu.x[d as usize] = cpu.get(n).wrapping_mul(cpu.get(k)),
            _ if w >> 22 == 0x9100_0000 >> 22 => cpu.x[d as usize] = cpu.x[n as usize] + unsigned,
            _ if w >> 22 == 0xf940_0000 >> 22 => cpu.x[d as usize] = cpu.load(cpu.x[n as usize] + 8 * unsigned),
            _ if w >> 22 == 0xf900_0000 >> 22 => cpu.store(cpu.x[n as usize] + 8 * unsigned, cpu.get(d)),
            _ if w & 0x9f00_0000 == 0x9000_0000 => {
                let pages = (((w >> 5) & 0x7_ffff) << 2) | ((w >> 29) & 3);
                let pages = i64::from((pages << 11).cast_signed() >> 11);
                cpu.x[d as usize] = (pc & !0xfff).wrapping_add_signed(pages << 12);
            }
            _ if w >> 26 == 0b10_0101 => {
                cpu.x[30] = next;
                next = pc.wrapping_add_signed(branch);
            }
            _ if w >> 26 == 0b00_0101 => next = pc.wrapping_add_signed(branch),
            0xd61f_0200 => next = cpu.x[16],
            _ => panic!("{w:#010x} at {pc:#x} is not an instruction of the test programs"),
        }
        pc = next;
    }
    panic!("the program doesn't end");
}
