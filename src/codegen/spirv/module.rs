//! The writer's module: capabilities, types, constants and variables, each declared once.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use super::function::Function;
use super::op::{
    BuiltIn, Capability, Decoration, FloatRule, GL_COMPUTE, GLSL450, Kind, LOGICAL, Mode, Num, Op, Storage, decoration_numbers, limit,
};
use super::types::{Type, Types};
use super::{HEADER, MAGIC, VERSION};

/// A type of one `Module`. In another it is an error or a different type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ty(pub(super) u32);

/// A constant, a variable's address, or what an instruction gave, of one `Module`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Value(pub(super) u32);

/// A finished function that others can call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FunctionId(pub(super) u32);

/// A wrong use of the writer. The call that gave it wrote no instruction that isn't valid by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is no such type in SPIR-V.
    NoSuchType,
    /// The instruction doesn't take operands of these types.
    WrongType(Op),
    /// The device lacks this: it wasn't given to `Module::new`.
    Lacks(Capability),
    /// It can't be in a buffer or push constants: it holds a `bool`, or its offsets or strides aren't as Vulkan wants
    /// them.
    NoLayout,
    /// It can't be a variable outside a buffer: it has offsets or strides, or no fixed size.
    HasLayout,
    /// More bits than the type has.
    ConstantTooWide,
    /// The value was made in a region that has ended, or in another function or module.
    OutOfScope,
    /// The code before it left with a `break`, `continue` or `return`, so it can't run.
    Unreachable,
    /// There is no loop to leave, or the innermost one is in its `continuing` part, which can't be left.
    NotInLoop,
    /// It closes, or goes on with, a region that isn't the innermost open one.
    WrongRegion,
    /// A region is still open.
    Unclosed,
    /// The function gives a value, and its end can be reached without one.
    NoReturnValue,
    ReadOnly,
    /// The binding, the push constants or the kernel are there already.
    Twice,
    NoKernel,
    /// Empty, or with a zero byte in it.
    BadName,
    /// A size or length of 0, or a struct for a buffer without fields.
    Empty,
    /// More than SPIR-V's own limits allow: of ids, variables, fields, parameters, steps, bytes in a
    /// name, or regions or structs in each other.
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchType => write!(f, "SPIR-V has no such type"),
            Self::WrongType(op) => write!(f, "{} doesn't take operands of these types", op.name()),
            Self::Lacks(capability) => write!(f, "the device lacks {}", capability.name()),
            Self::NoLayout => write!(f, "this type can't be in a buffer: a bool is in it, or its offsets or strides are wrong"),
            Self::HasLayout => write!(f, "this type is laid out for a buffer, or has no fixed size, so it can't be a variable"),
            Self::ConstantTooWide => write!(f, "the constant has more bits than its type"),
            Self::OutOfScope => write!(f, "the value isn't visible here"),
            Self::Unreachable => write!(f, "the code before this has already left"),
            Self::NotInLoop => write!(f, "there is no loop to leave here"),
            Self::WrongRegion => write!(f, "this doesn't fit the innermost open region"),
            Self::Unclosed => write!(f, "a region is still open"),
            Self::NoReturnValue => write!(f, "the function can end without a value"),
            Self::ReadOnly => write!(f, "this memory can only be read"),
            Self::Twice => write!(f, "a module holds this only once"),
            Self::NoKernel => write!(f, "the module has no kernel"),
            Self::BadName => write!(f, "a name can't be empty or hold a zero byte"),
            Self::Empty => write!(f, "a size or length can't be 0"),
            Self::TooLarge => write!(f, "more than SPIR-V's limits allow"),
        }
    }
}

impl std::error::Error for Error {}

/// What a kernel may do with a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// From byte `code` of the module on, the instructions come from `source`, a number the caller chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub code: u32,
    pub source: u32,
}

/// A finished module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spirv {
    pub words: Vec<u32>,
    /// In order of `code`.
    pub marks: Vec<Mark>,
}

impl Spirv {
    /// The module as a file: words with the low byte first.
    pub fn bytes(&self) -> Vec<u8> {
        self.words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }
}

/// What the writer knows about a value.
#[derive(Clone, Copy, Debug)]
pub(super) struct Row {
    pub(super) ty: u32,
    /// The region it was made in. It is visible until that ends.
    pub(super) scope: u32,
    pub(super) is_writable: bool,
}

/// The scope of constants and variables outside functions.
pub(super) const EVERYWHERE: u32 = 0;

/// A module being written, with one kernel and the functions it calls. Ids are handed out in the order of the
/// calls, so the same calls give the same bytes.
#[derive(Debug)]
pub struct Module {
    allowed: BTreeSet<Capability>,
    used: BTreeSet<Capability>,
    next: u32,
    pub(super) types: Types,
    type_ids: HashMap<Type, u32>,
    constants: HashMap<(u32, Vec<u32>), u32>,
    values: HashMap<u32, Row>,
    /// The constant ints, as indices need them.
    ints: HashMap<u32, u64>,
    /// How many there are outside functions.
    variables: usize,
    bindings: BTreeSet<(u32, u32)>,
    has_push_constants: bool,
    /// The variables of built-in values, in the order of their first use.
    inputs: Vec<(BuiltIn, u32)>,
    float_rules: BTreeSet<(FloatRule, u8)>,
    kernel: Option<(u32, String, [u32; 3])>,
    pub(super) functions: HashMap<u32, (Vec<u32>, u32)>,
    pub(super) decorations: Vec<u32>,
    globals: Vec<u32>,
    pub(super) code: Vec<u32>,
    /// In words of `code`.
    pub(super) marks: Vec<Mark>,
    pub(super) scopes: u32,
}

impl Module {
    /// A module for devices with these capabilities. It declares only those it uses.
    pub fn new(allowed: impl IntoIterator<Item = Capability>) -> Self {
        Self {
            allowed: allowed.into_iter().collect(),
            used: BTreeSet::from([Capability::Shader]),
            next: 1,
            types: Types::default(),
            type_ids: HashMap::new(),
            constants: HashMap::new(),
            values: HashMap::new(),
            ints: HashMap::new(),
            variables: 0,
            bindings: BTreeSet::new(),
            has_push_constants: false,
            inputs: Vec::new(),
            float_rules: BTreeSet::new(),
            kernel: None,
            functions: HashMap::new(),
            decorations: Vec::new(),
            globals: Vec::new(),
            code: Vec::new(),
            marks: Vec::new(),
            scopes: EVERYWHERE,
        }
    }

    pub(super) fn id(&mut self) -> u32 {
        let id = self.next;
        // `finish` refuses a module with this many.
        self.next = self.next.saturating_add(1);
        id
    }

    fn need(&mut self, capability: Capability) -> Result<(), Error> {
        if !self.allowed.contains(&capability) {
            return Err(Error::Lacks(capability));
        }
        self.used.insert(capability);
        Ok(())
    }

    /// Declares a type once.
    pub(super) fn declare(&mut self, ty: Type) -> Result<u32, Error> {
        if let Some(&id) = self.type_ids.get(&ty) {
            return Ok(id);
        }
        // An array's length is a constant declared before it.
        let len = if let Type::Array { len, .. } = ty { Some(self.constant(Num::I32, len.into())?.0) } else { None };
        let id = self.id();
        let words = &mut self.globals;
        match &ty {
            Type::Void => emit(words, Op::TypeVoid, &[id])?,
            Type::Num(num) if num.lanes > 1 => {
                let lane = self.type_ids.get(&Type::Num(num.lanes(1))).copied().ok_or(Error::NoSuchType)?;
                emit(words, Op::TypeVector, &[id, lane, num.lanes.into()])?;
            }
            Type::Num(num) => match num.kind {
                Kind::Bool => emit(words, Op::TypeBool, &[id])?,
                Kind::Int => emit(words, Op::TypeInt, &[id, num.bits.into(), 0])?,
                Kind::Float => emit(words, Op::TypeFloat, &[id, num.bits.into()])?,
            },
            Type::Array { of, stride, .. } => {
                emit(words, Op::TypeArray, &[id, *of, len.unwrap_or_default()])?;
                if let Some(stride) = stride {
                    decorate(&mut self.decorations, id, Decoration::ArrayStride, *stride)?;
                }
            }
            Type::Slice { of, stride } => {
                emit(words, Op::TypeRuntimeArray, &[id, *of])?;
                decorate(&mut self.decorations, id, Decoration::ArrayStride, stride.ok_or(Error::NoLayout)?)?;
            }
            Type::Struct { members, offsets, block } => {
                emit(words, Op::TypeStruct, &[&[id], members.as_slice()].concat())?;
                for (i, offset) in (0u32..).zip(offsets.iter().flatten()) {
                    emit(&mut self.decorations, Op::MemberDecorate, &[id, i, Decoration::Offset as u32, *offset])?;
                }
                if *block {
                    decorate(&mut self.decorations, id, Decoration::Block, 0)?;
                }
            }
            Type::Pointer { storage, to } => emit(words, Op::TypePointer, &[id, *storage as u32, *to])?,
            Type::Function { returns, takes } => emit(words, Op::TypeFunction, &[&[id, *returns], takes.as_slice()].concat())?,
        }
        self.types.add(id, ty.clone());
        self.type_ids.insert(ty, id);
        Ok(id)
    }

    pub fn num(&mut self, num: Num) -> Result<Ty, Error> {
        if !num.is_known() {
            return Err(Error::NoSuchType);
        }
        if let Some(capability) = num.capability() {
            self.need(capability)?;
        }
        self.declare(Type::Num(num.lanes(1)))?;
        self.declare(Type::Num(num)).map(Ty)
    }

    /// An array of `len` elements, `stride` bytes apart in a buffer, or without a stride for a variable.
    pub fn array(&mut self, of: Ty, len: u32, stride: Option<u32>) -> Result<Ty, Error> {
        if len == 0 {
            return Err(Error::Empty);
        }
        self.aggregate(Type::Array { of: of.0, len, stride }, stride.is_some())
    }

    /// A struct with each field's offset in a buffer. It needs a field: without one, nothing says that it is laid out.
    pub fn laid_out(&mut self, fields: &[(Ty, u32)]) -> Result<Ty, Error> {
        if fields.is_empty() {
            return Err(Error::Empty);
        }
        self.fields(fields, false)
    }

    /// A struct for a variable. The device lays it out.
    pub fn structure(&mut self, fields: &[Ty]) -> Result<Ty, Error> {
        let members = fields.iter().map(|ty| ty.0).collect();
        self.aggregate(Type::Struct { members, offsets: None, block: false }, false)
    }

    fn fields(&mut self, fields: &[(Ty, u32)], block: bool) -> Result<Ty, Error> {
        let (members, offsets) = fields.iter().map(|(ty, offset)| (ty.0, *offset)).unzip();
        self.aggregate(Type::Struct { members, offsets: Some(offsets), block }, true)
    }

    /// Declares an aggregate once it is known to be right: `Types` works out what it may be used for.
    fn aggregate(&mut self, ty: Type, is_laid_out: bool) -> Result<Ty, Error> {
        if self.types.is_too_large(&ty) {
            return Err(Error::TooLarge);
        }
        let mut parts = match &ty {
            Type::Array { of, .. } => std::slice::from_ref(of),
            Type::Struct { members, .. } => members.as_slice(),
            _ => &[],
        }
        .iter();
        if is_laid_out {
            self.types.lay_out(&ty).ok_or(Error::NoLayout)?;
        } else if !parts.all(|&part| self.types.is_plain(part)) {
            return Err(Error::HasLayout);
        }
        self.declare(ty).map(Ty)
    }

    /// The constant of a scalar type with these bits. An int's sign isn't extended: -1 as 32 bits is `u32::MAX`.
    pub fn constant(&mut self, num: Num, bits: u64) -> Result<Value, Error> {
        if num.lanes != 1 {
            return Err(Error::NoSuchType);
        }
        if bits.checked_shr(num.bits.into()).is_some_and(|rest| rest != 0) {
            return Err(Error::ConstantTooWide);
        }
        let ty = self.num(num)?.0;
        let (low, high) = (low_word(bits), low_word(bits >> 32));
        let words = if num.bits == 64 { vec![low, high] } else { vec![low] };
        match (num.kind, low) {
            (Kind::Bool, 0) => self.constant_once(Op::ConstantFalse, ty, words, false),
            (Kind::Bool, _) => self.constant_once(Op::ConstantTrue, ty, words, false),
            (kind, _) => {
                let value = self.constant_once(Op::Constant, ty, words, true)?;
                if kind == Kind::Int {
                    self.ints.insert(value.0, bits);
                }
                Ok(value)
            }
        }
    }

    /// The constant vector with these constant lanes.
    pub fn constant_vector(&mut self, lanes: &[Value]) -> Result<Value, Error> {
        // What is visible everywhere and is a number is a constant.
        let num = self.vector_of(lanes, |row| row.scope == EVERYWHERE)?;
        let ty = self.num(num)?.0;
        self.constant_once(Op::ConstantComposite, ty, lanes.iter().map(|lane| lane.0).collect(), true)
    }

    /// The type of a vector with these lanes, all of them visible.
    pub(super) fn vector_of(&self, lanes: &[Value], is_visible: impl Fn(Row) -> bool) -> Result<Num, Error> {
        let rows = lanes.iter().map(|&lane| self.row(lane).filter(|&row| is_visible(row)));
        let rows = rows.collect::<Option<Vec<_>>>().ok_or(Error::OutOfScope)?;
        let mut nums = rows.iter().map(|row| self.types.num(row.ty));
        let first = nums.next().flatten().filter(|num| num.lanes == 1);
        let vector = first.zip(u8::try_from(lanes.len()).ok()).map(|(num, lanes)| num.lanes(lanes));
        vector.filter(|v| v.lanes > 1 && v.is_known() && nums.all(|num| num == first)).ok_or(Error::WrongType(Op::CompositeConstruct))
    }

    fn constant_once(&mut self, op: Op, ty: u32, words: Vec<u32>, has_operands: bool) -> Result<Value, Error> {
        let key = (ty, words);
        if let Some(&id) = self.constants.get(&key) {
            return Ok(Value(id));
        }
        let id = self.id();
        let operands = if has_operands { key.1.as_slice() } else { &[] };
        emit(&mut self.globals, op, &[&[ty, id], operands].concat())?;
        self.constants.insert(key, id);
        Ok(self.value(id, ty, EVERYWHERE, false))
    }

    pub(super) fn value(&mut self, id: u32, ty: u32, scope: u32, is_writable: bool) -> Value {
        self.values.insert(id, Row { ty, scope, is_writable });
        Value(id)
    }

    pub(super) fn row(&self, value: Value) -> Option<Row> {
        self.values.get(&value.0).copied()
    }

    /// The value of a constant int.
    pub(super) fn int(&self, value: Value) -> Option<u64> {
        self.ints.get(&value.0).copied()
    }

    /// A variable outside functions, and the type of its address.
    fn variable(&mut self, storage: Storage, ty: u32, is_writable: bool) -> Result<Value, Error> {
        if self.variables == limit::GLOBALS {
            return Err(Error::TooLarge);
        }
        self.variables += 1;
        let pointer = self.declare(Type::Pointer { storage, to: ty })?;
        let id = self.id();
        emit(&mut self.globals, Op::Variable, &[pointer, id, storage as u32])?;
        Ok(self.value(id, pointer, EVERYWHERE, is_writable))
    }

    /// Buffer `binding` of descriptor set `set`: as many elements as the buffer has room for, `stride` bytes apart.
    /// The value is the address of a struct whose only field is the slice.
    pub fn buffer(&mut self, set: u32, binding: u32, of: Ty, stride: u32, access: Access) -> Result<Value, Error> {
        if self.bindings.contains(&(set, binding)) {
            return Err(Error::Twice);
        }
        let slice = self.aggregate(Type::Slice { of: of.0, stride: Some(stride) }, true)?;
        let (small, medium) = self.types.small(of.0);
        self.need_small(small.then_some(Capability::StorageBuffer8BitAccess), medium.then_some(Capability::StorageBuffer16BitAccess))?;
        let block = self.fields(&[(slice, 0)], true)?;
        let variable = self.variable(Storage::StorageBuffer, block.0, access == Access::ReadWrite)?;
        decorate(&mut self.decorations, variable.0, Decoration::DescriptorSet, set)?;
        decorate(&mut self.decorations, variable.0, Decoration::Binding, binding)?;
        if access == Access::ReadOnly {
            decorate(&mut self.decorations, variable.0, Decoration::NonWritable, 0)?;
        }
        self.bindings.insert((set, binding));
        Ok(variable)
    }

    fn need_small(&mut self, small: Option<Capability>, medium: Option<Capability>) -> Result<(), Error> {
        small.into_iter().chain(medium).try_for_each(|capability| self.need(capability))
    }

    /// The push constants, with each field's offset: the address of a struct. Every device has 128 bytes of them;
    /// more depends on the device, which isn't checked here.
    pub fn push_constants(&mut self, fields: &[(Ty, u32)]) -> Result<Value, Error> {
        if self.has_push_constants {
            return Err(Error::Twice);
        }
        if fields.is_empty() {
            return Err(Error::Empty);
        }
        let block = self.fields(fields, true)?;
        let (small, medium) = self.types.small(block.0);
        self.need_small(small.then_some(Capability::StoragePushConstant8), medium.then_some(Capability::StoragePushConstant16))?;
        self.has_push_constants = true;
        self.variable(Storage::PushConstant, block.0, false)
    }

    /// Memory that the work items of one group share. It starts with any value.
    pub fn workgroup(&mut self, ty: Ty) -> Result<Value, Error> {
        if !self.types.is_plain(ty.0) {
            return Err(Error::HasLayout);
        }
        self.variable(Storage::Workgroup, ty.0, true)
    }

    pub(super) fn input(&mut self, builtin: BuiltIn) -> Result<Value, Error> {
        if let Some((_, id)) = self.inputs.iter().find(|input| input.0 == builtin) {
            return Ok(Value(*id));
        }
        let ty = self.num(builtin.num())?;
        let variable = self.variable(Storage::Input, ty.0, false)?;
        decorate(&mut self.decorations, variable.0, Decoration::BuiltIn, builtin as u32)?;
        self.inputs.push((builtin, variable.0));
        Ok(variable)
    }

    /// Asks the device to keep `rule` for every float of `bits` bits. A device may support a rule for one width and
    /// not for another, so whoever calls this has to know.
    pub fn float_rule(&mut self, rule: FloatRule, bits: u8) -> Result<(), Error> {
        if !matches!(bits, 16 | 32 | 64) {
            return Err(Error::NoSuchType);
        }
        self.need(rule.capability())?;
        self.float_rules.insert((rule, bits));
        Ok(())
    }

    /// The kernel, in work groups of this size. A module has one.
    pub fn kernel(&mut self, name: &str, size: [u32; 3]) -> Result<Function<'_>, Error> {
        if self.kernel.is_some() {
            return Err(Error::Twice);
        }
        if name.is_empty() || name.contains('\0') {
            return Err(Error::BadName);
        }
        if name.len() > limit::NAME_BYTES {
            return Err(Error::TooLarge);
        }
        if size.contains(&0) {
            return Err(Error::Empty);
        }
        Function::new(self, &[], None, Some((name.to_owned(), size)))
    }

    /// A function the kernel can call. It takes and gives scalars and vectors: a pointer into a buffer can't be passed.
    /// It can be called once it is finished, so nothing can call itself, which SPIR-V doesn't allow.
    pub fn function(&mut self, takes: &[Ty], returns: Option<Ty>) -> Result<Function<'_>, Error> {
        if takes.len() > limit::PARAMETERS {
            return Err(Error::TooLarge);
        }
        if !takes.iter().chain(&returns).all(|ty| self.types.num(ty.0).is_some()) {
            return Err(Error::WrongType(Op::Function));
        }
        Function::new(self, takes, returns, None)
    }

    pub(super) fn set_kernel(&mut self, id: u32, (name, size): (String, [u32; 3])) {
        self.kernel = Some((id, name, size));
    }

    /// The module, in the order SPIR-V wants.
    pub fn finish(self) -> Result<Spirv, Error> {
        let (kernel, name, size) = self.kernel.ok_or(Error::NoKernel)?;
        if self.next > limit::BOUND {
            return Err(Error::TooLarge);
        }
        let mut words = vec![MAGIC, VERSION, 0, self.next, 0];
        debug_assert_eq!(words.len(), HEADER);
        for capability in &self.used {
            emit(&mut words, Op::Capability, &[*capability as u32])?;
        }
        let extensions: BTreeSet<_> = self.used.iter().filter_map(|capability| capability.extension()).collect();
        for extension in extensions {
            emit(&mut words, Op::Extension, &string(extension))?;
        }
        emit(&mut words, Op::MemoryModel, &[LOGICAL, GLSL450])?;
        let inputs: Vec<_> = self.inputs.iter().map(|input| input.1).collect();
        emit(&mut words, Op::EntryPoint, &[&[GL_COMPUTE, kernel], string(&name).as_slice(), &inputs].concat())?;
        emit(&mut words, Op::ExecutionMode, &[&[kernel, Mode::LocalSize as u32], size.as_slice()].concat())?;
        for (rule, bits) in self.float_rules {
            emit(&mut words, Op::ExecutionMode, &[kernel, rule as u32, bits.into()])?;
        }
        words.extend(self.decorations);
        words.extend(self.globals);
        let start = words.len();
        words.extend(self.code);
        let byte = |word: u32| u32::try_from(start).ok()?.checked_add(word)?.checked_mul(4);
        let marks = self.marks.iter().map(|mark| Some(Mark { code: byte(mark.code)?, source: mark.source }));
        let marks = marks.collect::<Option<_>>().ok_or(Error::TooLarge)?;
        debug_assert_eq!(super::validate(&words), Ok(()));
        Ok(Spirv { words, marks })
    }
}

pub(super) fn low_word(bits: u64) -> u32 {
    u32::try_from(bits & u64::from(u32::MAX)).unwrap_or_default()
}

pub(super) fn emit(words: &mut Vec<u32>, op: Op, operands: &[u32]) -> Result<(), Error> {
    let len = u16::try_from(operands.len() + 1).map_err(|_| Error::TooLarge)?;
    words.push(u32::from(len) << 16 | op as u32);
    words.extend(operands);
    Ok(())
}

/// `number` is left out for a decoration that takes none.
pub(super) fn decorate(words: &mut Vec<u32>, id: u32, decoration: Decoration, number: u32) -> Result<(), Error> {
    let all = [id, decoration as u32, number];
    emit(words, Op::Decorate, if decoration_numbers(decoration) == 0 { &all[..2] } else { &all })
}

/// UTF-8 with a zero byte after it, then zeros to the end of the word.
fn string(text: &str) -> Vec<u32> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize((bytes.len() / 4 + 1) * 4, 0);
    bytes.as_chunks().0.iter().map(|&word| u32::from_le_bytes(word)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_with_more_ids_than_the_limit_is_an_error() {
        let with = |next| {
            let mut module = Module::new([]);
            module.kernel("k", [1, 1, 1])?.finish()?;
            module.next = next;
            // Counting on can't wrap around to an id that is there.
            assert!(module.id() <= module.next);
            module.next = next;
            module.finish()
        };
        assert_eq!(with(limit::BOUND + 1), Err(Error::TooLarge));
        assert_eq!(with(u32::MAX), Err(Error::TooLarge));
    }
}
