//! The names the model uses, from the source where there is one.

use crate::mir::{LocalId, Program};
use crate::query::{DefId, View};
use crate::syntax::Kind;

/// Where the model's names come from. A name that is missing is made from the MIR's own: `«_3»` for a local.
pub trait Names {
    /// A function's or a struct's name.
    fn def(&self, def: DefId) -> String;
    /// The name of a struct's field, by its place.
    fn field(&self, of: DefId, i: u32) -> Option<String>;
    /// The name of a function's local: a parameter or a variable.
    fn local(&self, def: DefId, local: LocalId) -> Option<String>;
}

/// Names from the source, through the queries.
pub struct SourceNames<'a> {
    pub view: View<'a>,
}

impl SourceNames<'_> {
    /// The first word of a node that declares a name: a parameter, a `let` or a field.
    fn declared(&self, def: DefId, node: crate::syntax::NodeId) -> Option<String> {
        let form = self.view.def_form(def).ok()?;
        if !matches!(form.kind(node), Some(Kind::Param | Kind::LetStmt | Kind::FieldDef)) {
            return None;
        }
        let name = form.tokens(node).find(|&(k, _)| k == Kind::Ident).map(|(_, t)| t.to_string())?;
        // `let _ = …` keeps what it gives in no local, and a `_name` is still a name.
        (name != "_").then_some(name)
    }
}

impl Names for SourceNames<'_> {
    fn def(&self, def: DefId) -> String {
        self.view.def_key(def).name.to_string()
    }

    fn field(&self, of: DefId, i: u32) -> Option<String> {
        let form = self.view.def_form(of).ok()?;
        let mut fields = Vec::new();
        let mut todo = form.root().into_iter().collect::<Vec<_>>();
        while let Some(node) = todo.pop() {
            if form.kind(node) == Some(Kind::FieldDef) {
                fields.push(node);
            } else {
                todo.extend(form.children(node).into_iter().rev());
            }
        }
        self.declared(of, *fields.get(i as usize)?)
    }

    fn local(&self, def: DefId, local: LocalId) -> Option<String> {
        let checked = self.view.mir(def).ok()?;
        let node = checked.body()?.locals.get(local.index())?.node;
        self.declared(def, node)
    }
}

/// The MIR's text form names only definitions.
impl Names for Program {
    fn def(&self, def: DefId) -> String {
        self.names.get(def.0 as usize).cloned().unwrap_or_else(|| format!("d{}", def.0))
    }

    fn field(&self, _: DefId, _: u32) -> Option<String> {
        None
    }

    fn local(&self, _: DefId, _: LocalId) -> Option<String> {
        None
    }
}
