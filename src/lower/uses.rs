//! The signatures of what a body uses: the functions it calls, and every struct inside a type of theirs or its own.
//! Type checking gives no body that uses something wrong, so each has one, and no struct contains itself. How deep
//! types are is only known here, where all of them are.

use std::collections::HashMap;

use super::{MAX_NESTING, Refused};
use crate::check::{Body, ExprKind, Sig, SigKind, Ty, TypeKind, Types};
use crate::mir::Defs;
use crate::query::{Cycle, DefId};

struct Used<'a> {
    def: DefId,
    sig: &'a Sig,
    /// Of a struct, how deep its type is; 0 before that is known.
    depth: u32,
}

/// Up to so many are found by looking through them.
const FEW: usize = 16;

#[derive(Default)]
pub(super) struct Sigs<'a> {
    all: Vec<Used<'a>>,
    /// Where each is, once they are more than a few.
    by_def: HashMap<DefId, usize>,
}

type Get<'g, 'a> = &'g mut dyn FnMut(DefId) -> Result<&'a Sig, Cycle>;

/// A table of types that is looked through.
struct Table<'a> {
    types: &'a Types,
    /// The struct whose fields' it is.
    of: Option<usize>,
    /// How deep each type is, as far as that is known: what one is made of comes before it.
    depths: Vec<u32>,
}

pub(super) fn collect<'a>(body: &Body, def: DefId, get: Get<'_, 'a>) -> Result<Result<Sigs<'a>, Refused>, Cycle> {
    let mut all = Sigs::default();
    all.add(def, get)?;
    if let Err(why) = all.structs(def, &body.types, get)? {
        return Ok(Err(why));
    }
    for e in body.exprs() {
        if let ExprKind::Call { def: callee, .. } = e.kind {
            let known = all.all.len();
            let i = all.add(callee, get)?;
            let sig = all.all[i].sig;
            if i == known
                && let Err(why) = all.structs(def, &sig.types, get)?
            {
                return Ok(Err(why));
            }
        }
    }
    Ok(Ok(all))
}

impl<'a> Sigs<'a> {
    fn find(&self, def: DefId) -> Option<usize> {
        if self.all.len() <= FEW { self.all.iter().position(|u| u.def == def) } else { self.by_def.get(&def).copied() }
    }

    fn add(&mut self, def: DefId, get: Get<'_, 'a>) -> Result<usize, Cycle> {
        if let Some(i) = self.find(def) {
            return Ok(i);
        }
        let i = self.all.len();
        self.all.push(Used { def, sig: get(def)?, depth: 0 });
        if i == FEW {
            self.by_def.extend(self.all.iter().enumerate().map(|(i, u)| (u.def, i)));
        } else if i > FEW {
            self.by_def.insert(def, i);
        }
        Ok(i)
    }

    /// Adds the structs in a table of types, and those in them, for `user`. Without recursion, and only so deep: later
    /// stages may recurse over a type.
    fn structs(&mut self, user: DefId, types: &Types, get: Get<'_, 'a>) -> Result<Result<(), Refused>, Cycle> {
        // The parser lets no type without a struct be too deep, and most tables have none.
        if !types.made().iter().any(|t| matches!(t.kind, TypeKind::Struct(_))) {
            return Ok(Ok(()));
        }
        let mut open = vec![Table { types, of: None, depths: Vec::new() }];
        while let Some(table) = open.last_mut() {
            let Some(t) = table.types.made().get(table.depths.len()) else {
                // The struct is one deeper than its fields. The type that named it is looked at again.
                if let Some(i) = table.of {
                    self.all[i].depth = table.depths.iter().max().map_or(1, |d| d + 1);
                }
                open.pop();
                continue;
            };
            let depth = match t.kind {
                TypeKind::Struct(def) => {
                    let i = self.add(def, get)?;
                    if self.all[i].depth == 0 {
                        // As many are open as are inside each other.
                        if open.len() > MAX_NESTING as usize {
                            return Ok(Err(Refused::TooDeep(user)));
                        }
                        open.push(Table { types: &self.all[i].sig.types, of: Some(i), depths: Vec::new() });
                        continue;
                    }
                    self.all[i].depth
                }
                TypeKind::Array { elem: of, .. } | TypeKind::Slice { elem: of } | TypeKind::Ref { to: of, .. } => {
                    of.made_index().and_then(|i| table.depths.get(i)).map_or(1, |d| d + 1)
                }
                _ => 0,
            };
            if depth > MAX_NESTING {
                return Ok(Err(Refused::TooDeep(user)));
            }
            table.depths.push(depth);
        }
        Ok(Ok(()))
    }
}

impl Defs for Sigs<'_> {
    fn types(&self, def: DefId) -> Option<&Types> {
        self.find(def).map(|i| &self.all[i].sig.types)
    }

    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        match &self.all[self.find(def)?].sig.kind {
            SigKind::Fn { params, .. } => params.get(i).map(|p| p.ty),
            SigKind::Struct { fields } => fields.get(i).map(|f| f.ty),
            SigKind::Gone => None,
        }
    }

    fn ret(&self, def: DefId) -> Ty {
        match self.find(def).map(|i| &self.all[i].sig.kind) {
            Some(SigKind::Fn { ret, .. }) => *ret,
            _ => Ty::ERROR,
        }
    }
}
