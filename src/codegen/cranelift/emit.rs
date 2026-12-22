//! The walk over one body: once, forward, as docs/mir.md says a back end walks it. Cranelift makes a variable of each
//! local that is a value, and its SSA form is found by the frontend. Regions become blocks as they open:
//!
//! - `if` branches to its first region, and to its `else` or the block after it;
//! - `loop` jumps to a block of its own, which its end and `continue` jump back to, and `break` leaves for the block after;
//! - a call of a function with exits switches on which way it left, to a block for each `on_exit` and one after them.
//!
//! After a jump or a return, what follows until its region ends is never reached. It goes to a block that nothing
//! jumps to, and Cranelift leaves it out.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::types::{I32, I64};
use cranelift_codegen::ir::{
    AbiParam, Block, ExtFuncData, ExternalName, FuncRef, Function, GlobalValue, GlobalValueData, InstBuilder as _, MemFlagsData, Signature,
    SourceLoc, StackSlotData, StackSlotKind, TrapCode, Value,
};
use cranelift_codegen::isa::{CallConv, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};

use super::shape::{self, Abi, Shape};
use super::{Error, external};
use crate::artifact::{ArtifactId, Artifacts, Origin, SymbolId};
use crate::check::{Ty, TypeKind};
use crate::codegen::arm64::runtime::Rt;
use crate::codegen::quick::Symbols;
use crate::mir::{ArgsId, Body, Builtin, CalleeId, InstId, Layouts, LocalId, Op, Operand, Use, is_value};
use crate::query::DefId;

/// A value, in its registers.
#[derive(Clone, Copy, Debug)]
pub(super) enum Words {
    One(Value),
    Two(Value, Value),
}

impl Words {
    pub(super) fn first(self) -> Value {
        match self {
            Words::One(v) | Words::Two(v, _) => v,
        }
    }

    fn all(self) -> impl Iterator<Item = Value> {
        let (a, b) = match self {
            Words::One(a) => (a, None),
            Words::Two(a, b) => (a, Some(b)),
        };
        std::iter::once(a).chain(b)
    }

    fn of(values: &[Value]) -> Option<Words> {
        match *values {
            [a] => Some(Words::One(a)),
            [a, b] => Some(Words::Two(a, b)),
            _ => None,
        }
    }
}

/// What an operation gave.
#[derive(Clone, Copy, Debug)]
enum Given {
    Nothing,
    Words(Words),
    /// The result of a call that may leave by an exit, written to memory: it is read where it is used, which is after
    /// the call has returned.
    At(Value, Ty),
}

/// Where a local is, from its `live` on.
#[derive(Clone, Copy, Debug)]
pub(super) enum Home {
    None,
    /// In variables, one for each word.
    Vars(Variable, Option<Variable>),
    /// In memory, at this address.
    Memory(Value),
}

/// A region that is open.
#[derive(Clone, Copy, Debug)]
enum Region {
    If { other: Option<Block>, after: Block },
    Loop { head: Block, after: Block },
    OnExit,
}

/// A call that may leave by an exit, whose `on_exit` regions come next.
#[derive(Clone, Debug)]
struct Pending {
    /// A block for each exit, and where what it carries is.
    exits: Vec<(Block, Option<Value>)>,
    /// Where the call goes on when it returns.
    after: Block,
    /// A result in memory that is copied to its local there: to, from, and its type.
    copy: Option<(Value, Value, Ty)>,
}

/// A failed check: the runtime's function that says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Fail {
    Divide,
    /// The smallest number divided by -1.
    DivideOverflow,
    Bounds,
    Convert,
    Memory,
}

impl Fail {
    fn rt(self) -> Rt {
        match self {
            Fail::Divide => Rt::PanicDivide,
            Fail::DivideOverflow => Rt::PanicDivideOverflow,
            Fail::Bounds => Rt::PanicBounds,
            Fail::Convert => Rt::PanicConvert,
            Fail::Memory => Rt::PanicMemory,
        }
    }
}

pub(super) struct Emit<'e, 'f, 's> {
    pub(super) b: FunctionBuilder<'f>,
    pub(super) body: &'e Body,
    pub(super) layouts: &'e Layouts,
    store: &'e mut Artifacts,
    symbols: &'e mut (dyn FnMut(&mut Artifacts, DefId) -> Result<SymbolId, crate::artifact::ArtifactError> + 's),
    call_conv: CallConv,
    own: SymbolId,
    names: &'e mut Vec<SymbolId>,
    funcs: HashMap<SymbolId, FuncRef>,
    data: HashMap<SymbolId, GlobalValue>,
    /// What each operation gave, by `InstId`.
    given: Vec<Given>,
    pub(super) homes: Vec<Home>,
    regions: Vec<Region>,
    loops: HashMap<InstId, (Block, Block)>,
    pending: Vec<Pending>,
    /// The convention of this function, and where its hidden pointers are.
    abi: Abi,
    hidden: Vec<Value>,
    /// The blocks that stop the program, by kind and node: places on one node share theirs.
    fails: HashMap<(Fail, u32), Block>,
    node: u32,
    /// Where the definition's name is, for the messages of failed checks.
    name: Option<GlobalValue>,
    /// The constants it refers to, in the order it first does, and as a set.
    constants: Vec<ArtifactId>,
    known: HashSet<ArtifactId>,
    pub(super) error: Option<Error>,
}

impl<'e, 'f, 's> Emit<'e, 'f, 's> {
    #[expect(clippy::too_many_arguments, reason = "what one function's code is made from")]
    pub(super) fn run(
        func: &'f mut Function,
        ctx: &'f mut FunctionBuilderContext,
        isa: &dyn TargetIsa,
        store: &'e mut Artifacts,
        symbols: Symbols<'s>,
        body: &'e Body,
        layouts: &'e Layouts,
        own: SymbolId,
        names: &'e mut Vec<SymbolId>,
    ) -> Result<Vec<ArtifactId>, Error>
    where
        's: 'e,
    {
        let call_conv = isa.default_call_conv();
        let params = body.locals.get(..body.params as usize).unwrap_or_default().iter().map(|l| l.ty).collect::<Vec<_>>();
        let exits = body.ty_list(body.exits).unwrap_or_default();
        let (sig, abi) = shape::signature(&body.types, call_conv, &params, body.ret, exits);
        func.signature = sig;
        let mut e = Emit {
            b: FunctionBuilder::new(func, ctx),
            body,
            layouts,
            store,
            symbols,
            call_conv,
            own,
            names,
            funcs: HashMap::new(),
            data: HashMap::new(),
            given: vec![Given::Nothing; body.insts.len()],
            homes: vec![Home::None; body.locals.len()],
            regions: Vec::new(),
            loops: HashMap::new(),
            pending: Vec::new(),
            abi,
            hidden: Vec::new(),
            fails: HashMap::new(),
            node: 0,
            name: None,
            constants: Vec::new(),
            known: HashSet::new(),
            error: None,
        };
        e.enter();
        for (at, inst) in body.insts.iter().enumerate() {
            e.node = inst.node.0;
            e.b.set_srcloc(SourceLoc::new(inst.node.0));
            e.op(InstId(u32::try_from(at).unwrap_or(u32::MAX)), inst.op);
            if let Some(err) = e.error.take() {
                return Err(err);
            }
        }
        // The last operation leaves, so this is never reached.
        e.b.ins().trap(TrapCode::unwrap_user(1));
        e.b.seal_all_blocks();
        e.b.finalize(isa.frontend_config());
        Ok(e.constants)
    }

    pub(super) fn fail(&mut self, e: Error) {
        self.error.get_or_insert(e);
    }

    /// The entry: the parameters go home.
    fn enter(&mut self) {
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        self.b.seal_block(entry);
        let args = self.b.block_params(entry).to_vec();
        self.hidden.clone_from(&args);
        let mut at = self.abi.first_param;
        for l in 0..self.body.params as usize {
            let local = LocalId(u32::try_from(l).unwrap_or(u32::MAX));
            let ty = self.local_ty(local);
            match self.shape(ty) {
                Shape::Memory => {
                    self.homes[l] = Home::Memory(args[at]);
                    at += 1;
                }
                s => {
                    let n = shape::words(s).len();
                    let words = Words::of(&args[at..at + n]).unwrap_or(Words::One(args[at]));
                    at += n;
                    self.live(local);
                    self.set_words(local, words);
                }
            }
        }
    }

    fn op(&mut self, id: InstId, op: Op) {
        match op {
            Op::Live(l) => self.live(l),
            Op::Dead(_) => {}
            Op::Set { to, value } => self.set(to, value),
            Op::Load { ty, from } => {
                let w = self.load(from, ty);
                self.give(id, w);
            }
            Op::Store { to, value } => self.store_to(to, value),
            Op::Copy { to, from } => self.copy(to, from),
            Op::Make { to, parts } => self.make(to, parts),
            Op::Fill { to, value } => self.fill(to, value),
            Op::Ref { ty, place } => {
                let w = self.reference(ty, place);
                self.give(id, w);
            }
            Op::Coerce { ty, value } => {
                let w = self.coerce(ty, value);
                self.give(id, w);
            }
            Op::Len { of } => {
                let w = self.words(of);
                let len = match w {
                    Words::Two(_, len) => len,
                    Words::One(_) => self.b.ins().iconst(I64, 0),
                };
                self.give(id, Words::One(len));
            }
            Op::Bounds { index, len } => {
                let w = self.bounds(index, len);
                self.give(id, w);
            }
            Op::Binary { op, overflow, ty, left, right } => {
                let w = self.binary(op, overflow, ty, left, right);
                self.give(id, w);
            }
            Op::Compare { op, ty, left, right } => {
                let w = self.compare(op, ty, left, right);
                self.give(id, w);
            }
            Op::Neg { of, .. } => {
                let v = self.words(of).first();
                let w = Words::One(self.b.ins().ineg(v));
                self.give(id, w);
            }
            Op::Not { ty, of } => {
                let v = self.words(of).first();
                let w = if ty == Ty::BOOL { self.b.ins().bxor_imm_s(v, 1) } else { self.b.ins().bnot(v) };
                self.give(id, Words::One(w));
            }
            Op::Convert { fit, ty, of } => {
                let w = self.convert(fit, ty, of);
                self.give(id, w);
            }
            Op::Call { callee, args } => self.call(id, callee, args, None),
            Op::CallInto { callee, args, to } => self.call(id, callee, args, Some(to)),
            Op::CallBuiltin { which, ty, args } => self.builtin(id, which, ty, args),
            Op::Discard { value } => {
                if let Use::Value(v) = value.get() {
                    self.given[v.index()] = Given::Nothing;
                }
            }
            _ => self.control(id, op),
        }
    }

    // Types.

    pub(super) fn shape(&self, ty: Ty) -> Shape {
        shape::shape(&self.body.types, ty)
    }

    pub(super) fn local_ty(&self, l: LocalId) -> Ty {
        self.body.locals.get(l.index()).map_or(Ty::ERROR, |l| l.ty)
    }

    pub(super) fn ty_of(&self, o: Operand) -> Ty {
        self.body.operand_ty(o).unwrap_or(Ty::ERROR)
    }

    /// A type's size and alignment.
    pub(super) fn layout(&mut self, ty: Ty) -> (u64, u64) {
        if let Some(l) = self.layouts.of(self.body, ty) {
            (l.size, l.align)
        } else {
            self.fail(Error::TooLarge);
            (0, 1)
        }
    }

    /// A new place in the frame for a value of `ty`, and its address.
    pub(super) fn slot(&mut self, ty: Ty) -> Value {
        let (size, align) = self.layout(ty);
        let Ok(size) = u32::try_from(size) else {
            self.fail(Error::FrameTooLarge);
            return self.b.ins().iconst(I64, 0);
        };
        let shift = u8::try_from(align.max(1).trailing_zeros()).unwrap_or(0);
        let slot = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, shift));
        self.b.ins().stack_addr(I64, slot, 0)
    }

    // Values and locals.

    fn give(&mut self, id: InstId, w: Words) {
        self.given[id.index()] = Given::Words(w);
    }

    /// An operand that is a value, in its registers.
    pub(super) fn words(&mut self, o: Operand) -> Words {
        match o.get() {
            Use::Value(id) => match std::mem::replace(&mut self.given[id.index()], Given::Nothing) {
                Given::Words(w) => w,
                Given::At(at, ty) => self.read(at, 0, ty),
                Given::Nothing => self.missing(),
            },
            Use::Copy(l) | Use::Move(l) => self.get_local(l),
            Use::Const(c) => self.constant(c.index()),
        }
    }

    fn missing(&mut self) -> Words {
        self.fail(Error::Unsupported("a value that nothing gave"));
        Words::One(self.b.ins().iconst(I64, 0))
    }

    fn constant(&mut self, c: usize) -> Words {
        let Some(k) = self.body.consts.get(c).copied() else { return self.missing() };
        match self.shape(k.ty) {
            Shape::One(t) => Words::One(self.b.ins().iconst(t, k.bits.cast_signed())),
            Shape::Two if k.ty == Ty::STR || matches!(self.body.types.kind(k.ty), TypeKind::Str) => {
                let text = usize::try_from(k.bits).ok().and_then(|i| self.body.strings.get(i)).map(|s| s.as_bytes().to_vec());
                let Some(text) = text else { return self.missing() };
                let len = self.b.ins().iconst(I64, i64::try_from(text.len()).unwrap_or(0));
                let at = match self.store.constant(&text, 1) {
                    Ok((symbol, id)) => {
                        self.refers_to(id);
                        self.address_of(symbol)
                    }
                    Err(e) => {
                        self.fail(e.into());
                        self.b.ins().iconst(I64, 0)
                    }
                };
                Words::Two(at, len)
            }
            _ => {
                self.fail(Error::Unsupported("a constant of this type"));
                Words::One(self.b.ins().iconst(I64, 0))
            }
        }
    }

    fn refers_to(&mut self, constant: ArtifactId) {
        if self.known.insert(constant) {
            self.constants.push(constant);
        }
    }

    /// The address of a symbol of data.
    fn address_of(&mut self, symbol: SymbolId) -> Value {
        let gv = if let Some(&gv) = self.data.get(&symbol) {
            gv
        } else {
            let name = self.name_of(symbol);
            let gv = self.b.func.create_global_value(GlobalValueData::Symbol { name, offset: 0.into(), colocated: true, tls: false });
            self.data.insert(symbol, gv);
            gv
        };
        self.b.ins().symbol_value(I64, gv)
    }

    /// The external name of a symbol: its index in the function's list.
    fn name_of(&mut self, symbol: SymbolId) -> ExternalName {
        let index = self.names.iter().position(|&s| s == symbol).unwrap_or_else(|| {
            self.names.push(symbol);
            self.names.len() - 1
        });
        let name = self.b.func.declare_imported_user_function(external(index));
        ExternalName::User(name)
    }

    fn func(&mut self, symbol: SymbolId, sig: Signature) -> FuncRef {
        if let Some(&f) = self.funcs.get(&symbol) {
            return f;
        }
        let name = self.name_of(symbol);
        let signature = self.b.import_signature(sig);
        let f = self.b.import_function(ExtFuncData { name, signature, colocated: true, patchable: false });
        self.funcs.insert(symbol, f);
        f
    }

    fn live(&mut self, l: LocalId) {
        let Some(local) = self.body.locals.get(l.index()).copied() else { return };
        let home = match self.shape(local.ty) {
            Shape::One(t) if !local.addressed => match self.homes[l.index()] {
                h @ Home::Vars(..) => h,
                _ => Home::Vars(self.b.declare_var(t), None),
            },
            Shape::Two if !local.addressed => match self.homes[l.index()] {
                h @ Home::Vars(..) => h,
                _ => Home::Vars(self.b.declare_var(I64), Some(self.b.declare_var(I64))),
            },
            _ => Home::Memory(self.slot(local.ty)),
        };
        self.homes[l.index()] = home;
    }

    fn get_local(&mut self, l: LocalId) -> Words {
        match self.homes[l.index()] {
            Home::Vars(a, None) => Words::One(self.b.use_var(a)),
            Home::Vars(a, Some(b)) => Words::Two(self.b.use_var(a), self.b.use_var(b)),
            Home::Memory(at) => {
                let ty = self.local_ty(l);
                self.read(at, 0, ty)
            }
            Home::None => self.missing(),
        }
    }

    /// Writes a value to the whole of a local.
    pub(super) fn set_words(&mut self, local: LocalId, w: Words) {
        match (self.homes[local.index()], w) {
            (Home::Vars(var, None), Words::One(v)) => self.b.def_var(var, v),
            (Home::Vars(first, Some(second)), Words::Two(address, len)) => {
                self.b.def_var(first, address);
                self.b.def_var(second, len);
            }
            (Home::Memory(at), w) => self.write(at, 0, w),
            _ => self.fail(Error::Unsupported("a value of another shape than its local")),
        }
    }

    /// The address of what a local holds, for one in memory.
    pub(super) fn home_address(&mut self, l: LocalId) -> Value {
        if let Home::Memory(at) = self.homes[l.index()] {
            at
        } else {
            self.fail(Error::Unsupported("a local in registers where its address is needed"));
            self.b.ins().iconst(I64, 0)
        }
    }

    /// The address of an operand that is no value: a local in memory.
    pub(super) fn operand_address(&mut self, o: Operand) -> Value {
        match o.get() {
            Use::Copy(l) | Use::Move(l) => self.home_address(l),
            _ => {
                self.fail(Error::Unsupported("an operand in memory that is no local"));
                self.b.ins().iconst(I64, 0)
            }
        }
    }

    fn set(&mut self, to: LocalId, value: Operand) {
        let ty = self.local_ty(to);
        if self.shape(ty) == Shape::Memory {
            let from = self.operand_address(value);
            let at = self.home_address(to);
            self.copy_bytes(at, 0, from, 0, ty);
        } else {
            let w = self.words(value);
            self.set_words(to, w);
        }
    }

    /// Reads a value of `ty` from memory.
    pub(super) fn read(&mut self, at: Value, offset: i32, ty: Ty) -> Words {
        let flags = MemFlagsData::trusted();
        match self.shape(ty) {
            Shape::One(t) => Words::One(self.b.ins().load(t, flags, at, offset)),
            Shape::Two => {
                let a = self.b.ins().load(I64, flags, at, offset);
                let b = self.b.ins().load(I64, flags, at, offset.wrapping_add(8));
                Words::Two(a, b)
            }
            Shape::Memory => self.missing(),
        }
    }

    pub(super) fn write(&mut self, at: Value, offset: i32, w: Words) {
        let flags = MemFlagsData::trusted();
        for (i, v) in w.all().enumerate() {
            self.b.ins().store(flags, v, at, offset.wrapping_add(8 * i32::try_from(i).unwrap_or(0)));
        }
    }

    // Calls.

    /// The arguments for the parameters, after the hidden ones.
    fn arguments(&mut self, params: &[Ty], args: &[Operand], out: &mut Vec<Value>) {
        for (&ty, &a) in params.iter().zip(args) {
            if self.shape(ty) == Shape::Memory {
                // The callee may change it, so it gets a copy.
                let from = self.operand_address(a);
                let copy = self.slot(ty);
                self.copy_bytes(copy, 0, from, 0, ty);
                out.push(copy);
            } else {
                let w = self.words(a);
                out.extend(w.all());
            }
        }
    }

    fn call(&mut self, id: InstId, callee: CalleeId, args: ArgsId, into: Option<LocalId>) {
        let Some(it) = self.body.callees.get(callee.index()).copied() else { return self.fail(Error::Unsupported("an unknown callee")) };
        let Some(def) = it.def() else { return self.fail(Error::Unsupported("calls of a function that is given types")) };
        if into.is_some() && is_value(&self.body.types, it.ret) {
            // Only what was a type parameter is returned so.
            return self.fail(Error::Unsupported("a call whose value goes to a local by itself"));
        }
        let params = self.body.ty_list(it.params).unwrap_or_default();
        let exits = self.body.ty_list(it.exits).unwrap_or_default();
        let given = self.body.args(args, params.len()).unwrap_or_default();
        let (sig, abi) = shape::signature(&self.body.types, self.call_conv, params, it.ret, exits);
        let symbol = match (self.symbols)(self.store, def) {
            Ok(s) => s,
            Err(e) => return self.fail(e.into()),
        };
        let f = self.func(symbol, sig);

        let mut values = Vec::new();
        let mut copy = None;
        let mut result_at = None;
        if abi.result_by_pointer {
            let at = match into {
                // A local that nothing refers to can't be seen while the callee writes it.
                Some(to) if !self.body.locals[to.index()].addressed && exits.is_empty() => self.home_address(to),
                _ => {
                    let at = self.slot(it.ret);
                    if let Some(to) = into {
                        let home = self.home_address(to);
                        copy = Some((home, at, it.ret));
                    }
                    at
                }
            };
            result_at = Some(at);
            values.push(at);
        }
        let mut carried = Vec::new();
        for &e in exits {
            let at = (e != Ty::UNIT).then(|| self.slot(e));
            values.extend(at);
            carried.push(at);
        }
        self.arguments(params, given, &mut values);
        let call = self.b.ins().call(f, &values);
        let results = self.b.inst_results(call).to_vec();

        if exits.is_empty() {
            if let Some((to, from, ty)) = copy {
                self.copy_bytes(to, 0, from, 0, ty);
            } else if let Some(w) = Words::of(&results) {
                self.give(id, w);
            }
            return;
        }
        if let (Some(at), None) = (result_at, into) {
            self.given[id.index()] = Given::At(at, it.ret);
        }
        let after = self.b.create_block();
        let mut switch = Switch::new();
        let mut blocks = Vec::new();
        for (i, at) in carried.into_iter().enumerate() {
            let block = self.b.create_block();
            switch.set_entry(i as u128 + 1, block);
            blocks.push((block, at));
        }
        switch.emit(&mut self.b, results[0], after);
        self.fresh();
        self.pending.push(Pending { exits: blocks, after, copy });
    }

    /// A function of the runtime, by its name, with arguments and results of 64 bits.
    pub(super) fn runtime(&mut self, rt: Rt, args: &[Value], results: usize) -> Vec<Value> {
        let symbol = match self.store.intern(rt.name(), Origin::Rok) {
            Ok(s) => s,
            Err(e) => {
                self.fail(e.into());
                return vec![self.b.ins().iconst(I64, 0); results];
            }
        };
        let mut sig = Signature::new(self.call_conv);
        sig.params.extend(args.iter().map(|_| AbiParam::new(I64)));
        sig.returns.extend((0..results).map(|_| AbiParam::new(I64)));
        let f = self.func(symbol, sig);
        let call = self.b.ins().call(f, args);
        self.b.inst_results(call).to_vec()
    }

    fn builtin(&mut self, id: InstId, which: Builtin, ty: Ty, args: ArgsId) {
        let Some(&arg) = self.body.args(args, which.arity()).and_then(|a| a.first()) else { return };
        match which {
            Builtin::Print => {
                let w = self.words(arg);
                let args: Vec<_> = w.all().collect();
                self.runtime(Rt::Print, &args, 0);
            }
            Builtin::PrintI64 => {
                let from = self.ty_of(arg);
                let v = self.words(arg).first();
                let v = self.widen(v, from);
                self.runtime(Rt::PrintI64, &[v], 0);
            }
            Builtin::Debug => self.fail(Error::Debug),
            Builtin::AllocArray => {
                let w = self.alloc_array(arg, ty);
                self.give(id, w);
            }
        }
    }

    // Regions.

    /// Goes on in a block that nothing jumps to yet.
    fn fresh(&mut self) {
        let block = self.b.create_block();
        self.b.switch_to_block(block);
        self.b.seal_block(block);
    }

    /// Branches to `then` if `cond`, else to `other`, and goes on in `then`.
    fn branch(&mut self, cond: Value, then: Block, other: Block) {
        self.b.ins().brif(cond, then, &[], other, &[]);
        self.b.switch_to_block(then);
        self.b.seal_block(then);
    }

    /// Stops the program if `cond`, in a block of its own after the function.
    pub(super) fn stop_if(&mut self, cond: Value, why: Fail) {
        let next = self.b.create_block();
        let key = (why, self.node);
        if let Some(&fail) = self.fails.get(&key) {
            self.b.ins().brif(cond, fail, &[], next, &[]);
        } else {
            let fail = self.b.create_block();
            self.b.set_cold_block(fail);
            self.b.ins().brif(cond, fail, &[], next, &[]);
            self.b.switch_to_block(fail);
            let name = self.own_name();
            let node = self.b.ins().iconst(I64, i64::from(self.node));
            self.runtime(why.rt(), &[name, node], 0);
            self.b.ins().trap(TrapCode::unwrap_user(1));
            self.fails.insert(key, fail);
        }
        self.b.switch_to_block(next);
        self.b.seal_block(next);
    }

    /// Where this definition's name is: its length in four bytes, and the text, as `quick` writes it.
    fn own_name(&mut self) -> Value {
        if self.name.is_none() {
            let text = self.store.name(self.own).as_bytes().to_vec();
            let mut bytes = u32::try_from(text.len()).unwrap_or(0).to_le_bytes().to_vec();
            bytes.extend_from_slice(&text);
            match self.store.constant(&bytes, 4) {
                Ok((symbol, id)) => {
                    self.refers_to(id);
                    let name = self.name_of(symbol);
                    let gv =
                        self.b.func.create_global_value(GlobalValueData::Symbol { name, offset: 0.into(), colocated: true, tls: false });
                    self.name = Some(gv);
                }
                Err(e) => self.fail(e.into()),
            }
        }
        match self.name {
            Some(gv) => self.b.ins().symbol_value(I64, gv),
            None => self.b.ins().iconst(I64, 0),
        }
    }

    fn control(&mut self, id: InstId, op: Op) {
        match op {
            Op::If { cond, other, end } => {
                let c = self.words(cond).first();
                let (then, after) = (self.b.create_block(), self.b.create_block());
                let other = (other != end).then(|| self.b.create_block());
                self.branch(c, then, other.unwrap_or(after));
                self.regions.push(Region::If { other, after });
            }
            Op::Else { .. } => {
                if let Some(&Region::If { other: Some(other), after }) = self.regions.last() {
                    self.b.ins().jump(after, &[]);
                    self.b.switch_to_block(other);
                    self.b.seal_block(other);
                }
            }
            Op::Loop { .. } => {
                let (head, after) = (self.b.create_block(), self.b.create_block());
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(head);
                self.regions.push(Region::Loop { head, after });
                self.loops.insert(id, (head, after));
            }
            Op::OnExit { exit, to, .. } => self.on_exit(exit, to),
            Op::End { of } => self.end(of),
            Op::Break { of } => {
                if let Some((_, after)) = self.loop_of(of) {
                    self.b.ins().jump(after, &[]);
                }
                self.fresh();
            }
            Op::Continue { of } => {
                if let Some((head, _)) = self.loop_of(of) {
                    self.b.ins().jump(head, &[]);
                }
                self.fresh();
            }
            Op::BreakUnless { cond, of } => {
                let c = self.words(cond).first();
                if let Some((_, after)) = self.loop_of(of) {
                    let next = self.b.create_block();
                    self.branch(c, next, after);
                }
            }
            Op::Return { value } => {
                self.ret(value);
                self.fresh();
            }
            Op::Exit { exit, value } => {
                self.exit(exit, value);
                self.fresh();
            }
            _ => {}
        }
    }

    fn loop_of(&mut self, of: InstId) -> Option<(Block, Block)> {
        let found = self.loops.get(&of).copied();
        if found.is_none() {
            self.fail(Error::Unsupported("a jump to a loop that isn't open"));
        }
        found
    }

    fn end(&mut self, of: InstId) {
        match self.regions.pop() {
            Some(Region::If { after, .. }) => {
                self.b.ins().jump(after, &[]);
                self.b.switch_to_block(after);
                self.b.seal_block(after);
            }
            Some(Region::Loop { head, after }) => {
                self.b.ins().jump(head, &[]);
                self.b.seal_block(head);
                self.loops.remove(&of);
                self.b.switch_to_block(after);
                self.b.seal_block(after);
            }
            Some(Region::OnExit) => {
                // Its end is never reached.
                self.b.ins().trap(TrapCode::unwrap_user(1));
                if matches!(self.next_after(of), Some(Op::OnExit { .. })) {
                    self.fresh();
                } else if let Some(p) = self.pending.pop() {
                    // The last of them: the call goes on.
                    self.b.switch_to_block(p.after);
                    self.b.seal_block(p.after);
                    if let Some((to, from, ty)) = p.copy {
                        self.copy_bytes(to, 0, from, 0, ty);
                    }
                }
            }
            None => self.fail(Error::Unsupported("an end of no region")),
        }
    }

    /// The operation after the end of the region opened at `of`.
    fn next_after(&self, of: InstId) -> Option<Op> {
        let Some(Op::OnExit { end, .. }) = self.body.op(of) else { return None };
        self.body.op(InstId(end.0.saturating_add(1)))
    }

    fn on_exit(&mut self, exit: u16, to: Option<LocalId>) {
        let Some((block, at)) = self.pending.last().and_then(|p| p.exits.get(usize::from(exit).saturating_sub(1))).copied() else {
            return self.fail(Error::Unsupported("an on_exit after no call that has it"));
        };
        // What came before was a switch, or a region that left, so the block it is in is never reached.
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(block);
        self.b.seal_block(block);
        self.regions.push(Region::OnExit);
        if let (Some(to), Some(at)) = (to, at) {
            let ty = self.local_ty(to);
            if self.shape(ty) == Shape::Memory {
                self.homes[to.index()] = Home::Memory(at);
            } else {
                self.live(to);
                let w = self.read(at, 0, ty);
                self.set_words(to, w);
            }
        }
    }

    fn ret(&mut self, value: Option<Operand>) {
        let exits = !self.abi.exits.is_empty();
        let mut values = Vec::new();
        if let Some(v) = value {
            let ty = self.ty_of(v);
            if self.abi.result_by_pointer {
                let at = self.hidden[0];
                self.put(at, v, ty);
            } else {
                values.extend(self.words(v).all());
            }
        }
        if exits {
            values = vec![self.b.ins().iconst(I32, 0)];
        }
        self.b.ins().return_(&values);
    }

    fn exit(&mut self, exit: u16, value: Option<Operand>) {
        let at = self.abi.exits.get(usize::from(exit).saturating_sub(1)).copied().flatten().map(|i| self.hidden[i]);
        if let (Some(v), Some(at)) = (value, at) {
            let ty = self.ty_of(v);
            self.put(at, v, ty);
        }
        let tag = self.b.ins().iconst(I32, i64::from(exit));
        self.b.ins().return_(&[tag]);
    }

    /// Writes an operand of `ty` to memory.
    fn put(&mut self, at: Value, v: Operand, ty: Ty) {
        if self.shape(ty) == Shape::Memory {
            let from = self.operand_address(v);
            self.copy_bytes(at, 0, from, 0, ty);
        } else {
            let w = self.words(v);
            self.write(at, 0, w);
        }
    }

    /// Compares an integer with zero, or two.
    pub(super) fn is(&mut self, cc: IntCC, a: Value, b: i64) -> Value {
        self.b.ins().icmp_imm_s(cc, a, b)
    }
}
