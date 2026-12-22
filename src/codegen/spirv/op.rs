//! The part of SPIR-V that rok writes: its instructions and names, with their numbers from the SPIR-V
//! specification's binary form (docs/inspiration.md, T3), and what each arithmetic instruction takes and gives.

/// What an operand is, so one table can read, check and print every instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operand {
    /// The id of the result's type.
    Type,
    Result,
    Id,
    Ids,
    Number,
    Numbers,
    Text,
    /// A constant's bits: one word or two, as its type says.
    Bits,
    Name(Names),
    /// A decoration, and what it takes.
    Decoration,
    /// An execution mode, and what it takes.
    Mode,
}

/// The lists of names in SPIR-V that an operand can come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Names {
    Capability,
    Addressing,
    Memory,
    Model,
    Storage,
    BuiltIn,
    /// Hints and flags, of which rok uses none.
    Control,
}

/// Each row is an instruction, its number and its operands, a letter each. In the order of the numbers.
macro_rules! instructions {
    ($($name:ident = $number:literal $operands:literal,)*) => {
        /// An instruction, by its name in the specification without `Op`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Op {
            $(#[doc = concat!("`Op", stringify!($name), "`")] $name = $number,)*
        }

        const INSTRUCTIONS: &[(Op, &str, &str)] = &[$((Op::$name, concat!("Op", stringify!($name)), $operands),)*];
    };
}

instructions! {
    Extension = 10 "s",
    MemoryModel = 14 "am",
    EntryPoint = 15 "xisI",
    ExecutionMode = 16 "ie",
    Capability = 17 "c",
    TypeVoid = 19 "r",
    TypeBool = 20 "r",
    TypeInt = 21 "r##",
    TypeFloat = 22 "r#",
    TypeVector = 23 "ri#",
    TypeArray = 28 "rii",
    TypeRuntimeArray = 29 "ri",
    TypeStruct = 30 "rI",
    TypePointer = 32 "rSi",
    TypeFunction = 33 "riI",
    ConstantTrue = 41 "tr",
    ConstantFalse = 42 "tr",
    Constant = 43 "trv",
    ConstantComposite = 44 "trI",
    Function = 54 "tr-i",
    FunctionParameter = 55 "tr",
    FunctionEnd = 56 "",
    FunctionCall = 57 "triI",
    Variable = 59 "trS",
    Load = 61 "tri",
    Store = 62 "ii",
    AccessChain = 65 "triI",
    ArrayLength = 68 "tri#",
    Decorate = 71 "id",
    MemberDecorate = 72 "i#d",
    CompositeConstruct = 80 "trI",
    CompositeExtract = 81 "triN",
    ConvertFToU = 109 "tri",
    ConvertFToS = 110 "tri",
    ConvertSToF = 111 "tri",
    ConvertUToF = 112 "tri",
    UConvert = 113 "tri",
    SConvert = 114 "tri",
    FConvert = 115 "tri",
    Bitcast = 124 "tri",
    SNegate = 126 "tri",
    FNegate = 127 "tri",
    IAdd = 128 "trii",
    FAdd = 129 "trii",
    ISub = 130 "trii",
    FSub = 131 "trii",
    IMul = 132 "trii",
    FMul = 133 "trii",
    UDiv = 134 "trii",
    SDiv = 135 "trii",
    FDiv = 136 "trii",
    UMod = 137 "trii",
    SRem = 138 "trii",
    LogicalEqual = 164 "trii",
    LogicalNotEqual = 165 "trii",
    LogicalOr = 166 "trii",
    LogicalAnd = 167 "trii",
    LogicalNot = 168 "tri",
    Select = 169 "triii",
    IEqual = 170 "trii",
    INotEqual = 171 "trii",
    UGreaterThan = 172 "trii",
    SGreaterThan = 173 "trii",
    UGreaterThanEqual = 174 "trii",
    SGreaterThanEqual = 175 "trii",
    ULessThan = 176 "trii",
    SLessThan = 177 "trii",
    ULessThanEqual = 178 "trii",
    SLessThanEqual = 179 "trii",
    FOrdEqual = 180 "trii",
    FUnordNotEqual = 183 "trii",
    FOrdLessThan = 184 "trii",
    FOrdGreaterThan = 186 "trii",
    FOrdLessThanEqual = 188 "trii",
    FOrdGreaterThanEqual = 190 "trii",
    ShiftRightLogical = 194 "trii",
    ShiftRightArithmetic = 195 "trii",
    ShiftLeftLogical = 196 "trii",
    BitwiseOr = 197 "trii",
    BitwiseXor = 198 "trii",
    BitwiseAnd = 199 "trii",
    Not = 200 "tri",
    ControlBarrier = 224 "iii",
    LoopMerge = 246 "ii-",
    SelectionMerge = 247 "i-",
    Label = 248 "r",
    Branch = 249 "i",
    BranchConditional = 250 "iii",
    Return = 253 "",
    ReturnValue = 254 "i",
    Unreachable = 255 "",
}

impl Op {
    pub(super) fn from_number(number: u16) -> Option<Self> {
        let row = INSTRUCTIONS.binary_search_by_key(&number, |row| row.0 as u16).ok()?;
        INSTRUCTIONS.get(row).map(|row| row.0)
    }

    fn row(self) -> (&'static str, &'static str) {
        let row = INSTRUCTIONS.binary_search_by_key(&(self as u16), |row| row.0 as u16).ok();
        row.and_then(|i| INSTRUCTIONS.get(i)).map_or(("", ""), |row| (row.1, row.2))
    }

    /// The name in the specification.
    pub fn name(self) -> &'static str {
        self.row().0
    }

    pub(super) fn operands(self) -> impl Iterator<Item = Operand> {
        self.row().1.bytes().map(|letter| match letter {
            b't' => Operand::Type,
            b'r' => Operand::Result,
            b'i' => Operand::Id,
            b'I' => Operand::Ids,
            b'N' => Operand::Numbers,
            b's' => Operand::Text,
            b'v' => Operand::Bits,
            b'd' => Operand::Decoration,
            b'e' => Operand::Mode,
            b'c' => Operand::Name(Names::Capability),
            b'a' => Operand::Name(Names::Addressing),
            b'm' => Operand::Name(Names::Memory),
            b'x' => Operand::Name(Names::Model),
            b'S' => Operand::Name(Names::Storage),
            b'-' => Operand::Name(Names::Control),
            // `#`
            _ => Operand::Number,
        })
    }

    /// It ends a block.
    pub(super) fn ends_block(self) -> bool {
        matches!(self, Self::Branch | Self::BranchConditional | Self::Return | Self::ReturnValue | Self::Unreachable)
    }

    /// Its float result must not be fused or reordered with others, unless the program says it may.
    pub(super) fn contracts(self) -> bool {
        matches!(self, Self::FAdd | Self::FSub | Self::FMul | Self::FDiv | Self::FNegate)
    }

    /// The type of the result for operands of these types, for arithmetic, comparisons and `Select`. `None`: it
    /// doesn't take them.
    pub(super) fn result(self, operands: &[Num]) -> Option<Num> {
        let (&first, rest) = operands.split_first()?;
        let same = rest.iter().all(|n| *n == first);
        let bools = Num { kind: Kind::Bool, bits: 1, lanes: first.lanes };
        let (kind, count, result) = match self {
            Self::IAdd
            | Self::ISub
            | Self::IMul
            | Self::UDiv
            | Self::SDiv
            | Self::UMod
            | Self::SRem
            | Self::ShiftRightLogical
            | Self::ShiftRightArithmetic
            | Self::ShiftLeftLogical
            | Self::BitwiseOr
            | Self::BitwiseXor
            | Self::BitwiseAnd => (Kind::Int, 2, first),
            Self::SNegate | Self::Not => (Kind::Int, 1, first),
            Self::FAdd | Self::FSub | Self::FMul | Self::FDiv => (Kind::Float, 2, first),
            Self::FNegate => (Kind::Float, 1, first),
            Self::LogicalEqual | Self::LogicalNotEqual | Self::LogicalOr | Self::LogicalAnd => (Kind::Bool, 2, first),
            Self::LogicalNot => (Kind::Bool, 1, first),
            Self::IEqual
            | Self::INotEqual
            | Self::UGreaterThan
            | Self::SGreaterThan
            | Self::UGreaterThanEqual
            | Self::SGreaterThanEqual
            | Self::ULessThan
            | Self::SLessThan
            | Self::ULessThanEqual
            | Self::SLessThanEqual => (Kind::Int, 2, bools),
            Self::FOrdEqual
            | Self::FUnordNotEqual
            | Self::FOrdLessThan
            | Self::FOrdGreaterThan
            | Self::FOrdLessThanEqual
            | Self::FOrdGreaterThanEqual => (Kind::Float, 2, bools),
            Self::Select => {
                return match rest {
                    [a, b] if a == b && first == (Num { kind: Kind::Bool, bits: 1, lanes: a.lanes }) => Some(*a),
                    _ => None,
                };
            }
            _ => return None,
        };
        (same && first.kind == kind && operands.len() == count).then_some(result)
    }

    /// Whether this conversion turns `from` into `to`.
    pub(super) fn converts(self, from: Num, to: Num) -> bool {
        let kinds = match self {
            Self::ConvertFToU | Self::ConvertFToS => (Kind::Float, Kind::Int),
            Self::ConvertSToF | Self::ConvertUToF => (Kind::Int, Kind::Float),
            Self::UConvert | Self::SConvert if from.bits != to.bits => (Kind::Int, Kind::Int),
            Self::FConvert if from.bits != to.bits => (Kind::Float, Kind::Float),
            // Between ints of one width there is nothing to do: they are one type.
            Self::Bitcast if from.bits == to.bits && from.kind != to.kind && from.kind != Kind::Bool && to.kind != Kind::Bool => {
                (from.kind, to.kind)
            }
            _ => return false,
        };
        (from.kind, to.kind) == kinds && from.lanes == to.lanes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Bool,
    /// Signed or not is in the instruction, not in the type: `SDiv` and `UDiv` take the same ints.
    Int,
    Float,
}

/// A scalar or a vector: kind, bits and lanes, as in rok's MIR (docs/design.md, choice 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Num {
    pub kind: Kind,
    /// Of one lane. 1 for `bool`, which has no size in memory.
    pub bits: u8,
    /// 1 for a scalar, 2 to 4 for a vector.
    pub lanes: u8,
}

impl Num {
    pub const BOOL: Self = Self { kind: Kind::Bool, bits: 1, lanes: 1 };
    pub const I8: Self = Self::int(8);
    pub const I16: Self = Self::int(16);
    pub const I32: Self = Self::int(32);
    pub const I64: Self = Self::int(64);
    pub const F16: Self = Self::float(16);
    pub const F32: Self = Self::float(32);
    pub const F64: Self = Self::float(64);

    const fn int(bits: u8) -> Self {
        Self { kind: Kind::Int, bits, lanes: 1 }
    }

    const fn float(bits: u8) -> Self {
        Self { kind: Kind::Float, bits, lanes: 1 }
    }

    /// A vector of this scalar.
    #[must_use]
    pub const fn lanes(self, lanes: u8) -> Self {
        Self { lanes, ..self }
    }

    pub(super) fn is_known(self) -> bool {
        let bits = match self.kind {
            Kind::Bool => self.bits == 1,
            Kind::Int => matches!(self.bits, 8 | 16 | 32 | 64),
            Kind::Float => matches!(self.bits, 16 | 32 | 64),
        };
        bits && matches!(self.lanes, 1..=4)
    }

    /// What a module that computes with it has to declare.
    pub(super) fn capability(self) -> Option<Capability> {
        match (self.kind, self.bits) {
            (Kind::Int, 8) => Some(Capability::Int8),
            (Kind::Int, 16) => Some(Capability::Int16),
            (Kind::Int, 64) => Some(Capability::Int64),
            (Kind::Float, 16) => Some(Capability::Float16),
            (Kind::Float, 64) => Some(Capability::Float64),
            _ => None,
        }
    }
}

/// A list of names with their numbers. Any other number is refused when a module is read.
macro_rules! names {
    ($(#[$doc:meta])* $see:vis $list:ident { $($(#[$note:meta])* $name:ident = $number:literal,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $see enum $list {
            $($(#[$note])* $name = $number,)*
        }

        impl $list {
            pub(super) fn from_number(number: u32) -> Option<Self> {
                match number {
                    $($number => Some(Self::$name),)*
                    _ => None,
                }
            }

            /// The name in the specification.
            $see fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($name),)*
                }
            }
        }
    };
}

names! {
    /// What a device has to support for a module to run on it. `Shader` is always declared.
    pub Capability {
        Shader = 1,
        Float16 = 9,
        Float64 = 10,
        Int64 = 11,
        Int16 = 22,
        Int8 = 39,
        StorageBuffer16BitAccess = 4433,
        StoragePushConstant16 = 4435,
        StorageBuffer8BitAccess = 4448,
        StoragePushConstant8 = 4450,
        DenormPreserve = 4464,
        SignedZeroInfNanPreserve = 4466,
        RoundingModeRTE = 4467,
    }
}

impl Capability {
    /// The extension that brings it to SPIR-V 1.3.
    pub(super) fn extension(self) -> Option<&'static str> {
        match self {
            Self::StorageBuffer8BitAccess | Self::StoragePushConstant8 => Some("SPV_KHR_8bit_storage"),
            Self::DenormPreserve | Self::SignedZeroInfNanPreserve | Self::RoundingModeRTE => Some("SPV_KHR_float_controls"),
            _ => None,
        }
    }
}

names! {
    /// Where a pointer points: what rok calls an address space.
    pub Storage {
        /// A built-in value, such as which work item this is.
        Input = 1,
        /// Shared by the work items of one group.
        Workgroup = 4,
        /// One call's own.
        Function = 7,
        /// A few bytes that come with the dispatch.
        PushConstant = 9,
        /// A buffer.
        StorageBuffer = 12,
    }
}

names! {
    pub BuiltIn {
        NumWorkgroups = 24,
        WorkgroupId = 26,
        LocalInvocationId = 27,
        GlobalInvocationId = 28,
        LocalInvocationIndex = 29,
    }
}

impl BuiltIn {
    pub(super) fn num(self) -> Num {
        if self == Self::LocalInvocationIndex { Num::I32 } else { Num::I32.lanes(3) }
    }
}

names! {
    pub(super) Decoration {
        Block = 2,
        ArrayStride = 6,
        BuiltIn = 11,
        NonWritable = 24,
        Binding = 33,
        DescriptorSet = 34,
        Offset = 35,
        NoContraction = 42,
    }
}

names! {
    pub(super) Mode {
        LocalSize = 17,
        DenormPreserve = 4459,
        SignedZeroInfNanPreserve = 4461,
        RoundingModeRTE = 4462,
    }
}

names! {
    /// What a device has to keep of the IEEE rules for one width of float. Without any, it may flush the
    /// smallest numbers to zero, ignore infinities and NaN, and round either way.
    pub FloatRule {
        DenormPreserve = 4459,
        SignedZeroInfNanPreserve = 4461,
        RoundingModeRTE = 4462,
    }
}

impl FloatRule {
    pub(super) fn capability(self) -> Capability {
        match self {
            Self::DenormPreserve => Capability::DenormPreserve,
            Self::SignedZeroInfNanPreserve => Capability::SignedZeroInfNanPreserve,
            Self::RoundingModeRTE => Capability::RoundingModeRTE,
        }
    }
}

/// How many numbers follow a decoration that isn't `BuiltIn`.
pub(super) fn decoration_numbers(decoration: Decoration) -> usize {
    match decoration {
        Decoration::Block | Decoration::NonWritable | Decoration::NoContraction => 0,
        Decoration::ArrayStride | Decoration::BuiltIn | Decoration::Binding | Decoration::DescriptorSet | Decoration::Offset => 1,
    }
}

pub(super) fn mode_numbers(mode: Mode) -> usize {
    if mode == Mode::LocalSize { 3 } else { 1 }
}

/// The name of number `n` in a list.
pub(super) fn name_of(list: Names, n: u32) -> Option<&'static str> {
    match list {
        Names::Capability => Capability::from_number(n).map(Capability::name),
        Names::Storage => Storage::from_number(n).map(Storage::name),
        Names::BuiltIn => BuiltIn::from_number(n).map(BuiltIn::name),
        Names::Addressing => (n == LOGICAL).then_some("Logical"),
        Names::Memory => (n == GLSL450).then_some("GLSL450"),
        Names::Model => (n == GL_COMPUTE).then_some("GLCompute"),
        Names::Control => (n == 0).then_some("None"),
    }
}

/// SPIR-V's own limits (its section 2.17), which every device and validator may hold a module to.
pub(super) mod limit {
    /// One more than the largest id.
    pub(in super::super) const BOUND: u32 = 4_194_303;
    pub(in super::super) const NAME_BYTES: usize = 65_535;
    /// Variables outside functions.
    pub(in super::super) const GLOBALS: usize = 65_535;
    /// Variables of one function.
    pub(in super::super) const LOCALS: usize = 524_287;
    pub(in super::super) const PARAMETERS: usize = 255;
    /// Steps of one access.
    pub(in super::super) const STEPS: usize = 255;
    pub(in super::super) const FIELDS: usize = 16_383;
    /// Structs in each other.
    pub(in super::super) const STRUCT_DEPTH: u32 = 255;
    /// Conditions and loops in each other.
    pub(in super::super) const REGION_DEPTH: usize = 1023;
}

/// Pointers are not numbers.
pub(super) const LOGICAL: u32 = 0;
pub(super) const GLSL450: u32 = 1;
pub(super) const GL_COMPUTE: u32 = 5;
/// The scope of a barrier: the work items of one group.
pub(super) const WORKGROUP_SCOPE: u32 = 2;
/// Memory semantics: what the work items wrote before the barrier is seen by all after it, in the group's memory,
pub(super) const GROUP_MEMORY: u32 = 0x108;
/// and in buffers too.
pub(super) const BUFFER_MEMORY: u32 = 0x148;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_are_in_the_order_of_their_numbers() {
        assert!(INSTRUCTIONS.is_sorted_by(|a, b| (a.0 as u16) < b.0 as u16));
        for (op, name, _) in INSTRUCTIONS {
            assert_eq!(Op::from_number(*op as u16), Some(*op));
            assert_eq!(op.name(), *name);
        }
        assert_eq!(Op::from_number(9), None);
    }

    #[test]
    fn arithmetic_takes_equal_operands_of_its_kind() {
        assert_eq!(Op::IAdd.result(&[Num::I32, Num::I32]), Some(Num::I32));
        assert_eq!(Op::IAdd.result(&[Num::I32, Num::I64]), None);
        assert_eq!(Op::IAdd.result(&[Num::F32, Num::F32]), None);
        assert_eq!(Op::IAdd.result(&[Num::I32]), None);
        assert_eq!(Op::FOrdLessThan.result(&[Num::F32.lanes(3); 2]), Some(Num::BOOL.lanes(3)));
        assert_eq!(Op::Select.result(&[Num::BOOL, Num::F32, Num::F32]), Some(Num::F32));
        assert_eq!(Op::Select.result(&[Num::BOOL, Num::F32.lanes(2), Num::F32.lanes(2)]), None);
        assert_eq!(Op::Load.result(&[Num::I32]), None);
    }

    #[test]
    fn conversions_change_what_they_say() {
        assert!(Op::UConvert.converts(Num::I8, Num::I32));
        assert!(!Op::UConvert.converts(Num::I32, Num::I32));
        assert!(!Op::UConvert.converts(Num::BOOL, Num::I32));
        assert!(Op::ConvertSToF.converts(Num::I32, Num::F32));
        assert!(!Op::ConvertSToF.converts(Num::I32.lanes(2), Num::F32));
        assert!(Op::Bitcast.converts(Num::F32, Num::I32));
        assert!(!Op::Bitcast.converts(Num::F64, Num::I32));
    }
}
