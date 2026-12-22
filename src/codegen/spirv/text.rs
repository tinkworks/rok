//! A module as text, for tests and people: an instruction a line, in the form `spirv-dis --raw-id` gives.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::HashMap;

use super::op::{Decoration, Mode, Names, Op, Operand, name_of};
use super::read::{Invalid, read, string};

/// The module as text. It needn't be valid, only made of instructions rok knows.
pub fn text(words: &[u32]) -> Result<String, Invalid> {
    let all = read(words)?;
    let numbers = all.iter().filter(|i| matches!(i.op, Op::TypeInt | Op::TypeFloat));
    let numbers: HashMap<_, _> = numbers.filter_map(|i| Some((i.result()?, (i.op, i.word(0))))).collect();
    let mut out = String::new();
    for i in &all {
        if let Some(id) = i.result() {
            out.push_str(&format!("%{id} = "));
        }
        out.push_str(i.op.name());
        let ty = i.ty().and_then(|ty| numbers.get(&ty)).copied();
        for part in i.fields.iter().flat_map(|(operand, words)| parts(*operand, words, ty)) {
            out.push(' ');
            out.push_str(&part);
        }
        out.push('\n');
    }
    Ok(out)
}

/// One operand. `ty` is the number type of the instruction's result.
fn parts(operand: Operand, words: &[u32], ty: Option<(Op, u32)>) -> Vec<String> {
    let first = words.first().copied().unwrap_or_default();
    let named = |name: Option<&str>| name.unwrap_or("?").to_owned();
    let numbers = |from: usize| words.iter().skip(from).map(u32::to_string);
    match operand {
        Operand::Result => Vec::new(),
        Operand::Type | Operand::Id | Operand::Ids => words.iter().map(|id| format!("%{id}")).collect(),
        Operand::Number | Operand::Numbers => numbers(0).collect(),
        Operand::Text => vec![format!("{:?}", string(words).unwrap_or_default())],
        Operand::Name(list) => vec![named(name_of(list, first))],
        Operand::Bits => vec![constant(ty, words)],
        Operand::Mode => [named(Mode::from_number(first).map(Mode::name))].into_iter().chain(numbers(1)).collect(),
        Operand::Decoration if first == Decoration::BuiltIn as u32 => {
            vec!["BuiltIn".to_owned(), named(words.get(1).and_then(|&n| name_of(Names::BuiltIn, n)))]
        }
        Operand::Decoration => [named(Decoration::from_number(first).map(Decoration::name))].into_iter().chain(numbers(1)).collect(),
    }
}

/// A constant. A float that isn't a plain number, and one of 16 bits, is given by its bits.
fn constant(ty: Option<(Op, u32)>, words: &[u32]) -> String {
    let all = words.iter().rev().fold(0u64, |all, &word| all << 32 | u64::from(word));
    let low = words.first().copied().unwrap_or_default();
    match ty {
        Some((Op::TypeFloat, 32)) if f32::from_bits(low).is_finite() => f32::from_bits(low).to_string(),
        Some((Op::TypeFloat, 64)) if f64::from_bits(all).is_finite() => f64::from_bits(all).to_string(),
        Some((Op::TypeFloat, _)) => format!("{all:#x}"),
        _ => all.to_string(),
    }
}
