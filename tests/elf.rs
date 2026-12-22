//! The ELF writer (docs/link.md) through its public function: hand-assembled programs for x86-64 and arm64 Linux,
//! run on this machine or under qemu, and read by binutils' and LLVM's tools. A part that needs a processor, qemu
//! or a tool this machine doesn't have is skipped, and says so on stderr. With `ROK_ELF_RUNS=all` in the environment, which CI
//! sets when it installs qemu (`[check.elf]` in ci-verdict.toml), a program that can't run is a failure.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use rok::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, Epilogue, Origin, Prologue, Reloc, RelocKind, SymbolId};
use rok::link::elf::{AARCH64_LINUX, X86_64_LINUX, link};
use rok::link::{DEFAULT_SPARE, LinkError, Options};
use rok::target::{Arch, Target};
use sha2::{Digest as _, Sha256};

const TARGETS: [Target; 2] = [X86_64_LINUX, AARCH64_LINUX];

fn options(entry: SymbolId) -> Options<'static> {
    Options { entry, identifier: "test", spare: DEFAULT_SPARE, threads: 2 }
}

/// A function's code as it is written, for one processor.
struct Code {
    arch: Arch,
    bytes: Vec<u8>,
    relocs: Vec<Reloc>,
    epilogues: Vec<Epilogue>,
    frame_at: u32,
}

impl Code {
    /// A function that has set up its frame: the caller's frame pointer saved, and its own set.
    fn new(arch: Arch) -> Self {
        let mut code = Self { arch, bytes: Vec::new(), relocs: Vec::new(), epilogues: Vec::new(), frame_at: 0 };
        match arch {
            // push rbp; mov rbp, rsp
            Arch::X86_64 => code.bytes.extend([0x55, 0x48, 0x89, 0xe5]),
            // stp x29, x30, [sp, #-16]!; mov x29, sp
            Arch::Aarch64 => code.words(&[0xa9bf_7bfd, 0x9100_03fd]),
        }
        code.frame_at = code.at();
        code
    }

    fn at(&self) -> u32 {
        u32::try_from(self.bytes.len()).unwrap()
    }

    fn words(&mut self, words: &[u32]) {
        self.bytes.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    }

    /// A relocation at the next byte, and on x86-64 the zeros of its field.
    fn reloc(&mut self, kind: RelocKind, target: SymbolId, addend: i32) {
        self.relocs.push(Reloc { offset: self.at(), kind, target, addend });
        if self.arch == Arch::X86_64 {
            self.bytes.extend([0; 4]);
        }
    }

    fn call(&mut self, target: SymbolId) {
        match self.arch {
            Arch::X86_64 => self.bytes.push(0xe8),
            Arch::Aarch64 => {}
        }
        self.reloc(RelocKind::Call, target, 0);
        if self.arch == Arch::Aarch64 {
            self.words(&[0x9400_0000]);
        }
    }

    /// The `n`th argument, from 0, is `value`.
    fn argument(&mut self, n: u8, value: u16) {
        match self.arch {
            // mov edi, mov esi or mov edx.
            Arch::X86_64 => {
                self.bytes.push([0xbf, 0xbe, 0xba][usize::from(n)]);
                self.bytes.extend(u32::from(value).to_le_bytes());
            }
            Arch::Aarch64 => self.words(&[0xd280_0000 | (u32::from(value) << 5) | u32::from(n)]),
        }
    }

    /// The second argument is the address of `data`.
    fn address(&mut self, data: SymbolId) {
        match self.arch {
            // lea rsi, [rip + data]: the field ends the instruction.
            Arch::X86_64 => {
                self.bytes.extend([0x48, 0x8d, 0x35]);
                self.reloc(RelocKind::PcRel32, data, -4);
            }
            // adrp x1, data; add x1, x1, :lo12:data
            Arch::Aarch64 => {
                self.reloc(RelocKind::Page, data, 0);
                self.words(&[0x9000_0001]);
                self.reloc(RelocKind::PageOffset, data, 0);
                self.words(&[0x9100_0021]);
            }
        }
    }

    /// The result is `value`.
    fn result(&mut self, value: u16) {
        match self.arch {
            Arch::X86_64 => {
                self.bytes.push(0xb8);
                self.bytes.extend(u32::from(value).to_le_bytes());
            }
            Arch::Aarch64 => self.words(&[0x5280_0000 | (u32::from(value) << 5)]),
        }
    }

    /// Adds `n`, below 128, to the result.
    fn add(&mut self, n: u8) {
        match self.arch {
            Arch::X86_64 => self.bytes.extend([0x83, 0xc0, n]),
            Arch::Aarch64 => self.words(&[0x1100_0000 | (u32::from(n) << 10)]),
        }
    }

    /// Linux's system call `x86_64` on x86-64 and `aarch64` on arm64, with the arguments as they are.
    fn system_call(&mut self, x86_64: u16, aarch64: u16) {
        match self.arch {
            Arch::X86_64 => {
                self.result(x86_64);
                self.bytes.extend([0x0f, 0x05]);
            }
            Arch::Aarch64 => self.words(&[0xd280_0008 | (u32::from(aarch64) << 5), 0xd400_0001]),
        }
    }

    /// Returns.
    fn epilogue(&mut self) {
        match self.arch {
            Arch::X86_64 => self.bytes.push(0x5d),
            Arch::Aarch64 => self.words(&[0xa8c1_7bfd]),
        }
        let start = self.at();
        match self.arch {
            Arch::X86_64 => self.bytes.push(0xc3),
            Arch::Aarch64 => self.words(&[0xd65f_03c0]),
        }
        self.epilogues.push(Epilogue { start, end: self.at() });
    }

    /// A trap where nothing should come.
    fn trap(&mut self) {
        match self.arch {
            Arch::X86_64 => self.bytes.extend([0x0f, 0x0b]),
            Arch::Aarch64 => self.words(&[0xd420_0020]),
        }
    }

    fn push(&self, to: &mut Artifacts, symbol: SymbolId) -> ArtifactId {
        let prologue = Prologue { frame_at: self.frame_at, end: self.frame_at, saved: 0 };
        to.push(Artifact {
            symbol,
            kind: ArtifactKind::Code,
            align: 4,
            bytes: &self.bytes,
            relocs: &self.relocs,
            bindings: &[],
            source_map: &[],
            prologue: Some(prologue),
            epilogues: &self.epilogues,
            frame_size: 16,
            calls_indirectly: false,
        })
        .unwrap()
    }
}

fn rok(store: &mut Artifacts, name: &str) -> SymbolId {
    store.intern(name, Origin::Rok).unwrap()
}

/// A program that prints `message` and exits with `code`, after it calls `before` from `main` and adds what that
/// returns. `start` calls `main` and exits with its result; `write` and `exit` are system calls.
struct Hello<'a> {
    message: &'a [u8],
    code: u16,
    before: Option<&'a str>,
}

impl Hello<'_> {
    /// The artifacts, in the order to link them, and the entry.
    fn build(&self, target: Target, store: &mut Artifacts) -> (Vec<ArtifactId>, SymbolId) {
        let arch = target.arch;
        let [start, main, write, exit] = ["start", "main", "write", "exit"].map(|name| rok(store, name));
        let (message, message_id) = store.constant(self.message, 1).unwrap();

        let mut c = Code::new(arch);
        c.call(main);
        if arch == Arch::X86_64 {
            // mov edi, eax
            c.bytes.extend([0x89, 0xc7]);
        }
        c.call(exit);
        c.trap();
        let mut ids = vec![c.push(store, start)];

        let mut c = Code::new(arch);
        c.argument(0, 1);
        c.address(message);
        c.argument(2, u16::try_from(self.message.len()).unwrap());
        c.call(write);
        c.result(self.code);
        if let Some(before) = self.before {
            // The result is kept on the stack across the call, and added after it.
            match arch {
                // push rax; push rax; call; pop rcx; pop rcx; add eax, ecx
                Arch::X86_64 => c.bytes.extend([0x50, 0x50]),
                // str x0, [sp, #-16]!
                Arch::Aarch64 => c.words(&[0xf81f_0fe0]),
            }
            c.call(rok(store, before));
            match arch {
                Arch::X86_64 => c.bytes.extend([0x59, 0x59, 0x01, 0xc8]),
                // ldr x1, [sp], #16; add w0, w0, w1
                Arch::Aarch64 => c.words(&[0xf841_07e1, 0x0b01_0000]),
            }
        }
        c.epilogue();
        ids.push(c.push(store, main));

        let mut c = Code::new(arch);
        c.system_call(1, 64);
        c.epilogue();
        ids.push(c.push(store, write));

        let mut c = Code::new(arch);
        c.system_call(231, 94);
        c.trap();
        ids.push(c.push(store, exit));
        ids.push(message_id);
        (ids, start)
    }

    fn link(&self, target: Target) -> Vec<u8> {
        let mut store = Artifacts::new(target);
        let (ids, entry) = self.build(target, &mut store);
        link(&[&store], &ids, &options(entry)).unwrap().0
    }
}

const HELLO: Hello<'static> = Hello { message: b"hello from rok on Linux\n", code: 42, before: None };

/// `n` functions, each of which calls the one before and adds a number from 1 to 7 to what it returns; and what
/// the last returns, as an exit code.
fn chain(arch: Arch, store: &mut Artifacts, n: usize) -> (Vec<ArtifactId>, u8) {
    let mut ids = Vec::with_capacity(n);
    let mut sum = 0u8;
    for i in 0..n {
        let mut c = Code::new(arch);
        if i == 0 {
            c.result(0);
        } else {
            c.call(rok(store, &format!("rok.chain.{}", i - 1)));
        }
        let k = u8::try_from(i % 7 + 1).unwrap();
        sum = sum.wrapping_add(k);
        c.add(k);
        c.epilogue();
        let symbol = rok(store, &format!("rok.chain.{i}"));
        ids.push(c.push(store, symbol));
    }
    (ids, sum)
}

fn folder(test: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("elf").join(test);
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn save(folder: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = folder.join(name);
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn available(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|out| out.status.success())
}

/// Runs the program on this machine or under qemu, and gives its output and exit code; `None`, said on stderr,
/// where neither can.
fn run(target: &Target, path: &Path) -> Option<(Vec<u8>, i32)> {
    let (own, qemu) = match target.arch {
        Arch::X86_64 => ("x86_64", "qemu-x86_64"),
        Arch::Aarch64 => ("aarch64", "qemu-aarch64"),
    };
    let mut command = if cfg!(target_os = "linux") && std::env::consts::ARCH == own {
        Command::new(path)
    } else if available(qemu) {
        let mut command = Command::new(qemu);
        command.arg(path);
        command
    } else {
        assert!(std::env::var_os("ROK_ELF_RUNS").is_none_or(|v| v != "all"), "no {qemu}, and ROK_ELF_RUNS asks to run every program");
        eprintln!("skipped: running a {own} Linux program needs that machine or {qemu}, and this one has neither");
        return None;
    };
    let out = command.output().unwrap();
    assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    Some((out.stdout, out.status.code().expect("it exits")))
}

/// What `tool` prints for `args` and the file, which must be without an error or a warning; `None`, said on
/// stderr, if it isn't installed.
fn inspect(tool: &str, args: &[&str], path: &Path) -> Option<String> {
    if !available(tool) {
        eprintln!("skipped: {tool} is not installed");
        return None;
    }
    let out = Command::new(tool).args(args).arg(path).output().unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && stderr.is_empty(), "{tool} {args:?}: {stderr}");
    let lower = stdout.to_lowercase();
    assert!(!lower.contains("warning") && !lower.contains("error"), "{tool} {args:?}: {stdout}");
    Some(stdout.into_owned())
}

/// Reads the ELF header's and program headers' fields that the system loads by.
struct Headers {
    kind: u16,
    machine: u16,
    entry: u64,
    /// Type, flags, offset, address, size in the file and in memory, alignment.
    segments: Vec<(u32, u32, u64, u64, u64, u64, u64)>,
}

fn read(b: &[u8]) -> Headers {
    let u16_at = |at: usize| u16::from_le_bytes(b[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    assert_eq!(b[..8], [0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
    let (phoff, phnum) = (usize::try_from(u64_at(32)).unwrap(), usize::from(u16_at(56)));
    let segments = (0..phnum)
        .map(|i| {
            let at = phoff + i * 56;
            (u32_at(at), u32_at(at + 4), u64_at(at + 8), u64_at(at + 16), u64_at(at + 32), u64_at(at + 40), u64_at(at + 48))
        })
        .collect();
    Headers { kind: u16_at(16), machine: u16_at(18), entry: u64_at(24), segments }
}

#[test]
fn a_program_prints_a_line_and_exits_with_its_code() {
    let dir = folder("hello");
    for target in TARGETS {
        let path = save(&dir, &format!("{:?}", target.arch), &HELLO.link(target));
        if let Some(result) = run(&target, &path) {
            assert_eq!(result, (HELLO.message.to_vec(), 42), "{:?}", target.arch);
        }
    }
}

#[test]
fn code_is_never_writable_the_stack_never_executable_and_segments_fill_whole_pages() {
    for target in TARGETS {
        let bytes = HELLO.link(target);
        let h = read(&bytes);
        assert_eq!((h.kind, h.machine), (3, if target.arch == Arch::X86_64 { 62 } else { 183 }));
        let loads: Vec<_> = h.segments.iter().filter(|s| s.0 == 1).collect();
        assert_eq!(loads.iter().map(|s| s.1).collect::<Vec<_>>(), [4, 5, 4], "R, RX, R");
        for &&(_, flags, offset, address, file, memory, align) in &loads {
            assert!(flags & 2 == 0, "a loaded segment is writable");
            assert_eq!((offset, file, align), (address, memory, u64::from(target.page_size)));
            assert_eq!(offset % align, 0);
        }
        assert!((loads[1].3..loads[1].3 + loads[1].4).contains(&h.entry));
        let stack: Vec<_> = h.segments.iter().filter(|s| s.0 == 0x6474_e551).collect();
        assert_eq!(stack.len(), 1);
        assert_eq!(stack[0].1, 6, "the stack is read and write, never execute");
        // The build ID, after its note's header and owner.
        let note = h.segments.iter().find(|s| s.0 == 4).unwrap();
        let at = usize::try_from(note.2).unwrap();
        assert_eq!((note.4, &bytes[at..at + 16]), (36, &[4, 0, 0, 0, 20, 0, 0, 0, 3, 0, 0, 0, b'G', b'N', b'U', 0][..]));
        assert!(bytes[at + 16..at + 36].iter().any(|b| *b != 0));
    }
}

#[test]
fn readelf_and_llvm_readelf_find_no_error_and_objdump_names_the_functions() {
    let dir = folder("tools");
    for target in TARGETS {
        let path = save(&dir, &format!("{:?}", target.arch), &HELLO.link(target));
        for (tool, args) in [("readelf", &["-a", "-W"][..]), ("llvm-readelf", &["--all"][..])] {
            if let Some(out) = inspect(tool, args, &path) {
                assert!(out.contains("GNU_STACK") && out.contains("Build ID"), "{tool}: {out}");
                assert!(out.contains(" main") && out.contains(" write"), "{tool}: the symbols are listed: {out}");
            }
        }
        let objdump = if target.arch == Arch::X86_64 { "objdump" } else { "aarch64-linux-gnu-objdump" };
        for tool in [objdump, "llvm-objdump"] {
            let Some(out) = inspect(tool, &["-d"], &path) else { continue };
            for name in ["start", "main", "write", "exit"] {
                assert!(out.contains(&format!("<{name}>:")), "{tool} names `{name}`: {out}");
            }
            assert!(out.contains("<main>") && out.contains("<write>") && out.contains("<exit>"), "{tool}: calls by name: {out}");
        }
    }
}

#[test]
fn two_links_give_the_same_bytes_on_any_number_of_threads_and_stores() {
    for target in TARGETS {
        let first = HELLO.link(target);
        assert_eq!(HELLO.link(target), first);
        let mut store = Artifacts::new(target);
        let (ids, entry) = HELLO.build(target, &mut store);
        for threads in [1, 3, 8] {
            assert_eq!(link(&[&store], &ids, &Options { threads, ..options(entry) }).unwrap().0, first);
        }
        // `main` and its message in a store of their own, made after the rest, and the message made twice.
        let mut other = Artifacts::new(target);
        let mut more = Artifacts::new(target);
        let (all, _) = HELLO.build(target, &mut more);
        let (_, again) = other.constant(HELLO.message, 1).unwrap();
        let ids = [ids[0], all[1], ids[2], ids[3], again, ids[4]];
        assert_eq!(link(&[&other, &store, &more], &ids, &options(entry)).unwrap().0, first);
    }
}

#[test]
fn the_bytes_are_those_this_version_of_rok_wrote_on_any_machine() {
    let hashes: Vec<String> =
        TARGETS.iter().map(|t| Sha256::digest(HELLO.link(*t)).iter().fold(String::new(), |hex, b| hex + &format!("{b:02x}"))).collect();
    assert_eq!(
        hashes,
        [
            "3629f6e25ad6a5ad875ce9f95e244245664cf1bde4c2410fe62e1c306e8fdb0e",
            "85939fb9a0b32cb3ec95de835d56d3f8e4d6ffb253e3e0f80f43891d5e188d3d"
        ]
    );
}

#[test]
fn a_program_without_data_or_with_only_empty_data_runs() {
    let dir = folder("no-data");
    for target in TARGETS {
        for message in [&b""[..], b"x"] {
            let hello = Hello { message, code: 7, before: None };
            let bytes = hello.link(target);
            let loads = read(&bytes).segments.iter().filter(|s| s.0 == 1).count();
            assert_eq!(loads, if message.is_empty() { 2 } else { 3 }, "only data that has bytes gets a segment");
            let path = save(&dir, &format!("{:?}-{}", target.arch, message.len()), &bytes);
            if let Some(result) = run(&target, &path) {
                assert_eq!(result, (message.to_vec(), 7));
            }
            if message.is_empty() {
                inspect("readelf", &["-a", "-W"], &path);
                inspect("llvm-readelf", &["--all"], &path);
            }
        }
    }
}

/// The address, size and kind of each symbol, by the section headers.
fn symbols(b: &[u8]) -> Vec<(u64, u64, u8)> {
    let long = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let sections = usize::try_from(long(40)).unwrap();
    // The fourth, after the empty one.
    let symtab = sections + 4 * 64;
    assert_eq!(b[symtab + 4], 2, "it is the symbol table");
    let (start, size) = (usize::try_from(long(symtab + 24)).unwrap(), usize::try_from(long(symtab + 32)).unwrap());
    (start..start + size).step_by(24).map(|at| (long(at + 8), long(at + 16), b[at + 4])).collect()
}

#[test]
fn regression_an_empty_constant_with_a_large_alignment_is_inside_a_segment() {
    for target in TARGETS {
        for message in [&b""[..], b"x", &[b'x'; 0x1000]] {
            for align in [32, 0x1000, target.page_size] {
                let mut store = Artifacts::new(target);
                let (mut ids, entry) = Hello { message, code: 7, before: None }.build(target, &mut store);
                ids.push(store.constant(b"", align).unwrap().1);
                let bytes = link(&[&store], &ids, &options(entry)).unwrap().0;
                let &(address, size, kind) = symbols(&bytes).last().unwrap();
                assert_eq!((size, kind, address % u64::from(align)), (0, 1, 0));
                let loads = read(&bytes).segments.into_iter().filter(|s| s.0 == 1);
                let holds = loads.filter(|s| (s.3..s.3 + s.5).contains(&address)).count();
                assert_eq!(holds, 1, "{:?}, {} bytes before it, aligned to {align}: {address:#x}", target.arch, message.len());
            }
        }
    }
}

#[test]
fn an_unknown_symbol_is_named_in_the_error() {
    for target in TARGETS {
        let hello = Hello { before: Some("nowhere"), ..HELLO };
        let mut store = Artifacts::new(target);
        let (ids, entry) = hello.build(target, &mut store);
        assert_eq!(link(&[&store], &ids, &options(entry)).unwrap_err(), LinkError::Undefined("nowhere".to_string()));
        assert_eq!(
            link(&[&store], &ids[1..], &options(entry)).unwrap_err(),
            LinkError::NoEntry("start".to_string()),
            "the entry isn't linked"
        );
        // Nothing comes from a C library.
        let mut store = Artifacts::new(target);
        let write = store.intern("write", Origin::System).unwrap();
        let mut c = Code::new(target.arch);
        c.call(write);
        c.epilogue();
        let main = rok(&mut store, "main");
        let id = c.push(&mut store, main);
        assert_eq!(link(&[&store], &[id], &options(main)).unwrap_err(), LinkError::Undefined("write".to_string()));
    }
}

#[test]
fn an_x86_64_field_cut_short_is_refused() {
    // `push rbp; mov rbp, rsp; call` with 1, 2 or 3 of its displacement's 4 bytes: the rest would be the padding.
    for missing in 1..=3 {
        let mut store = Artifacts::new(X86_64_LINUX);
        let main = rok(&mut store, "main");
        let mut c = Code::new(Arch::X86_64);
        c.bytes.push(0xe8);
        c.reloc(RelocKind::Call, main, 0);
        c.bytes.truncate(c.bytes.len() - missing);
        let id = c.push(&mut store, main);
        assert_eq!(
            link(&[&store], &[id], &options(main)).unwrap_err(),
            LinkError::Relocation { of: "main".to_string(), offset: 5, why: "it is outside the code" },
            "{missing} bytes missing"
        );
    }
}

#[test]
fn between_functions_and_in_the_spare_room_code_that_runs_on_traps() {
    for target in TARGETS {
        let bytes = HELLO.link(target);
        let text = read(&bytes).segments.into_iter().filter(|s| s.0 == 1).nth(1).unwrap();
        let text = &bytes[usize::try_from(text.2).unwrap()..usize::try_from(text.2 + text.4).unwrap()];
        // x86-64's `int3`; on arm64 zeros are `udf`.
        let fill = if target.arch == Arch::X86_64 { 0xcc } else { 0 };
        let spare = text.len() - usize::try_from(DEFAULT_SPARE).unwrap();
        assert!(text[spare..].iter().all(|b| *b == fill), "{:?}: the spare room", target.arch);
        // `start` ends with its trap, and `main` starts on the next 16 bytes.
        let trap: &[u8] = if target.arch == Arch::X86_64 { &[0x0f, 0x0b] } else { &0xd420_0020u32.to_le_bytes() };
        let end = text.windows(trap.len()).position(|w| w == trap).unwrap() + trap.len();
        assert_ne!(end % 16, 0);
        assert!(text[end..end.next_multiple_of(16)].iter().all(|b| *b == fill), "{:?}: after `start`", target.arch);
    }
}

#[test]
fn a_relocation_out_of_reach_is_refused_with_where_it_is() {
    // On arm64 a call reaches 128 MiB: past the room for growth, a call to the message is out of reach.
    let mut store = Artifacts::new(AARCH64_LINUX);
    let (ids, entry) = HELLO.build(AARCH64_LINUX, &mut store);
    let far = Options { spare: 128 << 20, ..options(entry) };
    let (message, _) = store.constant(HELLO.message, 1).unwrap();
    let mut c = Code::new(Arch::Aarch64);
    c.call(message);
    c.epilogue();
    let reach = rok(&mut store, "reach");
    let mut ids = ids;
    ids.insert(1, c.push(&mut store, reach));
    let error = link(&[&store], &ids, &far).unwrap_err();
    assert_eq!(
        error,
        LinkError::Relocation { of: "reach".to_string(), offset: 8, why: "a call reaches 128 MiB, and its target is farther" }
    );
    assert_eq!(error.to_string(), "relocation at byte 8 of `reach`: a call reaches 128 MiB, and its target is farther");
    assert!(link(&[&store], &ids, &options(entry)).is_ok(), "in reach without the room");
}

#[test]
fn a_hundred_thousand_functions_and_as_many_relocations_link_and_run() {
    let dir = folder("chain");
    for target in TARGETS {
        let mut store = Artifacts::new(target);
        let (hello, entry) = Hello { before: Some("rok.chain.99999"), ..HELLO }.build(target, &mut store);
        let (chain, sum) = chain(target.arch, &mut store, 100_000);
        let ids: Vec<ArtifactId> = hello.iter().chain(&chain).copied().collect();
        let bytes = link(&[&store], &ids, &options(entry)).unwrap().0;
        let path = save(&dir, &format!("{:?}", target.arch), &bytes);
        if let Some(result) = run(&target, &path) {
            assert_eq!(result, (HELLO.message.to_vec(), i32::from(sum.wrapping_add(42))));
        }
    }
}

#[test]
fn other_targets_are_refused() {
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let (ids, entry) = HELLO.build(Target::AARCH64_MACOS, &mut store);
    assert!(matches!(link(&[&store], &ids, &options(entry)), Err(LinkError::Target(_))));
}

/// Times the 100,000 functions of the test above, linked by this writer for both processors and by the Mach-O
/// writer for arm64 macOS: `cargo test --release --test elf -- --ignored --nocapture`. See docs/link.md.
#[test]
#[ignore = "a measurement, run by hand"]
fn time_a_hundred_thousand_functions() {
    use std::time::Duration;
    let median = |mut all: Vec<Duration>| {
        all.sort();
        all[all.len() / 2]
    };
    for (name, target) in [("ELF, x86-64", X86_64_LINUX), ("ELF, arm64", AARCH64_LINUX), ("Mach-O, arm64", Target::AARCH64_MACOS)] {
        let mut store = Artifacts::new(target);
        let (hello, entry) = Hello { before: Some("rok.chain.99999"), ..HELLO }.build(target, &mut store);
        let (chain, _) = chain(target.arch, &mut store, 100_000);
        let ids: Vec<ArtifactId> = hello.iter().chain(&chain).copied().collect();
        for threads in [1, 4] {
            let options = Options { threads, ..options(entry) };
            let once = || {
                if target == Target::AARCH64_MACOS {
                    rok::link::Image::link(&[&store], &ids, &options).unwrap().1
                } else {
                    link(&[&store], &ids, &options).unwrap().1
                }
            };
            (0..5).for_each(|_| {
                once();
            });
            let times: Vec<_> = (0..50).map(|_| once()).collect();
            let part = |f: fn(&rok::link::Times) -> Duration| median(times.iter().map(f).collect());
            let all = |t: &rok::link::Times| t.names + t.layout + t.contents + t.relocations + t.signing + t.reading;
            println!(
                "{name}, {threads} threads: names {:?}, layout {:?}, contents {:?}, relocations {:?}, hashing {:?}, reading {:?}, all {:?}",
                part(|t| t.names),
                part(|t| t.layout),
                part(|t| t.contents),
                part(|t| t.relocations),
                part(|t| t.signing),
                part(|t| t.reading),
                part(all),
            );
        }
    }
}
