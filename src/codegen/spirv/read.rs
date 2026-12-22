//! Reads a module's words back into instructions. It knows only those rok writes, and refuses the rest.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::fmt;

use super::op::{Decoration, Mode, Names, Op, Operand, decoration_numbers, limit, mode_numbers, name_of};
use super::{HEADER, MAGIC, VERSION};

/// Why a module isn't one rok could have written, and where. SPIR-V may still allow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    /// The word its instruction starts at.
    pub word: usize,
    pub what: &'static str,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "word {}: {}", self.word, self.what)
    }
}

impl std::error::Error for Invalid {}

#[derive(Clone, Debug)]
pub(super) struct Instruction<'a> {
    /// The word it starts at.
    pub(super) at: usize,
    pub(super) op: Op,
    pub(super) fields: Vec<(Operand, &'a [u32])>,
}

impl<'a> Instruction<'a> {
    fn first(&self, kind: Operand) -> Option<u32> {
        self.fields.iter().find(|field| field.0 == kind)?.1.first().copied()
    }

    pub(super) fn ty(&self) -> Option<u32> {
        self.first(Operand::Type)
    }

    pub(super) fn result(&self) -> Option<u32> {
        self.first(Operand::Result)
    }

    /// The words of operand `n` after the result and its type. None for a list that is empty or an operand there isn't.
    pub(super) fn field(&self, n: usize) -> &'a [u32] {
        let mut rest = self.fields.iter().filter(|field| !matches!(field.0, Operand::Type | Operand::Result));
        rest.nth(n).map_or(&[], |field| field.1)
    }

    /// The first word of operand `n`, or 0.
    pub(super) fn word(&self, n: usize) -> u32 {
        self.field(n).first().copied().unwrap_or_default()
    }

    /// The ids it uses, its type's included.
    pub(super) fn uses(&self) -> impl Iterator<Item = u32> + '_ {
        let ids = self.fields.iter().filter(|field| matches!(field.0, Operand::Type | Operand::Id | Operand::Ids));
        ids.flat_map(|field| field.1.iter().copied())
    }

    pub(super) fn error<T>(&self, what: &'static str) -> Result<T, Invalid> {
        Err(Invalid { word: self.at, what })
    }
}

/// The module's instructions, each with the operands its row asks for, and with ids below the module's bound.
pub(super) fn read(words: &[u32]) -> Result<Vec<Instruction<'_>>, Invalid> {
    let header = |what| Invalid { word: 0, what };
    let Some((&[magic, version, _, bound, schema], mut rest)) = words.split_first_chunk::<HEADER>() else {
        return Err(header("too short for a header"));
    };
    if magic != MAGIC {
        return Err(header("not a SPIR-V module in this machine's byte order"));
    }
    if version != VERSION || schema != 0 {
        return Err(header("not SPIR-V 1.3"));
    }
    // Each id has an instruction, so a larger bound is a mistake, and tables by id stay small.
    if bound as usize > words.len() {
        return Err(header("the bound is larger than the module"));
    }
    if bound > limit::BOUND {
        return Err(header("more ids than SPIR-V's limit"));
    }
    let mut all = Vec::new();
    while let Some(&first) = rest.first() {
        let at = words.len().saturating_sub(rest.len());
        let error = |what| Invalid { word: at, what };
        let (len, number) = (first >> 16, u16::try_from(first & 0xffff).unwrap_or_default());
        let (instruction, after) = rest.split_at_checked(len as usize).ok_or(error("the instruction ends after the module"))?;
        let operands = instruction.get(1..).ok_or(error("an instruction of no words"))?;
        let op = Op::from_number(number).ok_or(error("an instruction rok doesn't write"))?;
        let fields = fields(op, operands).ok_or(error("the operands don't fit the instruction"))?;
        let instruction = Instruction { at, op, fields };
        if instruction.uses().chain(instruction.result()).any(|id| id == 0 || id >= bound) {
            return Err(error("an id outside the bound"));
        }
        all.push(instruction);
        rest = after;
    }
    Ok(all)
}

/// The operands, one entry each. `None` when there are too few, too many, or a name rok doesn't use.
fn fields(op: Op, mut words: &[u32]) -> Option<Vec<(Operand, &[u32])>> {
    let mut all = Vec::new();
    for operand in op.operands() {
        let first = words.first().copied();
        let len = match operand {
            Operand::Type | Operand::Result | Operand::Id | Operand::Number => 1,
            Operand::Ids | Operand::Numbers => words.len(),
            Operand::Bits if words.len() <= 2 => words.len().max(1),
            Operand::Bits => return None,
            Operand::Text => words.iter().position(|word| word.to_le_bytes().contains(&0))?.checked_add(1)?,
            Operand::Name(names) => {
                name_of(names, first?)?;
                1
            }
            Operand::Decoration => {
                let decoration = Decoration::from_number(first?)?;
                if decoration == Decoration::BuiltIn {
                    name_of(Names::BuiltIn, *words.get(1)?)?;
                }
                decoration_numbers(decoration).checked_add(1)?
            }
            Operand::Mode => mode_numbers(Mode::from_number(first?)?).checked_add(1)?,
        };
        let (field, rest) = words.split_at_checked(len)?;
        all.push((operand, field));
        words = rest;
    }
    words.is_empty().then_some(all)
}

/// The text in these words, up to its zero byte.
pub(super) fn string(words: &[u32]) -> Option<String> {
    let mut bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    bytes.truncate(bytes.iter().position(|&byte| byte == 0)?);
    String::from_utf8(bytes).ok()
}
