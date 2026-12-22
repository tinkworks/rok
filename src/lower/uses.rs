//! The signatures of what a body uses: the functions it calls, and every struct inside a type of theirs or its own.
//! The one place that refuses a body because of another definition, and where structs are known to end.

use super::{MAX_NESTING, Refused};
use crate::check::{Body, ExprKind, Sig, SigKind, Ty, TypeKind, Types};
use crate::mir::Defs;
use crate::query::{Cycle, DefId};

struct Used<'a> {
    def: DefId,
    sig: &'a Sig,
    /// Of a struct, how many are inside each other from it on: 0 before that is known, [`OPEN`] meanwhile.
    depth: u32,
}

const OPEN: u32 = u32::MAX;

#[derive(Default)]
pub(super) struct Sigs<'a>(Vec<Used<'a>>);

type Get<'g, 'a> = &'g mut dyn FnMut(DefId) -> Result<&'a Sig, Cycle>;
type Collected<T> = Result<Result<T, Refused>, Cycle>;

/// `?` for the inner of two results.
macro_rules! ok {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(refused) => return Ok(Err(refused)),
        }
    };
}

pub(super) fn collect<'a>(body: &Body, def: DefId, get: Get<'_, 'a>) -> Collected<Sigs<'a>> {
    let mut all = Sigs::default();
    ok!(all.add(def, get)?);
    ok!(all.structs(&body.types, get)?);
    for e in body.exprs() {
        if let ExprKind::Call { def, .. } = e.kind {
            let known = all.0.len();
            let i = ok!(all.add(def, get)?);
            if i == known {
                let sig = all.0[i].sig;
                ok!(all.structs(&sig.types, get)?);
            }
        }
    }
    Ok(Ok(all))
}

impl<'a> Sigs<'a> {
    fn find(&self, def: DefId) -> Option<usize> {
        self.0.iter().position(|u| u.def == def)
    }

    fn add(&mut self, def: DefId, get: Get<'_, 'a>) -> Collected<usize> {
        if let Some(i) = self.find(def) {
            return Ok(Ok(i));
        }
        let sig = get(def)?;
        let twice = |(i, f): (usize, &crate::check::Field)| sig.fields()[..i].iter().any(|g| g.name == f.name);
        if sig.broken || sig.fields().iter().enumerate().any(twice) {
            return Ok(Err(Refused::Uses(def)));
        }
        self.0.push(Used { def, sig, depth: 0 });
        Ok(Ok(self.0.len() - 1))
    }

    /// Adds the structs in a table of types, and those in them. Without recursion: nothing has said yet that
    /// they end.
    fn structs(&mut self, types: &Types, get: Get<'_, 'a>) -> Collected<()> {
        for t in types.made() {
            let TypeKind::Struct(def) = t.kind else { continue };
            // Each with how many of its types were looked at, and the depth of the deepest.
            let first = ok!(self.add(def, get)?);
            let mut open = if self.0[first].depth == 0 { vec![(first, 0, 0)] } else { Vec::new() };
            while let Some((i, next, deepest)) = open.last_mut() {
                let (i, used) = (*i, &mut self.0[*i]);
                used.depth = OPEN;
                // A struct's table has its fields' types only, and a field holds what it is of.
                if let Some(t) = used.sig.types.made().get(*next) {
                    *next += 1;
                    let TypeKind::Struct(inner) = t.kind else { continue };
                    let j = ok!(self.add(inner, get)?);
                    match self.0[j].depth {
                        0 => open.push((j, 0, 0)),
                        OPEN => return Ok(Err(Refused::Uses(inner))),
                        d => *deepest = d.max(*deepest),
                    }
                    continue;
                }
                let depth = *deepest + 1;
                if depth > MAX_NESTING {
                    return Ok(Err(Refused::TooDeep(used.def)));
                }
                self.0[i].depth = depth;
                open.pop();
                if let Some((.., deepest)) = open.last_mut() {
                    *deepest = depth.max(*deepest);
                }
            }
        }
        Ok(Ok(()))
    }
}

impl Defs for Sigs<'_> {
    fn types(&self, def: DefId) -> Option<&Types> {
        self.find(def).map(|i| &self.0[i].sig.types)
    }

    fn part(&self, def: DefId, i: usize) -> Option<Ty> {
        match &self.0[self.find(def)?].sig.kind {
            SigKind::Fn { params, .. } => params.get(i).map(|p| p.ty),
            SigKind::Struct { fields } => fields.get(i).map(|f| f.ty),
            SigKind::Gone => None,
        }
    }

    fn ret(&self, def: DefId) -> Ty {
        match self.find(def).map(|i| &self.0[i].sig.kind) {
            Some(SigKind::Fn { ret, .. }) => *ret,
            _ => Ty::ERROR,
        }
    }
}
