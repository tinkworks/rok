//! The writer's functions. Regions open and close as they do in rok's MIR, and the writer makes the blocks, merge
//! blocks and branches SPIR-V wants of them.

use super::module::{EVERYWHERE, Error, FunctionId, Mark, Module, Row, Ty, Value, decorate, emit};
use super::op::{BUFFER_MEMORY, BuiltIn, Decoration, GROUP_MEMORY, Kind, Num, Op, Storage, WORKGROUP_SCOPE, limit};
use super::types::Type;

/// A step from an address into what is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A struct's field.
    Field(u32),
    /// An array's or slice's element. SPIR-V reads the index as signed, and nothing checks it.
    Index(Value),
}

/// What a barrier makes visible to the other work items of the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fence {
    /// Writes to the group's memory.
    Group,
    /// Writes to the group's memory and to buffers.
    GroupAndBuffers,
}

#[derive(Clone, Copy, Debug)]
enum Region {
    /// `to_merge` is the word that names where the condition goes when it is false: the merge block, until `else_`.
    /// `merges`: a part before this one reaches the end.
    If {
        merge: u32,
        to_merge: usize,
        in_else: bool,
        merges: bool,
    },
    Loop {
        header: u32,
        merge: u32,
        next: u32,
        in_continuing: bool,
        merges: bool,
    },
}

/// A function being written. Dropped before `finish`, it leaves nothing in the module but types and constants.
#[derive(Debug)]
pub struct Function<'m> {
    module: &'m mut Module,
    kernel: Option<(String, [u32; 3])>,
    id: u32,
    ty: u32,
    returns: Option<Ty>,
    params: Vec<Value>,
    /// The label, then the variables: SPIR-V wants them all at the start.
    start: Vec<u32>,
    code: Vec<u32>,
    /// How many variables are in `start`.
    locals: usize,
    decorations: Vec<u32>,
    marks: Vec<Mark>,
    regions: Vec<Region>,
    /// The scopes that are open: the function's, then one for each region.
    scopes: Vec<u32>,
    /// Code written now can run.
    is_live: bool,
}

impl<'m> Function<'m> {
    pub(super) fn new(
        module: &'m mut Module,
        takes: &[Ty],
        returns: Option<Ty>,
        kernel: Option<(String, [u32; 3])>,
    ) -> Result<Self, Error> {
        let result = if let Some(ty) = returns { ty.0 } else { module.declare(Type::Void)? };
        let ty = module.declare(Type::Function { returns: result, takes: takes.iter().map(|ty| ty.0).collect() })?;
        let id = module.id();
        module.scopes += 1;
        let scope = module.scopes;
        let params = takes.iter().map(|ty| {
            let id = module.id();
            module.value(id, ty.0, scope, false)
        });
        let params = params.collect();
        let mut start = Vec::new();
        emit(&mut start, Op::Label, &[module.id()])?;
        Ok(Self {
            module,
            kernel,
            id,
            ty,
            returns,
            params,
            start,
            code: Vec::new(),
            locals: 0,
            decorations: Vec::new(),
            marks: Vec::new(),
            regions: Vec::new(),
            scopes: vec![scope],
            is_live: true,
        })
    }

    fn scope(&self) -> u32 {
        self.scopes.last().copied().unwrap_or(EVERYWHERE)
    }

    fn open_scope(&mut self) {
        self.module.scopes += 1;
        self.scopes.push(self.module.scopes);
    }

    fn live(&self) -> Result<(), Error> {
        if self.is_live { Ok(()) } else { Err(Error::Unreachable) }
    }

    fn row(&self, value: Value) -> Result<Row, Error> {
        self.module.row(value).filter(|row| self.sees(*row)).ok_or(Error::OutOfScope)
    }

    fn sees(&self, row: Row) -> bool {
        row.scope == EVERYWHERE || self.scopes.contains(&row.scope)
    }

    /// The type of a scalar or vector.
    fn num_of(&self, value: Value, op: Op) -> Result<Num, Error> {
        self.module.types.num(self.row(value)?.ty).ok_or(Error::WrongType(op))
    }

    /// Where a pointer points: its row, and the type there.
    fn target(&self, pointer: Value, op: Op) -> Result<(Row, Storage, u32), Error> {
        let row = self.row(pointer)?;
        match self.module.types.get(row.ty) {
            Some(Type::Pointer { storage, to }) => Ok((row, *storage, *to)),
            _ => Err(Error::WrongType(op)),
        }
    }

    /// Writes an instruction that gives a value.
    fn give(&mut self, op: Op, ty: u32, operands: &[u32], is_writable: bool) -> Result<Value, Error> {
        let id = self.module.id();
        emit(&mut self.code, op, &[&[ty, id], operands].concat())?;
        let scope = self.scope();
        Ok(self.module.value(id, ty, scope, is_writable))
    }

    /// Types and constants can be declared at any time.
    pub fn num(&mut self, num: Num) -> Result<Ty, Error> {
        self.module.num(num)
    }

    pub fn constant(&mut self, num: Num, bits: u64) -> Result<Value, Error> {
        self.module.constant(num, bits)
    }

    pub fn param(&self, index: usize) -> Option<Value> {
        self.params.get(index).copied()
    }

    /// The code from here on comes from `source`.
    pub fn mark(&mut self, source: u32) -> Result<(), Error> {
        let code = u32::try_from(self.code.len()).map_err(|_| Error::TooLarge)?;
        self.marks.push(Mark { code, source });
        Ok(())
    }

    /// A variable of this call: its address. It isn't set at first, and one made in a loop keeps its value from one
    /// turn to the next.
    pub fn local(&mut self, ty: Ty) -> Result<Value, Error> {
        if !self.module.types.is_plain(ty.0) {
            return Err(Error::HasLayout);
        }
        if self.locals == limit::LOCALS {
            return Err(Error::TooLarge);
        }
        self.locals += 1;
        let pointer = self.module.declare(Type::Pointer { storage: Storage::Function, to: ty.0 })?;
        let id = self.module.id();
        emit(&mut self.start, Op::Variable, &[pointer, id, Storage::Function as u32])?;
        let scope = self.scopes.first().copied().unwrap_or(EVERYWHERE);
        Ok(self.module.value(id, pointer, scope, true))
    }

    pub fn builtin(&mut self, builtin: BuiltIn) -> Result<Value, Error> {
        self.live()?;
        let variable = self.module.input(builtin)?;
        self.load(variable)
    }

    /// The address some steps into what `base` points to. A constant index past the end of an array is an error.
    pub fn access(&mut self, base: Value, steps: &[Step]) -> Result<Value, Error> {
        self.live()?;
        let (row, storage, mut ty) = self.target(base, Op::AccessChain)?;
        if steps.len() > limit::STEPS {
            return Err(Error::TooLarge);
        }
        let mut operands = vec![base.0];
        for step in steps {
            let index = match *step {
                Step::Field(field) => self.module.constant(Num::I32, field.into())?,
                Step::Index(index) => index,
            };
            let num = self.num_of(index, Op::AccessChain)?;
            let is_field = matches!(step, Step::Field(_));
            if num.kind != Kind::Int || num.lanes != 1 || is_field != matches!(self.module.types.get(ty), Some(Type::Struct { .. })) {
                return Err(Error::WrongType(Op::AccessChain));
            }
            ty = self.module.types.step(ty, self.module.int(index)).ok_or(Error::WrongType(Op::AccessChain))?;
            operands.push(index.0);
        }
        let pointer = self.module.declare(Type::Pointer { storage, to: ty })?;
        self.give(Op::AccessChain, pointer, &operands, row.is_writable)
    }

    /// How many elements a buffer has room for, as 32 bits.
    pub fn length(&mut self, buffer: Value) -> Result<Value, Error> {
        self.live()?;
        let (_, storage, to) = self.target(buffer, Op::ArrayLength)?;
        if storage != Storage::StorageBuffer || !matches!(self.module.types.get(to), Some(Type::Struct { block: true, .. })) {
            return Err(Error::WrongType(Op::ArrayLength));
        }
        let ty = self.module.num(Num::I32)?;
        self.give(Op::ArrayLength, ty.0, &[buffer.0, 0], false)
    }

    /// Reads a scalar or vector. Structs and arrays are read by their parts.
    pub fn load(&mut self, from: Value) -> Result<Value, Error> {
        self.live()?;
        let (_, _, ty) = self.target(from, Op::Load)?;
        self.module.types.num(ty).ok_or(Error::WrongType(Op::Load))?;
        self.give(Op::Load, ty, &[from.0], false)
    }

    pub fn store(&mut self, to: Value, value: Value) -> Result<(), Error> {
        self.live()?;
        let (row, _, ty) = self.target(to, Op::Store)?;
        if !row.is_writable {
            return Err(Error::ReadOnly);
        }
        self.num_of(value, Op::Store)?;
        if self.row(value)?.ty != ty {
            return Err(Error::WrongType(Op::Store));
        }
        emit(&mut self.code, Op::Store, &[to.0, value.0])
    }

    fn compute(&mut self, op: Op, operands: &[Value], may_reorder: bool) -> Result<Value, Error> {
        self.live()?;
        let nums = operands.iter().map(|&value| self.num_of(value, op)).collect::<Result<Vec<_>, _>>()?;
        let ty = self.module.num(op.result(&nums).ok_or(Error::WrongType(op))?)?;
        let ids: Vec<_> = operands.iter().map(|value| value.0).collect();
        let result = self.give(op, ty.0, &ids, false)?;
        if op.contracts() && !may_reorder {
            decorate(&mut self.decorations, result.0, Decoration::NoContraction, 0)?;
        }
        Ok(result)
    }

    pub fn unary(&mut self, op: Op, a: Value) -> Result<Value, Error> {
        self.compute(op, &[a], false)
    }

    /// Arithmetic or a comparison. Floats are strict: never fused, never reordered. Ints wrap around; dividing by
    /// zero, the smallest int by -1, and shifting by the width or more are undefined, so check first.
    pub fn binary(&mut self, op: Op, a: Value, b: Value) -> Result<Value, Error> {
        self.compute(op, &[a, b], false)
    }

    /// Like `binary`, for a float operation the program lets the device fuse and reorder.
    pub fn relaxed(&mut self, op: Op, a: Value, b: Value) -> Result<Value, Error> {
        self.compute(op, &[a, b], true)
    }

    /// `a` where `condition` holds, else `b`, lane by lane. Both are worked out either way.
    pub fn select(&mut self, condition: Value, a: Value, b: Value) -> Result<Value, Error> {
        self.compute(Op::Select, &[condition, a, b], false)
    }

    /// `op` is one of the conversions. A float with no such int is undefined, so check first.
    pub fn convert(&mut self, op: Op, a: Value, to: Num) -> Result<Value, Error> {
        self.live()?;
        if !op.converts(self.num_of(a, op)?, to) {
            return Err(Error::WrongType(op));
        }
        let ty = self.module.num(to)?;
        self.give(op, ty.0, &[a.0], false)
    }

    pub fn vector(&mut self, lanes: &[Value]) -> Result<Value, Error> {
        self.live()?;
        let num = self.module.vector_of(lanes, |row| self.sees(row))?;
        let ty = self.module.num(num)?;
        let ids: Vec<_> = lanes.iter().map(|lane| lane.0).collect();
        self.give(Op::CompositeConstruct, ty.0, &ids, false)
    }

    pub fn lane(&mut self, vector: Value, lane: u8) -> Result<Value, Error> {
        self.live()?;
        let num = self.num_of(vector, Op::CompositeExtract)?;
        if num.lanes < 2 || lane >= num.lanes {
            return Err(Error::WrongType(Op::CompositeExtract));
        }
        let ty = self.module.num(num.lanes(1))?;
        self.give(Op::CompositeExtract, ty.0, &[vector.0, lane.into()], false)
    }

    pub fn call(&mut self, function: FunctionId, arguments: &[Value]) -> Result<Option<Value>, Error> {
        self.live()?;
        let wrong = Error::WrongType(Op::FunctionCall);
        let (takes, returns) = self.module.functions.get(&function.0).cloned().ok_or(wrong)?;
        let given = arguments.iter().map(|&value| self.row(value).map(|row| row.ty)).collect::<Result<Vec<_>, _>>()?;
        if given != takes {
            return Err(wrong);
        }
        let operands: Vec<_> = [function.0].into_iter().chain(arguments.iter().map(|value| value.0)).collect();
        let result = self.give(Op::FunctionCall, returns, &operands, false)?;
        Ok(self.module.types.num(returns).map(|_| result))
    }

    /// Waits until every work item of the group is here. All of them have to come: one that has returned, or a branch
    /// that only some take, leaves the others waiting, and nothing here can tell.
    pub fn barrier(&mut self, fence: Fence) -> Result<(), Error> {
        self.live()?;
        let memory = if fence == Fence::Group { GROUP_MEMORY } else { BUFFER_MEMORY };
        let scope = self.module.constant(Num::I32, WORKGROUP_SCOPE.into())?.0;
        let memory = self.module.constant(Num::I32, memory.into())?.0;
        emit(&mut self.code, Op::ControlBarrier, &[scope, scope, memory])
    }

    fn label(&mut self, id: u32) -> Result<(), Error> {
        self.is_live = true;
        emit(&mut self.code, Op::Label, &[id])
    }

    fn branch(&mut self, to: u32) -> Result<(), Error> {
        self.is_live = false;
        emit(&mut self.code, Op::Branch, &[to])
    }

    /// Regions can't be in each other without end: an `else if` puts one in the last one's `else`.
    fn room(&self) -> Result<(), Error> {
        if self.regions.len() < limit::REGION_DEPTH { Ok(()) } else { Err(Error::TooLarge) }
    }

    /// Opens a region that runs when `condition` holds.
    pub fn if_(&mut self, condition: Value) -> Result<(), Error> {
        self.live()?;
        if self.num_of(condition, Op::BranchConditional)? != Num::BOOL {
            return Err(Error::WrongType(Op::BranchConditional));
        }
        self.room()?;
        let (then, merge) = (self.module.id(), self.module.id());
        emit(&mut self.code, Op::SelectionMerge, &[merge, 0])?;
        emit(&mut self.code, Op::BranchConditional, &[condition.0, then, merge])?;
        self.regions.push(Region::If { merge, to_merge: self.code.len() - 1, in_else: false, merges: false });
        self.open_scope();
        self.label(then)
    }

    /// Ends what `if_` opened, and opens what runs otherwise.
    pub fn else_(&mut self) -> Result<(), Error> {
        let Some(Region::If { merge, to_merge, in_else: false, .. }) = self.regions.last().copied() else {
            return Err(Error::WrongRegion);
        };
        let merges = self.is_live;
        if merges {
            self.branch(merge)?;
        }
        self.regions.pop();
        self.regions.push(Region::If { merge, to_merge, in_else: true, merges });
        self.scopes.pop();
        self.open_scope();
        let id = self.module.id();
        if let Some(word) = self.code.get_mut(to_merge) {
            *word = id;
        }
        self.label(id)
    }

    /// Opens a region that runs again and again, until a `break_` or `return_`.
    pub fn loop_(&mut self) -> Result<(), Error> {
        self.live()?;
        self.room()?;
        let (header, body, next, merge) = (self.module.id(), self.module.id(), self.module.id(), self.module.id());
        self.branch(header)?;
        self.label(header)?;
        emit(&mut self.code, Op::LoopMerge, &[merge, next, 0])?;
        self.branch(body)?;
        self.regions.push(Region::Loop { header, merge, next, in_continuing: false, merges: false });
        self.open_scope();
        self.label(body)
    }

    /// The innermost loop, if this place can leave it.
    fn innermost_loop(&mut self) -> Result<&mut Region, Error> {
        let innermost = self.regions.iter_mut().rev().find(|region| matches!(region, Region::Loop { .. }));
        innermost.filter(|region| matches!(region, Region::Loop { in_continuing: false, .. })).ok_or(Error::NotInLoop)
    }

    /// Leaves the innermost loop. SPIR-V has no way to leave two at once.
    pub fn break_(&mut self) -> Result<(), Error> {
        self.live()?;
        let Region::Loop { merge, merges, .. } = self.innermost_loop()? else { return Err(Error::NotInLoop) };
        *merges = true;
        let merge = *merge;
        self.branch(merge)
    }

    /// Goes to the innermost loop's `continuing` part.
    pub fn continue_(&mut self) -> Result<(), Error> {
        self.live()?;
        let Region::Loop { next, .. } = *self.innermost_loop()? else { return Err(Error::NotInLoop) };
        self.branch(next)
    }

    /// Ends the loop's body, and opens the part that runs after each turn, a `continue_` included. It sees nothing the
    /// body made: use a `local`. It can't break, continue or return.
    pub fn continuing(&mut self) -> Result<(), Error> {
        let Some(Region::Loop { next, in_continuing, .. }) = self.regions.last_mut() else { return Err(Error::WrongRegion) };
        if std::mem::replace(in_continuing, true) {
            return Err(Error::WrongRegion);
        }
        let next = *next;
        if self.is_live {
            self.branch(next)?;
        }
        self.scopes.pop();
        self.open_scope();
        self.label(next)
    }

    /// Closes the innermost region. When nothing can get past it, code after it is an error. A `continuing` part has
    /// to reach its end, so a loop in it needs a `break_`.
    pub fn end(&mut self) -> Result<(), Error> {
        if let Some(Region::Loop { in_continuing: false, .. }) = self.regions.last() {
            self.continuing()?;
        }
        if let Some((Region::Loop { merges, .. }, around)) = self.regions.split_last()
            && (!self.is_live || (!merges && is_in_continuing(around)))
        {
            return Err(Error::Unreachable);
        }
        let (merge, merges) = match self.regions.pop().ok_or(Error::WrongRegion)? {
            Region::If { merge, in_else, merges, .. } => {
                let ends = self.is_live;
                if ends {
                    self.branch(merge)?;
                }
                (merge, ends || merges || !in_else)
            }
            Region::Loop { header, merge, merges, .. } => {
                self.branch(header)?;
                (merge, merges)
            }
        };
        self.scopes.pop();
        self.label(merge)?;
        if merges {
            return Ok(());
        }
        // Nothing gets here, but the block needs an end. In a continuing part the function can't end, even here, so it
        // goes to the next turn of the loop inside that part which both sides left.
        if is_in_continuing(&self.regions) {
            let Region::Loop { next, .. } = *self.innermost_loop()? else { return Err(Error::NotInLoop) };
            return self.branch(next);
        }
        self.is_live = false;
        emit(&mut self.code, Op::Unreachable, &[])
    }

    /// Leaves the function. In a kernel that uses barriers, no work item may leave before the others.
    pub fn return_(&mut self, value: Option<Value>) -> Result<(), Error> {
        self.live()?;
        if is_in_continuing(&self.regions) {
            return Err(Error::NotInLoop);
        }
        let ty = value.map(|value| self.row(value)).transpose()?.map(|row| Ty(row.ty));
        if ty != self.returns {
            return Err(Error::WrongType(Op::ReturnValue));
        }
        self.is_live = false;
        match value {
            Some(value) => emit(&mut self.code, Op::ReturnValue, &[value.0]),
            None => emit(&mut self.code, Op::Return, &[]),
        }
    }

    /// Puts the function in the module.
    pub fn finish(mut self) -> Result<FunctionId, Error> {
        if !self.regions.is_empty() {
            return Err(Error::Unclosed);
        }
        if self.is_live {
            if self.returns.is_some() {
                return Err(Error::NoReturnValue);
            }
            self.return_(None)?;
        }
        let void = self.module.declare(Type::Void)?;
        let returns = self.returns.map_or(void, |ty| ty.0);
        let takes: Vec<_> = self.params.iter().filter_map(|&param| self.module.row(param)).map(|row| row.ty).collect();
        let mut head = Vec::new();
        emit(&mut head, Op::Function, &[returns, self.id, 0, self.ty])?;
        for (param, ty) in self.params.iter().zip(&takes) {
            emit(&mut head, Op::FunctionParameter, &[*ty, param.0])?;
        }
        head.append(&mut self.start);
        let module = self.module;
        let before = u32::try_from(module.code.len() + head.len()).map_err(|_| Error::TooLarge)?;
        for mark in self.marks {
            let code = mark.code.checked_add(before).ok_or(Error::TooLarge)?;
            module.marks.push(Mark { code, ..mark });
        }
        module.code.append(&mut head);
        module.code.append(&mut self.code);
        emit(&mut module.code, Op::FunctionEnd, &[])?;
        module.decorations.append(&mut self.decorations);
        if let Some(kernel) = self.kernel {
            module.set_kernel(self.id, kernel);
        } else {
            module.functions.insert(self.id, (takes, returns));
        }
        Ok(FunctionId(self.id))
    }
}

/// Whether one of these regions is a loop in its `continuing` part.
fn is_in_continuing(regions: &[Region]) -> bool {
    regions.iter().any(|region| matches!(region, Region::Loop { in_continuing: true, .. }))
}
