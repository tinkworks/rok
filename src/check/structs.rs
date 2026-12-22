//! What is checked of a struct beside its fields' types: that each has a name of its own, and that the
//! struct doesn't contain itself, for then it would have no size.

use std::collections::HashMap;

use super::Env;
use super::ast::NO_NAME;
use super::code::{Code, Diagnostic, Place};
use super::signature::{Field, Sig};
use super::types::{Instance, Ty, TypeKind, Types};
use crate::query::{Cycle, DefId};

pub(super) fn check<'a>(env: &mut impl Env<'a>, def: DefId, sig: &'a Sig, wrong: &mut Vec<Diagnostic>) -> Result<(), Cycle> {
    for (i, f) in sig.fields().iter().enumerate().filter(|(_, f)| !f.name.is_empty()) {
        if &*f.name == NO_NAME {
            wrong.push(Diagnostic::new(Code::NoName, Place::name(f.node), "a field needs a name, and `_` isn't one".into()));
        } else if let Some(first) = sig.fields()[..i].iter().find(|g| g.name == f.name) {
            let d = Diagnostic::new(Code::NamedTwice, Place::name(f.node), format!("two fields are named `{}`", f.name));
            wrong.push(d.with(None, Place::name(first.node), "the first is here"));
        }
    }
    let Some(way) = way_back(env, def, sig)? else { return Ok(()) };
    // The members of a cycle all find it, and the first by name reports it. No two share one: a name means
    // one definition, so a second struct of that name is in no cycle.
    if way.iter().any(|&(d, _)| env.name(d) < env.name(def)) {
        return Ok(());
    }
    let through = if way.len() > 1 { ", through its other fields' types" } else { "" };
    let message = format!("`{}` contains itself{through}, so it would have no end: a struct holds its fields' values", env.name(def));
    let mut d = Diagnostic::new(Code::InfiniteSize, Place::name(way[0].1.node), message);
    for &(inner, field) in &way[1..] {
        d = d.with(Some(inner), Place::name(field.node), format!("`{}` holds the next one here", env.name(inner)));
    }
    wrong.push(d);
    Ok(())
}

/// Whether the structs in these types, and all that are in those, are right: each has a size then. What is wrong
/// with one is reported there.
pub(super) fn sound<'a>(env: &mut impl Env<'a>, types: &Types) -> Result<bool, Cycle> {
    let named = |types: &Types| {
        let defs =
            types.more.iter().filter_map(|t| if let TypeKind::Struct(Instance { def, .. }) = t.kind { Some((def, false)) } else { None });
        defs.collect::<Vec<_>>()
    };
    let mut todo = named(types);
    // Of each found so far, whether all that is in it was looked at. One found again before that contains itself.
    let mut found: HashMap<DefId, bool> = HashMap::new();
    while let Some((def, done)) = todo.pop() {
        if done {
            found.insert(def, true);
            continue;
        }
        match found.get(&def) {
            Some(true) => continue,
            Some(false) => return Ok(false),
            None => {}
        }
        let sig = env.signature(def)?;
        if sig.broken {
            return Ok(false);
        }
        found.insert(def, false);
        todo.push((def, true));
        // A field's type names no struct but what is in the field.
        todo.extend(named(&sig.types));
    }
    Ok(true)
}

/// The struct whose value is in a value of this type.
fn inside(types: &Types, mut ty: Ty) -> Option<DefId> {
    loop {
        match types.kind(ty) {
            TypeKind::Array { elem, .. } => ty = elem,
            TypeKind::Struct(Instance { def, .. }) => return Some(def),
            _ => return None,
        }
    }
}

/// The shortest way from a struct through fields back to it: each struct on it, and its field to the next.
fn way_back<'a>(env: &mut impl Env<'a>, def: DefId, sig: &'a Sig) -> Result<Option<Vec<(DefId, &'a Field)>>, Cycle> {
    // Each struct found, and by which field of which one before it.
    type Found<'s> = (DefId, &'s Sig, Option<(usize, &'s Field)>);
    let mut found: Vec<Found<'_>> = vec![(def, sig, None)];
    let mut seen = std::collections::HashSet::from([def]);
    let mut i = 0;
    while i < found.len() {
        let sig = found[i].1;
        for field in sig.fields() {
            let Some(inner) = inside(&sig.types, field.ty) else { continue };
            if inner == def {
                let mut way = vec![(found[i].0, field)];
                let mut at = i;
                while let Some((from, field)) = found[at].2 {
                    way.push((found[from].0, field));
                    at = from;
                }
                way.reverse();
                return Ok(Some(way));
            }
            if seen.insert(inner) {
                found.push((inner, env.signature(inner)?, Some((i, field))));
            }
        }
        i += 1;
    }
    Ok(None)
}
