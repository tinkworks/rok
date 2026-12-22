//! The fix for a variable that nothing reads takes code out: what is left does what the whole did.

use super::tests::{function, renamed};
use crate::check::Code;
use crate::mir::{Limits, Stop, run};
use crate::query::{Db, ShownFix, View};
use crate::target::Target;
use crate::testgen::unread;

fn db(text: &str) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    db.set_source("m.rok", text.to_string()).unwrap();
    db
}

/// The code, the message and the fix of each error.
fn errors(view: View<'_>) -> Vec<(Code, String, Option<ShownFix>)> {
    let defs = view.files().iter().flat_map(|&f| view.items(f).defs.iter().copied());
    let of = |def| view.type_check(def).unwrap().diagnostics.iter().map(move |d| view.show(def, d).unwrap());
    defs.flat_map(of).map(|s| (s.code, s.main.message, s.fix)).collect()
}

fn apply(text: &str, fix: &ShownFix) -> String {
    let mut after = text.to_string();
    fix.edits.iter().rev().for_each(|e| after.replace_range(e.span.start as usize..e.span.end as usize, &e.message));
    after
}

/// What a program does, whatever nothing reads in it: its names all begin with `_` for that. `None` if it has no MIR,
/// or runs too long.
fn does(text: &str) -> Option<(String, bool)> {
    let is_var = |name: &str| name.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let text = renamed(text, &|n| is_var(n) || n == "n" || n == "k");
    let mut db = db(&text);
    let view = db.sync();
    assert_eq!(errors(view), [], "{text}");
    view.mir(function(view, "f")).unwrap().body()?;
    let ran = run(&view, &Target::AARCH64_MACOS, Limits { steps: 100_000, memory: 8 << 20 }, function(view, "main"), &[]);
    let output = String::from_utf8(ran.output).unwrap();
    match ran.result {
        Ok(_) => Some((output, true)),
        Err(Stop::Panic { .. }) => Some((output, false)),
        Err(_) => None,
    }
}

/// Whether `after` does what `before` did. Where that stopped, the reason may be gone, as docs/types.md says.
fn same(before: &(String, bool), after: &(String, bool)) -> bool {
    if before.1 { before == after } else { after.0.starts_with(&before.0) }
}

#[test]
fn a_fix_changes_nothing_that_a_program_does() {
    let (mut one, mut all, mut stopped) = (0, 0, 0);
    for seed in 0..1_200 {
        let text = unread(seed);
        let mut db = db(&text);
        let view = db.sync();
        let found = errors(view);
        assert!(found.iter().all(|e| e.0 == Code::UnusedVariable), "seed {seed}: {found:?}\n{text}");
        let Some(before) = (!found.is_empty()).then(|| does(&text)).flatten() else { continue };
        stopped += usize::from(!before.1);
        for (.., fix) in &found {
            let fix = fix.as_ref().unwrap();
            let after = apply(&text, fix);
            let did = does(&after).unwrap_or_else(|| panic!("seed {seed}: it runs no more\n{text}{after}"));
            assert!(same(&before, &did), "seed {seed}: {did:?}, not {before:?}, after {fix:?}\n{text}{after}");
            one += 1;
        }
        // One after the other until none is left.
        let mut now = text.clone();
        while let Some((.., Some(fix))) = {
            db.set_source("m.rok", now.clone()).unwrap();
            let found = errors(db.sync());
            assert!(found.iter().all(|e| e.0 == Code::UnusedVariable), "seed {seed}: {found:?}\n{text}{now}");
            found.into_iter().next()
        } {
            now = apply(&now, &fix);
        }
        assert!(same(&before, &does(&now).unwrap()), "seed {seed}: all together\n{text}{now}");
        all += 1;
    }
    println!("{one} fixes, {all} programs, {stopped} stopped");
    assert!(one > 2_000 && all > 800 && all > 4 * stopped, "{one} fixes, {all} programs, {stopped} stopped");
}
