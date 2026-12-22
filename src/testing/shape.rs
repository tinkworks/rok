//! What a type's values look like, and drawing one. The type checker's types are turned into shapes
//! (docs/testing.md has the table), so the engine doesn't depend on them.

use super::Undrawable;
use super::tape::Source;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bits {
    B8 = 8,
    B16 = 16,
    B32 = 32,
    B64 = 64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Bool,
    Int {
        signed: bool,
        bits: Bits,
    },
    Struct {
        name: String,
        fields: Vec<Param>,
    },
    Array {
        item: Box<Shape>,
        len: u64,
    },
    Slice(Box<Shape>),
    /// The first variant is the simplest: shrinking goes towards it. `Option` is one, with `None` first.
    Enum(Vec<Variant>),
}

/// A parameter or a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub shape: Shape,
}

impl Param {
    pub fn new(name: &str, shape: Shape) -> Self {
        Self { name: name.to_owned(), shape }
    }
}

/// A variant of an enum, or an operation of a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Shape>,
}

/// A value of a shape. It holds no names: the shape has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    /// Wide enough for both `i64` and `u64`.
    Int(i128),
    /// The fields of a struct, or the items of an array or slice.
    Many(Vec<Value>),
    /// The variant's index and its fields.
    Variant(usize, Vec<Value>),
}

impl Shape {
    pub const I64: Self = Self::Int { signed: true, bits: Bits::B64 };
    pub const U64: Self = Self::Int { signed: false, bits: Bits::B64 };

    pub fn draw(&self, source: &mut Source<'_>) -> Result<Value, Undrawable> {
        match self {
            Self::Bool => source.value(|s| Ok(Value::Bool(s.index(1)? == 1))),
            Self::Int { signed, bits } => source.value(|s| draw_int(*signed, *bits, s)),
            Self::Struct { fields, .. } => source.value(|s| Ok(Value::Many(draw_all(fields, s)?))),
            // No room is made for `len` items ahead: the tape's limit stops a long array.
            Self::Array { item, len } => source.value(|s| {
                let mut items = Vec::new();
                for _ in 0..*len {
                    items.push(item.draw(s)?);
                }
                Ok(Value::Many(items))
            }),
            Self::Slice(item) => {
                let mut items = Vec::new();
                source.list(|s| {
                    items.push(item.draw(s)?);
                    Ok(true)
                })?;
                Ok(Value::Many(items))
            }
            Self::Enum(variants) => {
                let (index, fields) = draw_variant(variants, source)?;
                Ok(Value::Variant(index, fields))
            }
        }
    }

    /// The value as rok would write it.
    pub fn show(&self, value: &Value) -> String {
        match (self, value) {
            (Self::Struct { name, fields }, Value::Many(values)) if !fields.is_empty() => {
                let fields = join(fields.iter().zip(values).map(|(f, v)| format!("{}: {}", f.name, f.shape.show(v))));
                format!("{name} {{ {fields} }}")
            }
            (Self::Struct { name, .. }, _) => format!("{name} {{}}"),
            (Self::Array { item, .. } | Self::Slice(item), Value::Many(values)) => {
                format!("[{}]", join(values.iter().map(|v| item.show(v))))
            }
            (Self::Enum(variants), Value::Variant(index, values)) => {
                variants.get(*index).map_or_else(String::new, |v| if v.fields.is_empty() { v.name.clone() } else { v.show_call(values) })
            }
            (_, Value::Bool(b)) => b.to_string(),
            (_, Value::Int(n)) => n.to_string(),
            // Only for a value of another shape.
            (_, other) => format!("{other:?}"),
        }
    }
}

impl Variant {
    pub fn new(name: &str, fields: Vec<Shape>) -> Self {
        Self { name: name.to_owned(), fields }
    }

    /// `push(1)`, with the parentheses also when there are no fields.
    pub(super) fn show_call(&self, values: &[Value]) -> String {
        format!("{}({})", self.name, join(self.fields.iter().zip(values).map(|(f, v)| f.show(v))))
    }
}

pub(super) fn join(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(", ")
}

pub(super) fn draw_all(params: &[Param], source: &mut Source<'_>) -> Result<Vec<Value>, Undrawable> {
    params.iter().map(|p| p.shape.draw(source)).collect()
}

pub(super) fn draw_variant(variants: &[Variant], source: &mut Source<'_>) -> Result<(usize, Vec<Value>), Undrawable> {
    source.value(|s| {
        let last = variants.len().checked_sub(1).and_then(|n| u64::try_from(n).ok()).ok_or(Undrawable::NoValue)?;
        let index = usize::try_from(s.index(last)?).map_err(|_| Undrawable::NoValue)?;
        let fields = variants[index].fields.iter().map(|f| f.draw(s)).collect::<Result<_, _>>()?;
        Ok((index, fields))
    })
}

/// The distance from 0, then the sign. So -1 is simpler than 2, 1 is simpler than -1, and lowering the first choice
/// moves towards 0 from either side.
fn draw_int(signed: bool, bits: Bits, source: &mut Source<'_>) -> Result<Value, Undrawable> {
    let bits = bits as u32;
    if !signed {
        return Ok(Value::Int(i128::from(source.number(u64::MAX >> (64 - bits))?)));
    }
    let lowest = 1_u64 << (bits - 1);
    let distance = source.number(lowest)?;
    let negative = source.index(1)? == 1;
    // The lowest number has no positive twin: without its sign it is the highest.
    Ok(Value::Int(if negative { -i128::from(distance) } else { i128::from(distance.min(lowest - 1)) }))
}

#[cfg(test)]
mod tests {
    use super::super::tape::{LONGEST, from_text};
    use super::*;

    fn int(signed: bool, bits: Bits) -> Shape {
        Shape::Int { signed, bits }
    }

    fn drawn(shape: &Shape, cases: u32) -> Vec<Value> {
        (0..cases).map(|case| shape.draw(&mut Source::random(1, case)).unwrap()).collect()
    }

    fn from(shape: &Shape, tape: &str) -> String {
        shape.show(&shape.draw(&mut Source::replay(&from_text(tape).unwrap())).unwrap())
    }

    #[test]
    fn integers_stay_in_range_and_reach_its_ends() {
        for bits in [Bits::B8, Bits::B16, Bits::B32, Bits::B64] {
            let n = bits as u32;
            for (signed, low, high) in [(false, 0, (1_i128 << n) - 1), (true, -(1_i128 << (n - 1)), (1_i128 << (n - 1)) - 1)] {
                let values = drawn(&int(signed, bits), 1_000);
                assert!(values.iter().all(|v| matches!(v, Value::Int(i) if (low..=high).contains(i))));
                for edge in [low, low + 1, 0, 1, high - 1, high] {
                    assert!(values.contains(&Value::Int(edge)), "{edge} of {signed} {bits:?}");
                }
            }
        }
    }

    #[test]
    fn lists_are_empty_short_and_long() {
        let lens: Vec<usize> = drawn(&Shape::Slice(Box::new(Shape::Bool)), 1_000)
            .into_iter()
            .map(|v| if let Value::Many(items) = v { items.len() } else { panic!("{v:?}") })
            .collect();
        for len in [0, 1, 2, usize::try_from(LONGEST).unwrap()] {
            assert!(lens.contains(&len), "{len}");
        }
    }

    #[test]
    fn a_list_of_any_depth_can_have_items() {
        fn deepest(value: &Value) -> usize {
            if let Value::Many(items) = value { 1 + items.iter().map(deepest).max().unwrap_or(0) } else { 0 }
        }
        for depth in [2, 5, 8] {
            let shape = (0..depth).fold(Shape::Bool, |item, _| Shape::Slice(Box::new(item)));
            // An item in the innermost list, and not only the lists.
            let full =
                drawn(&shape, 1_000).iter().filter(|v| shape.show(v).contains('e')).inspect(|v| assert_eq!(deepest(v), depth)).count();
            assert!(full >= 20, "{full} at depth {depth}");
        }
    }

    #[test]
    fn values_print_as_rok_writes_them() {
        let point = Shape::Struct {
            name: "P".into(),
            fields: vec![Param::new("x", Shape::I64), Param::new("on", Shape::Array { item: Box::new(Shape::Bool), len: 2 })],
        };
        assert_eq!(from(&point, "((5 1) ((1)))"), "P { x: -5, on: [true, false] }");
        assert_eq!(from(&Shape::Slice(Box::new(Shape::U64)), "([1 (7)] [1])"), "[7, 0]");
        let option = Shape::Enum(vec![Variant::new("None", vec![]), Variant::new("Some", vec![Shape::U64])]);
        assert_eq!(from(&option, ""), "None");
        assert_eq!(from(&option, "(1 (3))"), "Some(3)");
        assert_eq!(from(&Shape::Struct { name: "E".into(), fields: vec![] }, ""), "E {}");
        assert_eq!(from(&Shape::I64, "(9223372036854775808 1)"), "-9223372036854775808");
        assert_eq!(from(&Shape::I64, "(9223372036854775808 0)"), "9223372036854775807");
    }

    #[test]
    fn a_type_without_a_reasonable_value_is_refused() {
        let empty = Shape::Struct { name: "E".into(), fields: vec![] };
        let endless = Shape::Array { item: Box::new(empty), len: u64::MAX };
        assert_eq!(endless.draw(&mut Source::random(1, 1)), Err(Undrawable::TooLarge));
        let deep = (0..1_000).fold(Shape::Bool, |item, _| Shape::Array { item: Box::new(item), len: 1 });
        assert_eq!(deep.draw(&mut Source::random(1, 1)), Err(Undrawable::TooLarge));
        assert_eq!(Shape::Enum(vec![]).draw(&mut Source::random(1, 1)), Err(Undrawable::NoValue));
    }
}
