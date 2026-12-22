//! Checks a module against the rules of SPIR-V and Vulkan that the writer relies on. It reads the words and knows
//! nothing of how they were written. Where the writer needs less than SPIR-V allows, it is the stricter one: it
//! refuses some modules that are valid.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::blocks::Blocks;
use super::op::{
    BUFFER_MEMORY, BuiltIn, Capability, Decoration, FloatRule, GROUP_MEMORY, Kind, Mode, Num, Op, Storage, WORKGROUP_SCOPE, limit,
};
use super::read::{Instruction, Invalid, read, string};
use super::types::{Type, Types};

pub(super) type Checked<T = ()> = Result<T, Invalid>;

/// Whether rok could have written this module.
pub fn validate(words: &[u32]) -> Checked {
    let all = read(words)?;
    let mut module = Checker::default();
    let mut rest = all.as_slice();
    let mut last = 0;
    while let Some((instruction, after)) = rest.split_first() {
        let part = part(instruction.op);
        if part < last {
            return instruction.error("the parts of the module are out of order");
        }
        last = part;
        if part == FUNCTIONS {
            let end = rest.iter().position(|i| i.op == Op::FunctionEnd).and_then(|end| rest.split_at_checked(end));
            let Some((function, after)) = end.filter(|_| instruction.op == Op::Function) else {
                return instruction.error("not a whole function");
            };
            module.function(function)?;
            rest = after.get(1..).unwrap_or_default();
        } else {
            module.global(instruction)?;
            rest = after;
        }
    }
    module.whole()
}

const FUNCTIONS: u8 = 7;

/// The order of a module's parts.
fn part(op: Op) -> u8 {
    match op {
        Op::Capability => 0,
        Op::Extension => 1,
        Op::MemoryModel => 2,
        Op::EntryPoint => 3,
        Op::ExecutionMode => 4,
        Op::Decorate | Op::MemberDecorate => 5,
        op if is_global(op) => 6,
        _ => FUNCTIONS,
    }
}

/// It declares a type, constant or variable. A variable can be in a function too.
fn is_global(op: Op) -> bool {
    let number = op as u16;
    (Op::TypeVoid as u16..=Op::ConstantComposite as u16).contains(&number) || op == Op::Variable
}

#[derive(Clone, Copy, Debug)]
struct Made {
    ty: u32,
    /// The block it was made in, of the function being read. `None` outside functions.
    block: Option<usize>,
    /// An address in memory that can only be read.
    is_read_only: bool,
}

#[derive(Default)]
struct Checker {
    capabilities: BTreeSet<Capability>,
    extensions: BTreeSet<String>,
    has_memory_model: bool,
    /// Its id and inputs.
    entry: Option<(u32, Vec<u32>)>,
    has_size: bool,
    modes: HashSet<(FloatRule, u32)>,
    /// What decorates an id, or a member of one, until that id is defined: a number, and where it is said.
    decorations: BTreeMap<(u32, Option<u32>, u32), (u32, usize)>,
    types: Types,
    known: HashSet<Type>,
    defined: HashSet<u32>,
    /// The words of constants, to find two that are the same.
    constants: HashSet<(Op, Vec<u32>)>,
    ints: HashMap<u32, u64>,
    values: HashMap<u32, Made>,
    /// The values made in the function being read, which end with it.
    inner: Vec<u32>,
    /// How many there are outside functions.
    variables: usize,
    builtins: HashSet<BuiltIn>,
    inputs: BTreeSet<u32>,
    bindings: HashSet<(u32, u32)>,
    has_push_constants: bool,
    functions: HashMap<u32, u32>,
}

impl Checker {
    fn define(&mut self, i: &Instruction<'_>) -> Checked<u32> {
        match i.result() {
            Some(id) if self.defined.insert(id) => Ok(id),
            _ => i.error("an id defined twice"),
        }
    }

    /// Takes a decoration off its id, now that the id is known to be something it fits.
    fn take(&mut self, id: u32, decoration: Decoration) -> Option<u32> {
        self.decorations.remove(&(id, None, decoration as u32)).map(|found| found.0)
    }

    fn has(&self, i: &Instruction<'_>, needed: Option<Capability>) -> Checked {
        if needed.is_none_or(|capability| self.capabilities.contains(&capability)) {
            return Ok(());
        }
        i.error("a capability is missing")
    }

    fn global(&mut self, i: &Instruction<'_>) -> Checked {
        match i.op {
            Op::Capability => {
                if !Capability::from_number(i.word(0)).is_some_and(|capability| self.capabilities.insert(capability)) {
                    return i.error("a capability declared twice");
                }
            }
            Op::Extension => {
                if !string(i.field(0)).is_some_and(|name| self.extensions.insert(name)) {
                    return i.error("an extension declared twice");
                }
            }
            Op::MemoryModel => {
                if std::mem::replace(&mut self.has_memory_model, true) {
                    return i.error("a second memory model");
                }
            }
            Op::EntryPoint => {
                if self.entry.is_some() || string(i.field(2)).is_none_or(|name| name.is_empty() || name.len() > limit::NAME_BYTES) {
                    return i.error("a second kernel, or one without a name or with one that is too long");
                }
                self.entry = Some((i.word(1), i.field(3).to_vec()));
            }
            Op::ExecutionMode => self.mode(i)?,
            Op::Decorate | Op::MemberDecorate => {
                let (member, field) = if i.op == Op::Decorate { (None, i.field(1)) } else { (Some(i.word(1)), i.field(2)) };
                let (kind, number) = (field.first().copied().unwrap_or_default(), field.get(1).copied().unwrap_or_default());
                // `whole` finds what is on an id it doesn't fit. Only an offset can be on a member.
                if self.decorations.insert((i.word(0), member, kind), (number, i.at)).is_some() {
                    return i.error("the same decoration twice");
                }
            }
            Op::Constant | Op::ConstantTrue | Op::ConstantFalse | Op::ConstantComposite => self.constant(i)?,
            Op::Variable => self.variable(i)?,
            _ => self.declare(i)?,
        }
        Ok(())
    }

    fn mode(&mut self, i: &Instruction<'_>) -> Checked {
        if self.entry.as_ref().is_none_or(|entry| entry.0 != i.word(0)) {
            return i.error("a mode of something that isn't the kernel");
        }
        let numbers = i.field(1).get(1..).unwrap_or_default();
        if let Some(rule) = FloatRule::from_number(i.word(1)) {
            self.has(i, Some(rule.capability()))?;
            let bits = numbers.first().copied().unwrap_or_default();
            if !matches!(bits, 16 | 32 | 64) || !self.modes.insert((rule, bits)) {
                return i.error("a float rule twice, or for no width of float");
            }
        } else if i.word(1) != Mode::LocalSize as u32 || numbers.contains(&0) || std::mem::replace(&mut self.has_size, true) {
            return i.error("a second size of a work group, or one of 0");
        }
        Ok(())
    }

    /// The type an instruction declares. `None`: SPIR-V has no such type, or rok doesn't write it.
    fn read_type(&mut self, i: &Instruction<'_>, id: u32) -> Option<Type> {
        let num = |kind, bits: u32, lanes: u32| {
            let num = Num { kind, bits: u8::try_from(bits).ok()?, lanes: u8::try_from(lanes).ok()? };
            num.is_known().then_some(Type::Num(num))
        };
        match i.op {
            Op::TypeVoid => Some(Type::Void),
            Op::TypeBool => num(Kind::Bool, 1, 1),
            Op::TypeInt if i.word(1) == 0 => num(Kind::Int, i.word(0), 1),
            Op::TypeFloat => num(Kind::Float, i.word(0), 1),
            Op::TypeVector => {
                let of = self.types.num(i.word(0)).filter(|of| of.lanes == 1 && i.word(1) > 1)?;
                num(of.kind, of.bits.into(), i.word(1))
            }
            Op::TypeArray => {
                let len = self.int(i.word(1)).filter(|&len| len > 0)?;
                Some(Type::Array { of: i.word(0), len, stride: self.take(id, Decoration::ArrayStride) })
            }
            Op::TypeRuntimeArray => Some(Type::Slice { of: i.word(0), stride: self.take(id, Decoration::ArrayStride) }),
            Op::TypeStruct => {
                let members = i.field(0).to_vec();
                let offset = |(n, _)| self.decorations.remove(&(id, Some(n), Decoration::Offset as u32)).map(|found| found.0);
                let offsets: Vec<_> = (0u32..).zip(&members).filter_map(offset).collect();
                let offsets = if offsets.is_empty() { None } else { Some(offsets) };
                Some(Type::Struct { members, offsets, block: self.take(id, Decoration::Block).is_some() })
            }
            Op::TypePointer => Some(Type::Pointer { storage: Storage::from_number(i.word(0))?, to: i.word(1) }),
            Op::TypeFunction => Some(Type::Function { returns: i.word(0), takes: i.field(1).to_vec() }),
            _ => None,
        }
    }

    fn declare(&mut self, i: &Instruction<'_>) -> Checked {
        let id = self.define(i)?;
        let Some(ty) = self.read_type(i, id) else { return i.error("a type that rok doesn't write") };
        // An operand that isn't a type declared before is an id `Types` doesn't have.
        let fits = match &ty {
            Type::Void | Type::Num(_) => true,
            Type::Array { of, stride: None, .. } => self.types.is_plain(*of),
            Type::Struct { members, offsets: None, block: false } => members.iter().all(|&member| self.types.is_plain(member)),
            Type::Array { .. } | Type::Slice { .. } | Type::Struct { .. } => self.types.lay_out(&ty).is_some(),
            Type::Pointer { to, .. } => {
                !matches!(self.types.get(*to), None | Some(Type::Void | Type::Function { .. } | Type::Pointer { .. }))
            }
            Type::Function { returns, takes } => {
                let returns_well = self.types.num(*returns).is_some() || self.types.get(*returns) == Some(&Type::Void);
                returns_well && takes.iter().all(|&ty| self.types.num(ty).is_some())
            }
        };
        if self.types.is_too_large(&ty) {
            return i.error("a type larger than SPIR-V's limits");
        }
        if !fits {
            return i.error("a type made of parts that don't fit, or laid out as Vulkan doesn't allow");
        }
        if let Type::Num(num) = ty {
            self.has(i, num.capability())?;
        }
        self.types.add(id, ty.clone());
        if self.known.insert(ty) { Ok(()) } else { i.error("a type declared twice") }
    }

    fn constant(&mut self, i: &Instruction<'_>) -> Checked {
        let id = self.define(i)?;
        let ty = i.ty().unwrap_or_default();
        let Some(num) = self.types.num(ty) else { return i.error("a constant of a type that has none") };
        let words = i.field(0);
        let fits = match i.op {
            Op::ConstantTrue | Op::ConstantFalse => num == Num::BOOL,
            Op::Constant if num.kind == Kind::Bool || num.lanes != 1 => false,
            Op::Constant if num.bits == 64 => words.len() == 2,
            Op::Constant => words.len() == 1 && words.iter().all(|word| word.checked_shr(num.bits.into()).is_none_or(|rest| rest == 0)),
            _ => {
                let lane = |id| self.values.get(id).and_then(|made| self.types.num(made.ty));
                words.len() == usize::from(num.lanes) && num.lanes > 1 && words.iter().all(|id| lane(id) == Some(num.lanes(1)))
            }
        };
        if !fits {
            return i.error("a constant that doesn't fit its type");
        }
        if !self.constants.insert((i.op, [&[ty], words].concat())) {
            return i.error("a constant declared twice");
        }
        if num.kind == Kind::Int && num.lanes == 1 {
            self.ints.insert(id, words.iter().rev().fold(0, |all, &word| all << 32 | u64::from(word)));
        }
        self.values.insert(id, Made { ty, block: None, is_read_only: true });
        Ok(())
    }

    fn variable(&mut self, i: &Instruction<'_>) -> Checked {
        let id = self.define(i)?;
        self.variables = self.variables.saturating_add(1);
        if self.variables > limit::GLOBALS {
            return i.error("more variables than SPIR-V's limit");
        }
        let ty = i.ty().unwrap_or_default();
        let Some(Type::Pointer { storage, to }) = self.types.get(ty).cloned() else { return i.error("a variable without an address") };
        if storage as u32 != i.word(0) {
            return i.error("a variable in another memory than its type says");
        }
        let is_block = matches!(self.types.get(to), Some(Type::Struct { block: true, .. }));
        let (small, medium) = self.types.small(to);
        let mut is_read_only = matches!(storage, Storage::PushConstant | Storage::Input);
        let fits = match storage {
            Storage::StorageBuffer => {
                self.has(i, small.then_some(Capability::StorageBuffer8BitAccess))?;
                self.has(i, medium.then_some(Capability::StorageBuffer16BitAccess))?;
                is_read_only = self.take(id, Decoration::NonWritable).is_some();
                let place = self.take(id, Decoration::DescriptorSet).zip(self.take(id, Decoration::Binding));
                is_block && place.is_some_and(|place| self.bindings.insert(place))
            }
            Storage::PushConstant => {
                self.has(i, small.then_some(Capability::StoragePushConstant8))?;
                self.has(i, medium.then_some(Capability::StoragePushConstant16))?;
                is_block && !self.types.holds_slice(to) && !std::mem::replace(&mut self.has_push_constants, true)
            }
            Storage::Workgroup => self.types.is_plain(to),
            Storage::Input => {
                self.inputs.insert(id);
                let builtin = self.take(id, Decoration::BuiltIn).and_then(BuiltIn::from_number);
                builtin.is_some_and(|builtin| self.types.num(to) == Some(builtin.num()) && self.builtins.insert(builtin))
            }
            Storage::Function => false,
        };
        self.values.insert(id, Made { ty, block: None, is_read_only });
        if fits { Ok(()) } else { i.error("a variable that doesn't fit its memory") }
    }

    /// What can be checked only at the end.
    fn whole(&self) -> Checked {
        let error = |what| Err(Invalid { word: 0, what });
        let Some((kernel, inputs)) = &self.entry else { return error("no kernel") };
        let takes_nothing = self.functions.get(kernel).and_then(|&ty| self.types.get(ty)).is_some_and(|ty| match ty {
            Type::Function { returns, takes } => takes.is_empty() && self.types.get(*returns) == Some(&Type::Void),
            _ => false,
        });
        if !takes_nothing || !self.has_size || !self.has_memory_model || !self.capabilities.contains(&Capability::Shader) {
            return error("the kernel isn't a function that takes and gives nothing, or a declaration is missing");
        }
        if inputs.iter().copied().collect::<BTreeSet<_>>() != self.inputs || inputs.len() != self.inputs.len() {
            return error("the kernel doesn't list its inputs");
        }
        let extensions: BTreeSet<_> = self.capabilities.iter().filter_map(|capability| capability.extension()).collect();
        if extensions != self.extensions.iter().map(String::as_str).collect() {
            return error("an extension is missing, or isn't needed");
        }
        match self.decorations.values().next() {
            Some(&(_, word)) => Err(Invalid { word, what: "a decoration that doesn't fit what it is on" }),
            None => Ok(()),
        }
    }

    fn function(&mut self, all: &[Instruction<'_>]) -> Checked {
        let Some((head, body)) = all.split_first() else { return Ok(()) };
        let id = self.define(head)?;
        let Some(Type::Function { returns, takes }) = self.types.get(head.word(1)).cloned() else {
            return head.error("a function without a function's type");
        };
        let (params, body) = body.split_at(body.iter().position(|i| i.op != Op::FunctionParameter).unwrap_or(body.len()));
        if head.ty() != Some(returns) || !params.iter().map(Instruction::ty).eq(takes.iter().map(|&ty| Some(ty))) {
            return head.error("a function that differs from its type");
        }
        for param in params {
            let id = self.define(param)?;
            self.values.insert(id, Made { ty: param.ty().unwrap_or_default(), block: Some(0), is_read_only: true });
            self.inner.push(id);
        }
        let blocks = Blocks::new(head, body)?;
        let mut locals = 0usize;
        for (n, code) in blocks.code().enumerate() {
            let mut can_declare = n == 0;
            for i in code {
                can_declare &= matches!(i.op, Op::Label | Op::Variable);
                if i.op == Op::Variable && !can_declare {
                    return i.error("a variable that isn't at the start of its function");
                }
                locals = locals.saturating_add(usize::from(i.op == Op::Variable));
                if locals > limit::LOCALS {
                    return i.error("more variables than SPIR-V's limit");
                }
                self.instruction(i, n, &blocks, returns)?;
            }
        }
        for id in self.inner.drain(..) {
            self.values.remove(&id);
        }
        self.functions.insert(id, head.word(1));
        Ok(())
    }

    /// The scalar or vector type of a value.
    fn num(&self, id: u32) -> Option<Num> {
        self.types.num(self.values.get(&id)?.ty)
    }

    /// The value of a constant of 32 bits.
    fn int(&self, id: u32) -> Option<u32> {
        self.ints.get(&id).filter(|_| self.num(id) == Some(Num::I32)).and_then(|&int| u32::try_from(int).ok())
    }

    fn pointer(&self, id: u32) -> Option<(Storage, u32)> {
        match self.types.get(self.values.get(&id)?.ty)? {
            Type::Pointer { storage, to } => Some((*storage, *to)),
            _ => None,
        }
    }

    fn instruction(&mut self, i: &Instruction<'_>, block: usize, blocks: &Blocks<'_, '_>, returns: u32) -> Checked {
        // Types, labels and functions are checked by what uses them.
        let is_other = |id: &u32| blocks.has(*id) || self.functions.contains_key(id) || self.types.get(*id).is_some();
        for id in i.uses().filter(|id| !is_other(id)) {
            let made = self.values.get(&id);
            if !made.is_some_and(|made| made.block.is_none_or(|from| blocks.dominates(from, block))) {
                return i.error("a value that isn't made on every way here");
            }
        }
        if !self.fits(i, returns) {
            return i.error("operands that don't fit the instruction");
        }
        if i.result().is_some() {
            let id = self.define(i)?;
            if i.op.contracts() {
                self.take(id, Decoration::NoContraction);
            }
            if i.op != Op::Label {
                let is_read_only = match i.op {
                    Op::AccessChain => self.values.get(&i.word(0)).is_none_or(|made| made.is_read_only),
                    op => op != Op::Variable,
                };
                self.values.insert(id, Made { ty: i.ty().unwrap_or_default(), block: Some(block), is_read_only });
                self.inner.push(id);
            }
        }
        Ok(())
    }

    /// Whether an instruction in a function that gives `returns` has operands and a result of types that fit.
    fn fits(&self, i: &Instruction<'_>, returns: u32) -> bool {
        let ty = i.ty().unwrap_or_default();
        let num = self.types.num(ty);
        match i.op {
            // `Blocks` has checked these.
            Op::Label | Op::LoopMerge | Op::SelectionMerge | Op::Branch | Op::Unreachable => true,
            Op::Variable => match self.types.get(ty) {
                Some(&Type::Pointer { storage: Storage::Function, to }) => i.word(0) == Storage::Function as u32 && self.types.is_plain(to),
                _ => false,
            },
            Op::Load => num.is_some() && self.pointer(i.word(0)).is_some_and(|(_, to)| to == ty),
            Op::Store => {
                let value = self.values.get(&i.word(1)).map(|made| made.ty);
                let can_write = self.values.get(&i.word(0)).is_some_and(|made| !made.is_read_only);
                can_write && self.num(i.word(1)).is_some() && self.pointer(i.word(0)).map(|(_, to)| to) == value
            }
            Op::AccessChain => {
                let step = |to: u32, index: &u32| {
                    let is_index = self.num(*index).is_some_and(|num| num.kind == Kind::Int && num.lanes == 1);
                    // A field is a constant of 32 bits.
                    let is_struct = matches!(self.types.get(to), Some(Type::Struct { .. }));
                    let at = if is_struct { self.int(*index).map(u64::from) } else { self.ints.get(index).copied() };
                    self.types.step(to, at).filter(|_| is_index)
                };
                let there = self.pointer(i.word(0)).and_then(|(storage, to)| Some((storage, i.field(1).iter().try_fold(to, step)?)));
                i.field(1).len() <= limit::STEPS
                    && there.is_some_and(|(storage, to)| self.types.get(ty) == Some(&Type::Pointer { storage, to }))
            }
            Op::ArrayLength => {
                let of = self.pointer(i.word(0)).filter(|(storage, _)| *storage == Storage::StorageBuffer);
                let last = of.and_then(|(_, to)| match self.types.get(to) {
                    Some(Type::Struct { members, .. }) if self.types.holds_slice(to) => members.len().checked_sub(1),
                    _ => None,
                });
                num == Some(Num::I32) && last.is_some_and(|last| last == i.word(1) as usize)
            }
            Op::CompositeConstruct => num.is_some_and(|num| {
                let lanes = i.field(0);
                num.lanes > 1 && lanes.len() == usize::from(num.lanes) && lanes.iter().all(|&lane| self.num(lane) == Some(num.lanes(1)))
            }),
            Op::CompositeExtract => self
                .num(i.word(0))
                .is_some_and(|of| of.lanes > 1 && num == Some(of.lanes(1)) && matches!(i.field(1), [lane] if *lane < of.lanes.into())),
            // A function is known once it has ended, so none can call itself. The kernel can't be called at all.
            Op::FunctionCall if self.entry.as_ref().is_some_and(|entry| entry.0 == i.word(0)) => false,
            Op::FunctionCall => match self.functions.get(&i.word(0)).and_then(|&ty| self.types.get(ty)) {
                Some(Type::Function { returns, takes }) => {
                    let given = i.field(1).iter().map(|id| self.values.get(id).map(|made| made.ty));
                    *returns == ty && given.eq(takes.iter().map(|&ty| Some(ty)))
                }
                _ => false,
            },
            Op::ControlBarrier => {
                let int = |n: usize| self.int(i.word(n));
                let scopes = int(0) == Some(WORKGROUP_SCOPE) && int(1) == Some(WORKGROUP_SCOPE);
                scopes && matches!(int(2), Some(GROUP_MEMORY | BUFFER_MEMORY))
            }
            Op::BranchConditional => self.num(i.word(0)) == Some(Num::BOOL),
            Op::ReturnValue => self.num(i.word(0)).is_some() && self.values.get(&i.word(0)).is_some_and(|made| made.ty == returns),
            Op::Return => self.types.get(returns) == Some(&Type::Void),
            op => {
                let operands: Option<Vec<_>> = i.uses().skip(1).map(|id| self.num(id)).collect();
                let converts = matches!((operands.as_deref(), num), (Some([from]), Some(to)) if op.converts(*from, to));
                num.is_some() && (converts || operands.and_then(|operands| op.result(&operands)) == num)
            }
        }
    }
}
