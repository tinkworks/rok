//! Kernels written by hand with the SPIR-V writer, as a back end would write them.
#![expect(clippy::many_single_char_names, reason = "the names of the maths")]

use rok::codegen::spirv::{Access, BuiltIn, Capability, Error, Fence, FloatRule, Module, Num, Op, Spirv, Step, Value};

/// What a kernel takes: a module's name, and how to write it.
pub(crate) type Kernel = (&'static str, fn() -> Result<Spirv, Error>);

pub(crate) const ALL: &[Kernel] = &[("add", add), ("find", find), ("sum", sum), ("rest", rest)];

/// Of a buffer, element `i`.
fn element(i: Value) -> [Step; 2] {
    [Step::Field(0), Step::Index(i)]
}

/// `out[i] = a[i] + b[i]` for each `i < len`. Bindings 0 to 2 are `a`, `b` and `out`; `len` is a push constant.
pub(crate) fn add() -> Result<Spirv, Error> {
    let mut m = Module::new([Capability::SignedZeroInfNanPreserve]);
    m.float_rule(FloatRule::SignedZeroInfNanPreserve, 32)?;
    let (f32_, u32_) = (m.num(Num::F32)?, m.num(Num::I32)?);
    let a = m.buffer(0, 0, f32_, 4, Access::ReadOnly)?;
    let b = m.buffer(0, 1, f32_, 4, Access::ReadOnly)?;
    let out = m.buffer(0, 2, f32_, 4, Access::ReadWrite)?;
    let args = m.push_constants(&[(u32_, 0)])?;
    let mut f = m.kernel("add", [64, 1, 1])?;
    f.mark(10)?;
    let id = f.builtin(BuiltIn::GlobalInvocationId)?;
    let i = f.lane(id, 0)?;
    let len = f.access(args, &[Step::Field(0)])?;
    let len = f.load(len)?;
    let is_in = f.binary(Op::ULessThan, i, len)?;
    f.if_(is_in)?;
    f.mark(20)?;
    let x = f.access(a, &element(i))?;
    let x = f.load(x)?;
    let y = f.access(b, &element(i))?;
    let y = f.load(y)?;
    let sum = f.binary(Op::FAdd, x, y)?;
    let to = f.access(out, &element(i))?;
    f.store(to, sum)?;
    f.end()?;
    f.finish()?;
    m.finish()
}

/// Each work item looks for `needle` in its row of `rows`, `width` numbers long, and writes the first place it is at,
/// or `width`. A loop with an early exit.
pub(crate) fn find() -> Result<Spirv, Error> {
    let mut m = Module::new([]);
    let u32_ = m.num(Num::I32)?;
    let rows = m.buffer(0, 0, u32_, 4, Access::ReadOnly)?;
    let out = m.buffer(0, 1, u32_, 4, Access::ReadWrite)?;
    let args = m.push_constants(&[(u32_, 0), (u32_, 4)])?;
    let mut f = m.kernel("find", [16, 1, 1])?;
    let (zero, one) = (f.constant(Num::I32, 0)?, f.constant(Num::I32, 1)?);
    let id = f.builtin(BuiltIn::GlobalInvocationId)?;
    let row = f.lane(id, 0)?;
    let width = f.access(args, &[Step::Field(0)])?;
    let width = f.load(width)?;
    let needle = f.access(args, &[Step::Field(1)])?;
    let needle = f.load(needle)?;
    let start = f.binary(Op::IMul, row, width)?;
    let place = f.local(u32_)?;
    f.store(place, zero)?;
    f.loop_()?;
    let i = f.load(place)?;
    let is_past = f.binary(Op::UGreaterThanEqual, i, width)?;
    f.if_(is_past)?;
    f.break_()?;
    f.end()?;
    let at = f.binary(Op::IAdd, start, i)?;
    let x = f.access(rows, &element(at))?;
    let x = f.load(x)?;
    let is_found = f.binary(Op::IEqual, x, needle)?;
    f.if_(is_found)?;
    f.break_()?;
    f.end()?;
    f.continuing()?;
    let i = f.load(place)?;
    let next = f.binary(Op::IAdd, i, one)?;
    f.store(place, next)?;
    f.end()?;
    let found = f.load(place)?;
    let to = f.access(out, &element(row))?;
    f.store(to, found)?;
    f.finish()?;
    m.finish()
}

/// `out[g]` is the sum of the 64 numbers of `xs` that belong to group `g`: work items share an array, and add it up
/// in halves with a barrier between them. Numbers past `len` count as 0. Sums wrap around.
pub(crate) fn sum() -> Result<Spirv, Error> {
    let mut m = Module::new([]);
    let u32_ = m.num(Num::I32)?;
    let xs = m.buffer(0, 0, u32_, 4, Access::ReadOnly)?;
    let out = m.buffer(0, 1, u32_, 4, Access::ReadWrite)?;
    let args = m.push_constants(&[(u32_, 0)])?;
    let shared = m.array(u32_, 64, None)?;
    let shared = m.workgroup(shared)?;
    let mut f = m.kernel("sum", [64, 1, 1])?;
    let (zero, one, half) = (f.constant(Num::I32, 0)?, f.constant(Num::I32, 1)?, f.constant(Num::I32, 32)?);
    let id = f.builtin(BuiltIn::GlobalInvocationId)?;
    let i = f.lane(id, 0)?;
    let me = f.builtin(BuiltIn::LocalInvocationIndex)?;
    let mine = f.access(shared, &[Step::Index(me)])?;
    let len = f.access(args, &[Step::Field(0)])?;
    let len = f.load(len)?;
    let is_in = f.binary(Op::ULessThan, i, len)?;
    f.if_(is_in)?;
    let x = f.access(xs, &element(i))?;
    let x = f.load(x)?;
    f.store(mine, x)?;
    f.else_()?;
    f.store(mine, zero)?;
    f.end()?;
    let step = f.local(u32_)?;
    f.store(step, half)?;
    f.loop_()?;
    let far = f.load(step)?;
    let is_done = f.binary(Op::IEqual, far, zero)?;
    f.if_(is_done)?;
    f.break_()?;
    f.end()?;
    f.barrier(Fence::Group)?;
    let adds = f.binary(Op::ULessThan, me, far)?;
    f.if_(adds)?;
    let other = f.binary(Op::IAdd, me, far)?;
    let other = f.access(shared, &[Step::Index(other)])?;
    let (a, b) = (f.load(mine)?, f.load(other)?);
    let both = f.binary(Op::IAdd, a, b)?;
    f.store(mine, both)?;
    f.end()?;
    f.continuing()?;
    let far = f.load(step)?;
    let nearer = f.binary(Op::ShiftRightLogical, far, one)?;
    f.store(step, nearer)?;
    f.end()?;
    let is_first = f.binary(Op::IEqual, me, zero)?;
    f.if_(is_first)?;
    let group = f.builtin(BuiltIn::WorkgroupId)?;
    let group = f.lane(group, 0)?;
    let total = f.load(mine)?;
    let to = f.access(out, &element(group))?;
    f.store(to, total)?;
    f.end()?;
    f.finish()?;
    m.finish()
}

/// Every capability `rest` uses.
pub(crate) const REST_NEEDS: [Capability; 12] = [
    Capability::Float16,
    Capability::Float64,
    Capability::Int64,
    Capability::Int16,
    Capability::Int8,
    Capability::StorageBuffer16BitAccess,
    Capability::StoragePushConstant16,
    Capability::StorageBuffer8BitAccess,
    Capability::StoragePushConstant8,
    Capability::DenormPreserve,
    Capability::SignedZeroInfNanPreserve,
    Capability::RoundingModeRTE,
];

/// What the other three don't use: small and large numbers, structs in buffers, a `bool` kept as a byte, vectors,
/// functions, conversions, and ways out of a loop. It is for the validators, and computes nothing useful.
pub(crate) fn rest() -> Result<Spirv, Error> {
    let mut m = Module::new(REST_NEEDS);
    m.float_rule(FloatRule::DenormPreserve, 32)?;
    m.float_rule(FloatRule::RoundingModeRTE, 32)?;
    m.float_rule(FloatRule::RoundingModeRTE, 64)?;
    m.float_rule(FloatRule::SignedZeroInfNanPreserve, 32)?;
    let (u8_, u16_, u32_, u64_) = (m.num(Num::I8)?, m.num(Num::I16)?, m.num(Num::I32)?, m.num(Num::I64)?);
    let (f16_, f32_, f64_, f32x4) = (m.num(Num::F16)?, m.num(Num::F32)?, m.num(Num::F64)?, m.num(Num::F32.lanes(4))?);
    // struct Item { flag: bool, small: u16, id: u32, big: u64, weights: [f32; 4], place: f32x4 }
    let weights = m.array(f32_, 4, Some(4))?;
    let item = m.laid_out(&[(u8_, 0), (u16_, 2), (u32_, 4), (u64_, 8), (weights, 16), (f32x4, 32)])?;
    let items = m.buffer(1, 0, item, 48, Access::ReadWrite)?;
    let halves = m.buffer(1, 1, f16_, 2, Access::ReadWrite)?;
    let args = m.push_constants(&[(u8_, 0), (u16_, 2), (f64_, 8)])?;
    let pair = m.structure(&[u32_, f32x4])?;
    let pairs = m.array(pair, 2, None)?;
    let shared = m.workgroup(pairs)?;

    // fn scale(x: f32, by: f32) -> f32: returns from inside a loop.
    let mut f = m.function(&[f32_, f32_], Some(f32_))?;
    let (x, by) = (f.param(0).ok_or(Error::OutOfScope)?, f.param(1).ok_or(Error::OutOfScope)?);
    let turns = f.local(u32_)?;
    let (zero, one, ten) = (f.constant(Num::I32, 0)?, f.constant(Num::I32, 1)?, f.constant(Num::I32, 10)?);
    let three = f.constant(Num::I32, 3)?;
    f.store(turns, zero)?;
    f.loop_()?;
    let n = f.load(turns)?;
    let is_even = f.binary(Op::BitwiseAnd, n, one)?;
    let is_even = f.binary(Op::IEqual, is_even, zero)?;
    f.if_(is_even)?;
    f.continue_()?;
    f.end()?;
    let is_late = f.binary(Op::UGreaterThan, n, ten)?;
    f.if_(is_late)?;
    let scaled = f.relaxed(Op::FMul, x, by)?;
    f.return_(Some(scaled))?;
    f.end()?;
    f.continuing()?;
    let n = f.load(turns)?;
    let next = f.binary(Op::IAdd, n, one)?;
    f.store(turns, next)?;
    // A condition in a continuing part.
    let is_three = f.binary(Op::IEqual, next, three)?;
    f.if_(is_three)?;
    f.store(turns, ten)?;
    f.end()?;
    f.end()?;
    let scale = f.finish()?;

    let mut f = m.kernel("rest", [4, 2, 1])?;
    let id = f.builtin(BuiltIn::GlobalInvocationId)?;
    let i = f.lane(id, 0)?;
    let len = f.length(items)?;
    let is_out = f.binary(Op::UGreaterThanEqual, i, len)?;
    f.if_(is_out)?;
    f.return_(None)?;
    f.end()?;
    let field = |n| [Step::Field(0), Step::Index(i), Step::Field(n)];
    // A `bool` is a byte in a buffer: read it as `!= 0`, write it as 0 or 1.
    let flag = f.access(items, &field(0))?;
    let byte = f.load(flag)?;
    let (no, yes) = (f.constant(Num::I8, 0)?, f.constant(Num::I8, 1)?);
    let is_set = f.binary(Op::INotEqual, byte, no)?;
    let is_clear = f.unary(Op::LogicalNot, is_set)?;
    let byte = f.select(is_clear, yes, no)?;
    f.store(flag, byte)?;
    // Ints: narrow and wide, signed and not.
    let small = f.access(items, &field(1))?;
    let old = f.load(small)?;
    let wide = f.convert(Op::SConvert, old, Num::I64)?;
    let big = f.access(items, &field(3))?;
    let old = f.load(big)?;
    let sum = f.binary(Op::ISub, old, wide)?;
    let sum = f.unary(Op::SNegate, sum)?;
    f.store(big, sum)?;
    let narrow = f.convert(Op::UConvert, sum, Num::I16)?;
    f.store(small, narrow)?;
    // Floats.
    let weight = f.access(items, &[Step::Field(0), Step::Index(i), Step::Field(4), Step::Index(wide)])?;
    let x = f.load(weight)?;
    let y = f.call(scale, &[x, x])?.ok_or(Error::OutOfScope)?;
    f.store(weight, y)?;
    let half = f.convert(Op::FConvert, y, Num::F16)?;
    let to = f.access(halves, &element(i))?;
    f.store(to, half)?;
    let factor = f.access(args, &[Step::Field(2)])?;
    let factor = f.load(factor)?;
    let precise = f.convert(Op::FConvert, y, Num::F64)?;
    let precise = f.binary(Op::FDiv, precise, factor)?;
    let is_other = f.binary(Op::FUnordNotEqual, precise, factor)?;
    let bits = f.convert(Op::Bitcast, precise, Num::I64)?;
    let count = f.convert(Op::ConvertSToF, bits, Num::F32)?;
    // Vectors, and a struct in the group's memory.
    let me = f.builtin(BuiltIn::LocalInvocationIndex)?;
    let first = f.binary(Op::BitwiseAnd, me, one)?;
    let vector = f.vector(&[x, y, count, count])?;
    let place = f.access(items, &field(5))?;
    let old = f.load(place)?;
    let vector = f.binary(Op::FSub, vector, old)?;
    let theirs = f.access(shared, &[Step::Index(first), Step::Field(1)])?;
    f.if_(is_other)?;
    f.store(theirs, vector)?;
    f.end()?;
    f.barrier(Fence::GroupAndBuffers)?;
    let vector = f.load(theirs)?;
    f.store(place, vector)?;
    f.finish()?;
    m.finish()
}
