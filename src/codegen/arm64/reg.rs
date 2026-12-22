//! Registers by type. Number 31 is the stack pointer in some operands and the zero register in others, so an
//! operand says which it takes, and `Reg`, which is neither, goes where either does.

/// x0 to x17 and x19 to x30, or their lower halves. Not x18: it is the system's, and nothing may touch it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Reg(u8);

/// A `Reg` or the zero register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegZr(u8);

/// A `Reg` or the stack pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegSp(u8);

/// Reads as zero, and drops what is written to it.
pub const ZR: RegZr = RegZr(31);
pub const SP: RegSp = RegSp(31);

impl Reg {
    pub const fn new(number: u8) -> Option<Self> {
        if number <= 30 && number != 18 { Some(Self(number)) } else { None }
    }

    pub const fn number(self) -> u8 {
        self.0
    }
}

impl RegZr {
    pub(super) fn field(self) -> u32 {
        self.0.into()
    }
}

impl RegSp {
    pub(super) fn field(self) -> u32 {
        self.0.into()
    }

    /// The register, to compare it with others. The stack pointer is none of them.
    pub(super) fn or_zero(self) -> RegZr {
        RegZr(self.0)
    }
}

impl From<Reg> for RegZr {
    fn from(r: Reg) -> Self {
        Self(r.0)
    }
}

impl From<Reg> for RegSp {
    fn from(r: Reg) -> Self {
        Self(r.0)
    }
}

pub const X0: Reg = Reg(0);
pub const X1: Reg = Reg(1);
pub const X2: Reg = Reg(2);
pub const X3: Reg = Reg(3);
pub const X4: Reg = Reg(4);
pub const X5: Reg = Reg(5);
pub const X6: Reg = Reg(6);
pub const X7: Reg = Reg(7);
pub const X8: Reg = Reg(8);
pub const X9: Reg = Reg(9);
pub const X10: Reg = Reg(10);
pub const X11: Reg = Reg(11);
pub const X12: Reg = Reg(12);
pub const X13: Reg = Reg(13);
pub const X14: Reg = Reg(14);
pub const X15: Reg = Reg(15);
/// The assembler's own, and the linker's between functions.
pub const X16: Reg = Reg(16);
/// The assembler's own, and the linker's between functions.
pub const X17: Reg = Reg(17);
pub const X19: Reg = Reg(19);
pub const X20: Reg = Reg(20);
pub const X21: Reg = Reg(21);
pub const X22: Reg = Reg(22);
pub const X23: Reg = Reg(23);
pub const X24: Reg = Reg(24);
pub const X25: Reg = Reg(25);
pub const X26: Reg = Reg(26);
pub const X27: Reg = Reg(27);
pub const X28: Reg = Reg(28);
/// The frame pointer, x29.
pub const FP: Reg = Reg(29);
/// The return address, x30.
pub const LR: Reg = Reg(30);
