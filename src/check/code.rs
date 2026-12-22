//! What can be wrong with a definition: one table of codes, and a diagnostic that names its place by node.

use crate::query::{DefId, Namespace};
use crate::syntax::NodeId;

macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $code:literal, $title:literal;)*) => {
        /// Every error of resolution and type checking. A code keeps its meaning for ever: a new error
        /// gets a new one, and one that goes away leaves its number unused.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Code {
            $($(#[$doc])* $name,)*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$name,)*];

            /// As it is shown and searched for: `R0201`. The letter is not rustc's, whose `E0201` means something else.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$name => $code,)*
                }
            }

            /// What is wrong, in general.
            pub fn title(self) -> &'static str {
                match self {
                    $(Code::$name => $title,)*
                }
            }
        }
    };
}

codes! {
    // Names.
    UnknownName = "R0101", "no variable or function has this name";
    UnknownType = "R0102", "no type has this name";
    DefinedTwice = "R0103", "two definitions have one name";
    UsedBeforeLet = "R0104", "a variable is used before its `let`";
    UnknownField = "R0105", "the type has no such field";
    NamedTwice = "R0106", "a parameter or field is named twice";
    // Types.
    Mismatch = "R0201", "a value has another type than its place needs";
    NoValue = "R0202", "a function's body ends without the value it returns";
    BadOperand = "R0203", "an operator doesn't take a value of this type";
    ArgumentCount = "R0204", "a call has too many or too few arguments";
    NotAFunction = "R0205", "something that isn't a function is called";
    FunctionAsValue = "R0206", "a function is used without calling it";
    NotIndexable = "R0207", "only arrays and slices can be indexed";
    NotAReference = "R0208", "only a reference can be dereferenced";
    LiteralOutOfRange = "R0209", "an integer literal doesn't fit its type";
    BadLiteral = "R0210", "a number isn't written as rok reads it";
    UnknownElement = "R0211", "nothing says what type this has";
    InfiniteSize = "R0212", "a struct contains itself";
    TypeNotHere = "R0213", "a type can't be used in this place";
    ArrayLength = "R0214", "an array's length isn't an integer literal";
    MissingField = "R0215", "a struct literal leaves out a field";
    NotAssignable = "R0216", "only a variable, or a part of one, can be assigned to";
    OutsideLoop = "R0217", "`break` or `continue` outside a loop's body";
    BreakValue = "R0218", "only `loop` gives the value of a `break`";
    MainSignature = "R0219", "`main` takes no parameters, and returns nothing or an `i64`";
    // Statements, `_` and methods.
    UnusedValue = "R0220", "a value is computed and nothing uses it";
    NoName = "R0221", "`_` is used as a name";
    UnknownMethod = "R0222", "the type has no such method";
    UnusedVariable = "R0223", "nothing reads a variable or a parameter";
    NotCopyable = "R0224", "`.copy()` of something that can't be copied";
    // Ownership and borrows (docs/borrow.md).
    NotMut = "R0301", "a variable that isn't `mut` is changed";
    BehindShared = "R0302", "something is changed through a `&` reference";
    NotGiven = "R0303", "a variable is used before it has a value";
    UsedAfterMove = "R0304", "a value is used after it was moved";
    CantMove = "R0305", "a value is moved out of a place that must keep one";
    StillBorrowed = "R0306", "something is used while a reference to it is still needed";
    Outlived = "R0307", "a reference is used after what it refers to is gone";
    ReturnsOwn = "R0308", "a function returns a reference to something of its own";
    TooManyBorrows = "R0309", "a function uses too many references at once to be checked";
    // The compiler's own.
    Internal = "R0901", "a mistake in the compiler, not in the program";
}

/// Which tokens of a node are meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Part {
    Whole,
    /// The name it defines or uses: a variable's, a field's after its `.`, a struct literal's.
    Name,
    /// Its last token: the `}` of a block.
    End,
    /// The definition's own name, whatever the node, so that it stays when the body changes.
    Item,
    /// The name that a `let` defines, and the `mut` before it.
    Binding,
    /// Nothing, right before its first token: where a fix puts something in.
    Before,
}

/// A place in a definition: by node, never by offset, so that it outlives edits elsewhere and formatting.
/// [`View::place_span`](crate::query::View::place_span) finds it in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub node: NodeId,
    pub part: Part,
}

impl Place {
    pub const ITEM: Place = Place { node: NodeId(0), part: Part::Item };

    pub(crate) fn whole(node: NodeId) -> Place {
        Place { node, part: Part::Whole }
    }

    pub(crate) fn name(node: NodeId) -> Place {
        Place { node, part: Part::Name }
    }
}

/// A second place that explains the first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Related {
    /// The definition it is in, if it is another one.
    pub def: Option<DefId>,
    pub at: Place,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: Code,
    pub at: Place,
    /// What was expected and what was found.
    pub message: String,
    pub related: Vec<Related>,
    /// Of a name that isn't defined. [`View::show`](crate::query::View::show) looks for one that is close to it
    /// among all there are now, so that this diagnostic doesn't depend on them.
    pub unknown: Option<Unknown>,
    pub fix: Option<Fix>,
}

/// What makes the error go away: for a tool to apply, all of its edits or none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    /// What it does, such as "write `0u64`".
    pub message: String,
    /// In the order of the text. None is inside another.
    pub edits: Vec<Edit>,
}

/// What to write in the definition in place of what is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub at: Place,
    pub with: String,
}

/// A name nobody defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unknown {
    pub ns: Namespace,
    pub name: Box<str>,
    /// The closest variable there was.
    pub near: Option<Box<str>>,
}

/// What fixes do. Each says in [`Suggestion::is_safe`] whether `rok fix` makes it unasked, so a new one has to choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Suggestion {
    /// Say `u64` of a number that nothing gave a type.
    SayU64,
    /// Write the `()` of `.len()` or `.copy()`.
    CallIt,
    /// Write `mut` where a variable is defined.
    Mut,
    /// Write `mut` before a parameter, or before a variable that holds a `&mut`.
    UnsureMut,
    /// Write `let _ = ` before a value that nothing uses.
    Ignore,
    /// Take out the `;` that keeps a block from giving a value.
    GiveValue,
    /// Remove an unused variable and what is only for it, but not what does something, or may stop the program.
    Unused,
    /// Name an unused variable or parameter `_x`, where it can't be removed.
    NameUnused,
    /// Copy a value instead of moving it.
    Copy,
    /// Work an argument out on a line before the call.
    WorkOutFirst,
}

impl Suggestion {
    /// Whether what is written can only have been meant so. If there is a doubt, a person decides: an error that is gone
    /// tells nobody of the mistake behind it.
    pub fn is_safe(self) -> bool {
        match self {
            // - `SayU64`: nobody wrote a type, and this one is needed. `rok fix` looks whether the rest of the definition agrees,
            //   and whether it counts below zero.
            // - `CallIt`: arrays and slices have no fields, so it can mean nothing else.
            // - `Mut`: the change is written out, and `mut` alters nothing that the program does.
            // - `Unused`: the owner's decision of 2026-12-22, "Remove it at once". The program does what it did.
            Suggestion::SayU64 | Suggestion::CallIt | Suggestion::Mut | Suggestion::Unused => true,
            // - `Ignore`: the value may have been meant for something, as in `x == 1;` for `x = 1;`.
            // - `GiveValue`: the last call may return what nobody wanted, and the value to return may be what is missing.
            // - `NameUnused`: it removes nothing, and the error that is gone was all that told of the variable.
            // - `Copy`: it takes time and memory, and a change to it doesn't reach the original. `&x` is often better.
            // - `UnsureMut`: the change may be lost. `&mut` in the parameter's type, or `*x = …`, may be what was meant.
            // - `WorkOutFirst`: it makes up a name, and two of them in one function would make up the same one.
            Suggestion::Ignore
            | Suggestion::GiveValue
            | Suggestion::NameUnused
            | Suggestion::Copy
            | Suggestion::UnsureMut
            | Suggestion::WorkOutFirst => false,
        }
    }
}

impl Fix {
    pub(crate) fn one(message: impl Into<String>, at: Place, with: impl Into<String>) -> Fix {
        Fix { message: message.into(), edits: vec![Edit { at, with: with.into() }] }
    }
}

impl Diagnostic {
    pub(crate) fn new(code: Code, at: Place, message: String) -> Self {
        Diagnostic { code, at, message, related: Vec::new(), unknown: None, fix: None }
    }

    /// Gives it a fix. The only way to: `what` says whether that is safe.
    pub(crate) fn suggest(&mut self, what: Suggestion, fix: Fix) {
        self.fix = Some(fix);
        debug_assert_eq!(self.suggestion(), Some(what), "`Diagnostic::suggestion` has to find it");
    }

    /// What its fix does. Found from the code and the place, since a stored result doesn't hold it. `None`, if this doesn't
    /// know, is never safe.
    pub fn suggestion(&self) -> Option<Suggestion> {
        let part = self.fix.as_ref()?.edits.first()?.at.part;
        Some(match (self.code, part) {
            (Code::Mismatch, Part::Whole | Part::Name) => Suggestion::SayU64,
            (Code::Mismatch | Code::NoValue, Part::End) => Suggestion::GiveValue,
            (Code::UnknownField, Part::Name) => Suggestion::CallIt,
            (Code::NotMut, Part::Whole | Part::Name) => Suggestion::Mut,
            (Code::NotMut, Part::Before) => Suggestion::UnsureMut,
            (Code::UnusedValue, Part::Before) => Suggestion::Ignore,
            (Code::UnusedVariable, Part::Name) => Suggestion::NameUnused,
            (Code::UnusedVariable, _) => Suggestion::Unused,
            (Code::UsedAfterMove | Code::CantMove, Part::Whole) => Suggestion::Copy,
            (Code::StillBorrowed, Part::Before) => Suggestion::WorkOutFirst,
            _ => return None,
        })
    }

    pub(super) fn unknown(mut self, ns: Namespace, name: &str, near: Option<&str>) -> Self {
        self.unknown = Some(Unknown { ns, name: name.into(), near: near.map(Into::into) });
        self
    }

    pub(crate) fn with(mut self, def: Option<DefId>, at: Place, message: impl Into<String>) -> Self {
        self.related.push(Related { def, at, message: message.into() });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::Code;

    #[test]
    fn a_code_is_used_once_and_they_are_in_order() {
        let codes: Vec<_> = Code::ALL.iter().map(|c| c.as_str()).collect();
        assert!(codes.is_sorted_by(|a, b| a < b), "{codes:?}");
        assert!(Code::ALL.iter().all(|c| !c.title().is_empty()));
    }
}
