//! The functions the compiler adds to a release program on x86-64 Linux: those of `quick`'s arm64 runtime, under the
//! same names, saying the same and ending the same way. They are written in Cranelift's IR, as the arm64 ones are
//! with rok's own assembler, and call Linux itself: there is no C library. Two are bytes written here, as Cranelift
//! can make neither: the entry, which the system jumps to with no caller, and the system call. Each function holds
//! its own texts, so a program has only those it uses. See docs/cranelift.md.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::types::{I8, I64};
use cranelift_codegen::ir::{
    AbiParam, Block, ExtFuncData, ExternalName, Function, GlobalValueData, InstBuilder as _, MemFlagsData, Signature, StackSlotData,
    StackSlotKind, TrapCode, UserFuncName, Value,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::FunctionBuilder;

use super::{Cranelift, Error, external};
use crate::artifact::{Artifact, ArtifactId, ArtifactKind, Artifacts, Epilogue, Origin, Prologue, Reloc, RelocKind, SymbolId};
use crate::codegen::arm64::runtime::{Rt, Used, WRITE_FAILED};

/// The function `rok.rt.start` calls: it calls the program's `main` and ends the program.
pub const RUN: &str = "rok.rt.run";
/// A system call: the number, then up to six arguments. It gives what Linux does, a negative error number on failure.
pub const SYSCALL: &str = "rok.rt.syscall";

/// Linux's numbers of system calls on x86-64 (`arch/x86/entry/syscalls/syscall_64.tbl`).
const WRITE: i64 = 1;
const MMAP: i64 = 9;
const EXIT_GROUP: i64 = 231;
/// What a system call that a signal interrupted gives: `-EINTR`.
const INTERRUPTED: i64 = -4;
/// A system call failed if it gives from -4095 to -1.
const LEAST_ERROR: i64 = -4095;

const OUTPUT: i64 = 1;
const ERRORS: i64 = 2;

/// The entry. Linux jumps here with the stack pointer at the argument count, on 16 bytes, so `call` keeps it there as
/// the System V convention asks.
///
/// ```text
/// xor ebp, ebp        ; no frame before this one
/// push rbp            ; a return address of 0, as nothing called this
/// push rbp            ; and the caller's frame pointer, none
/// mov rbp, rsp        ; frame_at: 7
/// call rok.rt.run     ; never returns
/// ud2
/// ```
const START: [u8; 14] = [0x31, 0xed, 0x55, 0x55, 0x48, 0x89, 0xe5, 0xe8, 0, 0, 0, 0, 0x0f, 0x0b];
const START_FRAME: u32 = 7;
const START_CALL: u32 = 8;

/// `rok.rt.syscall`: the number in rdi, the arguments in rsi, rdx, rcx, r8, r9 and on the stack, as a System V call
/// has them; Linux takes them in rax, rdi, rsi, rdx, r10, r8 and r9. `syscall` changes rcx and r11, which a call may.
///
/// ```text
/// push rbp
/// mov rbp, rsp             ; frame_at: 4
/// mov rax, rdi
/// mov rdi, rsi
/// mov rsi, rdx
/// mov rdx, rcx
/// mov r10, r8
/// mov r8, r9
/// mov r9, [rbp + 16]       ; the seventh argument
/// syscall
/// pop rbp                  ; the epilogue: from 29, after it, to 30
/// ret
/// ```
const SYSCALL_CODE: [u8; 30] = [
    0x55, 0x48, 0x89, 0xe5, 0x48, 0x89, 0xf8, 0x48, 0x89, 0xf7, 0x48, 0x89, 0xd6, 0x48, 0x89, 0xca, 0x4d, 0x89, 0xc2, 0x4d, 0x89, 0xc8,
    0x4c, 0x8b, 0x4d, 0x10, 0x0f, 0x05, 0x5d, 0xc3,
];
const SYSCALL_FRAME: u32 = 4;
const SYSCALL_EPILOGUE: Epilogue = Epilogue { start: 29, end: 30 };

/// The record that `push rbp` and the return address make: the whole frame of both.
const RECORD: u32 = 16;

impl Cranelift {
    /// Adds the entry, `rok.rt.start`, for a program whose `main` this is, and those functions of the runtime that `used`
    /// names or that they call themselves. Link the ids after the program's, with `rok.rt.start` as the entry.
    ///
    /// `number`: `main` returns an i64, which the program exits with. If it isn't from 0 to 255, which is what an exit code
    /// can be, the program stops as at a failed check, at that node of `main`, as a dev build does. Without it, `main`
    /// returns nothing and the program exits with 0.
    #[expect(clippy::redundant_closure_for_method_calls, reason = "a method of `Make` names its lifetimes, and a body takes any")]
    pub fn runtime(&mut self, store: &mut Artifacts, main: SymbolId, number: Option<u32>, used: Used) -> Result<Vec<ArtifactId>, Error> {
        let mut ids = Vec::new();
        let run = store.intern(RUN, Origin::Rok)?;
        let start = store.intern(Rt::Start.name(), Origin::Rok)?;
        ids.push(store.push(Artifact {
            symbol: start,
            kind: ArtifactKind::Code,
            align: 16,
            bytes: &START,
            relocs: &[Reloc { offset: START_CALL, kind: RelocKind::Call, target: run, addend: 0 }],
            bindings: &[],
            source_map: &[],
            prologue: Some(Prologue { frame_at: START_FRAME, end: START_FRAME, saved: 0 }),
            epilogues: &[],
            frame_size: RECORD,
            calls_indirectly: false,
        })?);
        let (made, mut used) = self.made(store, run, used, &[], 0, |m, _| m.run(main, number))?;
        ids.extend(made);
        for rt in Rt::ALL {
            // What the ones before call is in `used` by now.
            if rt == Rt::Start || !used.has(rt) {
                continue;
            }
            let symbol = store.intern(rt.name(), Origin::Rok)?;
            let panic = |message: &'static str| move |m: &mut Make<'_, '_>, args: &[Value]| m.panic_with(message, args);
            let (made, more) = match rt {
                Rt::PrintI64 => self.made(store, symbol, used, &[I64], 0, |m, a| m.print_i64(a)),
                Rt::Print => self.made(store, symbol, used, &[I64, I64], 0, |m, a| m.print(a)),
                Rt::AllocArray => self.made(store, symbol, used, &[I64, I64], 1, |m, a| m.alloc_array(a)),
                Rt::PanicBounds => self.made(store, symbol, used, &[I64, I64], 0, panic("index out of bounds")),
                Rt::PanicOverflow => self.made(store, symbol, used, &[I64, I64], 0, panic("integer overflow")),
                Rt::PanicDivide => self.made(store, symbol, used, &[I64, I64], 0, panic("division by zero")),
                Rt::PanicDivideOverflow => self.made(store, symbol, used, &[I64, I64], 0, panic("smallest number divided by -1")),
                Rt::PanicShift => self.made(store, symbol, used, &[I64, I64], 0, panic("shift by too many bits")),
                Rt::PanicConvert => self.made(store, symbol, used, &[I64, I64], 0, panic("number doesn't fit the type it is converted to")),
                Rt::PanicMemory => self.made(store, symbol, used, &[I64, I64], 0, panic("no memory for an array this large")),
                Rt::Panic => self.made(store, symbol, used, &[I64, I64, I64, I64], 0, |m, a| m.panic(a)),
                Rt::WriteFailed => self.made(store, symbol, used, &[], 0, |m, _| m.write_failed()),
                Rt::WriteI64 => self.made(store, symbol, used, &[I64, I64, I64], 1, |m, a| m.write_i64(a)),
                Rt::Write => self.made(store, symbol, used, &[I64, I64, I64], 1, |m, a| m.write_all(a)),
                // Not reached: emit.rs refuses the function that calls it.
                Rt::Debug => Err(Error::Debug),
                Rt::Start => continue,
            }?;
            ids.extend(made);
            used = more;
        }
        let syscall = store.intern(SYSCALL, Origin::Rok)?;
        ids.push(store.push(Artifact {
            symbol: syscall,
            kind: ArtifactKind::Code,
            align: 16,
            bytes: &SYSCALL_CODE,
            relocs: &[],
            bindings: &[],
            source_map: &[],
            prologue: Some(Prologue { frame_at: SYSCALL_FRAME, end: SYSCALL_FRAME, saved: 0 }),
            epilogues: &[SYSCALL_EPILOGUE],
            frame_size: RECORD,
            calls_indirectly: false,
        })?);
        Ok(ids)
    }

    /// Makes one function of the runtime, with the parameters `params` and `results` of 64 bits, and gives its id, then
    /// those of its constants, and `used` with what it calls.
    fn made(
        &mut self,
        store: &mut Artifacts,
        symbol: SymbolId,
        used: Used,
        params: &[cranelift_codegen::ir::Type],
        results: usize,
        body: impl FnOnce(&mut Make<'_, '_>, &[Value]) -> Result<(), Error>,
    ) -> Result<(Vec<ArtifactId>, Used), Error> {
        let (call_conv, config) = (self.isa.default_call_conv(), self.isa.frontend_config());
        let mut sig = Signature::new(call_conv);
        sig.params.extend(params.iter().map(|&t| AbiParam::new(t)));
        sig.returns.extend((0..results).map(|_| AbiParam::new(I64)));
        let (mut names, mut constants) = (Vec::new(), Vec::new());
        self.ctx.clear();
        self.ctx.func = Function::with_name_signature(UserFuncName::user(1, u32::try_from(symbol.index()).unwrap_or(u32::MAX)), sig);
        {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.builder);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            b.seal_block(entry);
            let args = b.block_params(entry).to_vec();
            let mut m = Make { b, store, names: &mut names, constants: &mut constants, call_conv };
            body(&mut m, &args)?;
            m.b.seal_all_blocks();
            m.b.finalize(config);
        }
        let id = self.finish(store, symbol, &names)?;
        let calls = store.get(id).map_or_default(|a| a.calls().map(|s| store.name(s)).collect::<Vec<_>>());
        let more: Used = Rt::ALL.into_iter().filter(|rt| calls.contains(&rt.name())).collect();
        constants.insert(0, id);
        Ok((constants, used.and(more)))
    }
}

/// One function of the runtime, as it is made.
struct Make<'a, 'f> {
    b: FunctionBuilder<'f>,
    store: &'a mut Artifacts,
    /// The symbols of the function's external names, by index.
    names: &'a mut Vec<SymbolId>,
    /// Those of its constants, once each.
    constants: &'a mut Vec<ArtifactId>,
    call_conv: CallConv,
}

impl Make<'_, '_> {
    fn name_of(&mut self, symbol: SymbolId) -> ExternalName {
        let index = self.names.iter().position(|&s| s == symbol).unwrap_or_else(|| {
            self.names.push(symbol);
            self.names.len() - 1
        });
        ExternalName::User(self.b.func.declare_imported_user_function(external(index)))
    }

    fn int(&mut self, n: i64) -> Value {
        self.b.ins().iconst(I64, n)
    }

    /// Calls the function named `name` with arguments and results of 64 bits.
    fn call(&mut self, name: &str, args: &[Value], results: usize) -> Result<Vec<Value>, Error> {
        let symbol = self.store.intern(name, Origin::Rok)?;
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend(args.iter().map(|_| AbiParam::new(I64)));
        sig.returns.extend((0..results).map(|_| AbiParam::new(I64)));
        let name = self.name_of(symbol);
        let signature = self.b.import_signature(sig);
        let f = self.b.import_function(ExtFuncData { name, signature, colocated: true, patchable: false });
        let call = self.b.ins().call(f, args);
        Ok(self.b.inst_results(call).to_vec())
    }

    /// The system call `n`, with up to six arguments: the others are 0.
    fn syscall(&mut self, n: i64, args: &[Value]) -> Result<Value, Error> {
        let mut all = vec![self.int(n)];
        all.extend_from_slice(args);
        while all.len() < 7 {
            all.push(self.int(0));
        }
        Ok(self.call(SYSCALL, &all, 1)?[0])
    }

    /// Ends the program with the exit code in `code`.
    fn exit(&mut self, code: Value) -> Result<(), Error> {
        self.syscall(EXIT_GROUP, &[code])?;
        self.b.ins().trap(TrapCode::unwrap_user(1));
        Ok(())
    }

    /// The address of constant bytes.
    fn data(&mut self, bytes: &[u8], align: u32) -> Result<Value, Error> {
        let (symbol, id) = self.store.constant(bytes, align)?;
        if !self.constants.contains(&id) {
            self.constants.push(id);
        }
        let name = self.name_of(symbol);
        let gv = self.b.func.create_global_value(GlobalValueData::Symbol { name, offset: 0.into(), colocated: true, tls: false });
        Ok(self.b.ins().symbol_value(I64, gv))
    }

    /// A text's address and length.
    fn text(&mut self, text: &str) -> Result<(Value, Value), Error> {
        let at = self.data(text.as_bytes(), 1)?;
        let len = self.int(i64::try_from(text.len()).unwrap_or(0));
        Ok((at, len))
    }

    /// Writes `text` to `file`, and gives what `write` does.
    fn say(&mut self, file: i64, text: &str) -> Result<Value, Error> {
        let (at, len) = self.text(text)?;
        let file = self.int(file);
        Ok(self.call(Rt::Write.name(), &[file, at, len], 1)?[0])
    }

    /// Goes on in `then` if `cond` is not 0, else in `other`.
    fn branch(&mut self, cond: Value, then: Block, other: Block) {
        self.b.ins().brif(cond, then, &[], other, &[]);
        self.b.switch_to_block(then);
    }

    /// Goes on in a new block, which `failed` is taken to if `result` isn't 0.
    fn unless_failed(&mut self, result: Value, failed: Block) {
        let next = self.b.create_block();
        self.b.ins().brif(result, failed, &[], next, &[]);
        self.b.switch_to_block(next);
    }

    /// `rok.rt.run`: calls `main` and exits with 0, or with the number it gives.
    fn run(&mut self, main: SymbolId, number: Option<u32>) -> Result<(), Error> {
        let mut sig = Signature::new(self.call_conv);
        if number.is_some() {
            sig.returns.push(AbiParam::new(I64));
        }
        let name = self.name_of(main);
        let signature = self.b.import_signature(sig);
        let f = self.b.import_function(ExtFuncData { name, signature, colocated: true, patchable: false });
        let call = self.b.ins().call(f, &[]);
        let Some(node) = number else {
            let zero = self.int(0);
            return self.exit(zero);
        };
        let code = self.b.inst_results(call)[0];
        let (wrong, right) = (self.b.create_block(), self.b.create_block());
        // Less than 0 is a large number here.
        let no_code = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, code, 256);
        self.branch(no_code, wrong, right);
        let (message, len) = self.text("`main` returned a number that is no exit code (0 to 255)")?;
        // Its name as a failed check in it gives it: a length in four bytes, and the text.
        let text = self.store.name(main).as_bytes().to_vec();
        let mut bytes = u32::try_from(text.len()).unwrap_or(u32::MAX).to_le_bytes().to_vec();
        bytes.extend_from_slice(&text);
        let name = self.data(&bytes, 4)?;
        let node = self.int(node.into());
        self.call(Rt::Panic.name(), &[message, len, name, node], 0)?;
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(right);
        self.exit(code)
    }

    /// `rok.rt.write`: file, bytes and their number. Writes until all are out and gives 0, or 1 if that fails. A write
    /// that a signal interrupted is tried again, and one of a part goes on with the rest. One of nothing counts as a
    /// failure, as it could go on for ever.
    fn write_all(&mut self, args: &[Value]) -> Result<(), Error> {
        let &[file, at, left] = args else { return Err(Error::Cranelift("`write` takes three arguments".into())) };
        let (again, more, done, failed) = (self.b.create_block(), self.b.create_block(), self.b.create_block(), self.b.create_block());
        let (at_now, left_now) = (self.b.append_block_param(again, I64), self.b.append_block_param(again, I64));
        self.b.ins().jump(again, &[at.into(), left.into()]);
        self.b.switch_to_block(again);
        self.b.ins().brif(left_now, more, &[], done, &[]);
        self.b.switch_to_block(more);
        let wrote = self.syscall(WRITE, &[file, at_now, left_now])?;
        let interrupted = self.b.ins().icmp_imm_s(IntCC::Equal, wrote, INTERRUPTED);
        let on = self.b.create_block();
        self.b.ins().brif(interrupted, again, &[at_now.into(), left_now.into()], on, &[]);
        self.b.switch_to_block(on);
        let nothing = self.b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, wrote, 0);
        let next = self.b.create_block();
        self.b.ins().brif(nothing, failed, &[], next, &[]);
        self.b.switch_to_block(next);
        let at_next = self.b.ins().iadd(at_now, wrote);
        let left_next = self.b.ins().isub(left_now, wrote);
        self.b.ins().jump(again, &[at_next.into(), left_next.into()]);
        self.b.switch_to_block(failed);
        let one = self.int(1);
        self.b.ins().return_(&[one]);
        self.b.switch_to_block(done);
        let zero = self.int(0);
        self.b.ins().return_(&[zero]);
        Ok(())
    }

    /// `rok.rt.write_i64`: file, a signed number, and a character to write after it. Gives what `write` does.
    fn write_i64(&mut self, args: &[Value]) -> Result<(), Error> {
        let &[file, n, after] = args else { return Err(Error::Cranelift("`write_i64` takes three arguments".into())) };
        // A number has at most twenty characters, and one follows.
        let slot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 32, 4));
        let end = self.b.ins().stack_addr(I64, slot, 32);
        let flags = MemFlagsData::trusted();
        let at = self.b.ins().iadd_imm_s(end, -1);
        self.b.ins().istore8(flags, after, at, 0);
        // The least number has no positive one of its own type: as an unsigned one it is right.
        let negative = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, n, 0);
        let minus = self.b.ins().ineg(n);
        let rest = self.b.ins().select(negative, minus, n);
        let digit = self.b.create_block();
        let (at_now, rest_now) = (self.b.append_block_param(digit, I64), self.b.append_block_param(digit, I64));
        self.b.ins().jump(digit, &[at.into(), rest.into()]);
        self.b.switch_to_block(digit);
        let next = self.b.ins().udiv_imm_u(rest_now, 10);
        let tens = self.b.ins().imul_imm_s(next, 10);
        let value = self.b.ins().isub(rest_now, tens);
        let character = self.b.ins().iadd_imm_s(value, i64::from(b'0'));
        let at_digit = self.b.ins().iadd_imm_s(at_now, -1);
        self.b.ins().istore8(flags, character, at_digit, 0);
        let (sign, write) = (self.b.create_block(), self.b.create_block());
        let at_written = self.b.append_block_param(write, I64);
        let more = self.b.create_block();
        self.b.ins().brif(next, more, &[], sign, &[]);
        self.b.switch_to_block(more);
        self.b.ins().jump(digit, &[at_digit.into(), next.into()]);
        self.b.switch_to_block(sign);
        let with_minus = self.b.create_block();
        self.b.ins().brif(negative, with_minus, &[], write, &[at_digit.into()]);
        self.b.switch_to_block(with_minus);
        let at_minus = self.b.ins().iadd_imm_s(at_digit, -1);
        let minus_sign = self.b.ins().iconst(I8, i64::from(b'-'));
        self.b.ins().store(flags, minus_sign, at_minus, 0);
        self.b.ins().jump(write, &[at_minus.into()]);
        self.b.switch_to_block(write);
        let len = self.b.ins().isub(end, at_written);
        let result = self.call(Rt::Write.name(), &[file, at_written, len], 1)?;
        self.b.ins().return_(&result);
        Ok(())
    }

    /// `rok.rt.print`: a string's address and length. Writes it and a newline to the output.
    fn print(&mut self, args: &[Value]) -> Result<(), Error> {
        let &[at, len] = args else { return Err(Error::Cranelift("`print` takes two arguments".into())) };
        let failed = self.b.create_block();
        let output = self.int(OUTPUT);
        let wrote = self.call(Rt::Write.name(), &[output, at, len], 1)?[0];
        self.unless_failed(wrote, failed);
        let wrote = self.say(OUTPUT, "\n")?;
        self.unless_failed(wrote, failed);
        self.b.ins().return_(&[]);
        self.b.switch_to_block(failed);
        self.call(Rt::WriteFailed.name(), &[], 0)?;
        self.b.ins().trap(TrapCode::unwrap_user(1));
        Ok(())
    }

    /// `rok.rt.print_i64`: writes a number in decimal and a newline to the output.
    fn print_i64(&mut self, args: &[Value]) -> Result<(), Error> {
        let &[n] = args else { return Err(Error::Cranelift("`print_i64` takes one argument".into())) };
        let failed = self.b.create_block();
        let (output, newline) = (self.int(OUTPUT), self.int(i64::from(b'\n')));
        let wrote = self.call(Rt::WriteI64.name(), &[output, n, newline], 1)?[0];
        self.unless_failed(wrote, failed);
        self.b.ins().return_(&[]);
        self.b.switch_to_block(failed);
        self.call(Rt::WriteFailed.name(), &[], 0)?;
        self.b.ins().trap(TrapCode::unwrap_user(1));
        Ok(())
    }

    /// `rok.rt.write_failed`: says on the error output that the output can't be written, and exits with `WRITE_FAILED`.
    fn write_failed(&mut self) -> Result<(), Error> {
        self.say(ERRORS, "error: the program's output can't be written\n")?;
        let code = self.int(WRITE_FAILED.into());
        self.exit(code)
    }

    /// `rok.rt.alloc_array`: how many elements, and the bytes of each. Gives the address of that much memory, all
    /// zeros, on pages of its own that are never given back. Or 0, if the size is over 64 bits or the system refuses it.
    fn alloc_array(&mut self, args: &[Value]) -> Result<(), Error> {
        /// `PROT_READ | PROT_WRITE`, and `MAP_PRIVATE | MAP_ANONYMOUS` as Linux numbers them.
        const READ_WRITE: i64 = 3;
        const PRIVATE_ANONYMOUS: i64 = 0x22;
        let &[count, size] = args else { return Err(Error::Cranelift("`alloc_array` takes two arguments".into())) };
        let (none, fits) = (self.b.create_block(), self.b.create_block());
        let high = self.b.ins().umulhi(count, size);
        self.b.ins().brif(high, none, &[], fits, &[]);
        self.b.switch_to_block(fits);
        let len = self.b.ins().imul(count, size);
        // An empty array has an address too, and `mmap` refuses 0 bytes.
        let empty = self.b.ins().icmp_imm_s(IntCC::Equal, len, 0);
        let one = self.int(1);
        let len = self.b.ins().select(empty, one, len);
        let (zero, protection, flags, no_file) = (self.int(0), self.int(READ_WRITE), self.int(PRIVATE_ANONYMOUS), self.int(-1));
        let at = self.syscall(MMAP, &[zero, len, protection, flags, no_file, zero])?;
        let failed = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, at, LEAST_ERROR);
        let given = self.b.ins().select(failed, zero, at);
        self.b.ins().return_(&[given]);
        self.b.switch_to_block(none);
        let zero = self.int(0);
        self.b.ins().return_(&[zero]);
        Ok(())
    }

    /// `rok.rt.panic.*`: a definition's name and a node, as `panic` takes them after its message.
    fn panic_with(&mut self, message: &str, args: &[Value]) -> Result<(), Error> {
        let &[name, node] = args else { return Err(Error::Cranelift("a panic takes two arguments".into())) };
        let (at, len) = self.text(message)?;
        self.call(Rt::Panic.name(), &[at, len, name, node], 0)?;
        self.b.ins().trap(TrapCode::unwrap_user(1));
        Ok(())
    }

    /// `rok.rt.panic`: a message's address and length, the name of the definition it happened in (a length in 4 bytes and
    /// the text), and the place in its source, as a node of its tree. Writes `panic: MESSAGE at node N of NAME` to the
    /// error output and stops by `SIGTRAP`, as `brk` does on arm64. A write that fails changes nothing: the program
    /// ends anyway.
    fn panic(&mut self, args: &[Value]) -> Result<(), Error> {
        let &[message, len, name, node] = args else { return Err(Error::Cranelift("`panic` takes four arguments".into())) };
        let errors = self.int(ERRORS);
        self.say(ERRORS, "panic: ")?;
        self.call(Rt::Write.name(), &[errors, message, len], 1)?;
        self.say(ERRORS, " at node ")?;
        let space = self.int(i64::from(b' '));
        self.call(Rt::WriteI64.name(), &[errors, node, space], 1)?;
        self.say(ERRORS, "of ")?;
        let name_len = self.b.ins().uload32(MemFlagsData::trusted(), name, 0);
        let text = self.b.ins().iadd_imm_s(name, 4);
        self.call(Rt::Write.name(), &[errors, text, name_len], 1)?;
        self.say(ERRORS, "\n")?;
        self.b.ins().debugtrap();
        self.b.ins().trap(TrapCode::unwrap_user(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::cranelift::X86_64_LINUX;

    #[test]
    fn only_what_is_used_is_made_and_the_rest_comes_with_it() {
        let mut store = Artifacts::new(X86_64_LINUX);
        let mut back = Cranelift::new(&store).unwrap();
        let main = store.intern("main", Origin::Rok).unwrap();
        let ids = back.runtime(&mut store, main, None, Used::default()).unwrap();
        let names = |store: &Artifacts, ids: &[ArtifactId]| {
            let code = ids.iter().map(|&id| store.get(id).unwrap()).filter(|a| a.kind == ArtifactKind::Code);
            code.map(|a| store.name(a.symbol).to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(&store, &ids), ["rok.rt.start", RUN, SYSCALL]);

        let mut store = Artifacts::new(X86_64_LINUX);
        let main = store.intern("main", Origin::Rok).unwrap();
        let used = [Rt::PrintI64, Rt::PanicBounds].into_iter().collect();
        let ids = back.runtime(&mut store, main, Some(3), used).unwrap();
        let made = names(&store, &ids);
        let expected = ["rok.rt.start", RUN, "rok.rt.print_i64", "rok.rt.panic.bounds", "rok.rt.panic", "rok.rt.write_failed"];
        assert_eq!(made[..6], expected);
        assert_eq!(made[6..], ["rok.rt.write_i64", "rok.rt.write", SYSCALL]);
        // Every call is to something made.
        for &id in &ids {
            let a = store.get(id).unwrap();
            assert!(a.calls().all(|s| made.contains(&store.name(s).to_string()) || s == main), "{}", store.name(a.symbol));
        }
    }

    #[test]
    fn the_stubs_have_the_frames_they_say() {
        // The bytes before `frame_at` are `push rbp` and `mov rbp, rsp`, and the epilogue is `pop rbp; ret`.
        assert_eq!(START[START_FRAME as usize - 4..START_FRAME as usize], [0x55, 0x48, 0x89, 0xe5]);
        assert_eq!(START[START_CALL as usize - 1], 0xe8);
        assert_eq!(SYSCALL_CODE[..SYSCALL_FRAME as usize], [0x55, 0x48, 0x89, 0xe5]);
        assert_eq!(SYSCALL_CODE[SYSCALL_EPILOGUE.start as usize - 1..], [0x5d, 0xc3]);
        assert_eq!(SYSCALL_EPILOGUE.end as usize, SYSCALL_CODE.len());
    }
}
