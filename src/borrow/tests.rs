//! What no program in tests/check can say, and the judge: generated programs run in a machine that watches
//! every access.

use std::collections::BTreeMap;

use super::machine::Machine;
use super::written::{COMMON, written};
use super::*;
use crate::query::{Db, View};

/// The definitions of a program, where structs whose name starts with `Owned` are moved.
struct Standin<'v>(View<'v>, DefId);

fn owned(view: View<'_>, def: DefId) -> bool {
    view.def_key(def).name.starts_with("Owned")
}

impl<'v> Env<'v> for Standin<'v> {
    fn signature(&mut self, def: DefId) -> Result<&'v Sig, Cycle> {
        self.0.signature(def)
    }

    fn ast(&mut self) -> Result<Option<Ast<'v>>, Cycle> {
        Ok(self.0.def_form(self.1)?.ast())
    }

    fn owns(&self, def: DefId) -> bool {
        owned(self.0, def)
    }
}

fn db(text: &str) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    db.set_source("a.rok", text.to_string()).unwrap();
    db
}

fn named(view: View<'_>, name: &str) -> DefId {
    let file = view.file("a.rok").unwrap();
    *view.items(file).defs.iter().find(|&&d| view.def_key(d).name == name).unwrap()
}

/// The errors in the function `name`: codes, and the text each is at.
fn errors(view: View<'_>, name: &str) -> Vec<String> {
    let def = named(view, name);
    let typed = view.type_check(def).unwrap();
    let said: Vec<_> = typed.diagnostics.iter().map(|d| view.show(def, d).unwrap().main.message).collect();
    let text = &view.parse_file(view.file("a.rok").unwrap()).unwrap().text;
    assert!(!typed.broken, "{said:?} in {}", &**text);
    let found = check(typed, &mut Standin(view, def)).unwrap();
    assert_eq!(found.broken, !found.diagnostics.is_empty());
    let show = |d| {
        let shown = view.show(def, d).unwrap();
        format!("{} {}", shown.code.as_str(), &text[shown.main.span.start as usize..shown.main.span.end as usize])
    };
    found.diagnostics.iter().map(show).collect()
}

const NONE: [&str; 0] = [];

/// The errors in a function with this body and these parameters.
fn body(params: &str, body: &str) -> Vec<String> {
    let mut db = db(&format!("{COMMON}fn f({params}) {{ {body} }}"));
    errors(db.sync(), "f")
}

#[test]
fn a_type_that_owns_something_is_moved_and_one_of_numbers_is_copied() {
    for (text, want) in [
        ("let o = own(1); eat(o); eat(o);", &["R0304 o"][..]),
        ("let o = own(1); look(&o); eat(o);", &NONE),
        ("let o = own(1); eat(o); look(&o); eat(o);", &["R0304 o"]),
        // It is moved if anything in it is.
        ("let b = Both { o: own(1), n: 1 }; let _c = b; print_i64(b.n);", &["R0304 b.n"]),
        ("let b = [own(1), own(2)]; let _c = b; let _d = b;", &["R0304 b"]),
        ("let p = P { a: 1, b: 2, c: [3, 4] }; let _q = p; let _r = p; print_i64(p.a);", &NONE),
        // On one way, and the next time round.
        ("let o = own(1); if c { eat(o); } eat(o);", &["R0304 o"]),
        ("let o = own(1); if c { eat(o); return; } eat(o);", &NONE),
        ("let o = own(1); while c { eat(o); }", &["R0304 o"]),
        ("let mut o = own(1); while c { eat(o); o = own(2); }", &NONE),
        ("let mut o = own(1); while c { eat(o); if c { continue; } o = own(2); }", &["R0304 o"]),
        // Given another, which only a `mut` can be.
        ("let o = own(1); eat(o); o = own(2); look(&o);", &["R0301 o"]),
        // Out of a part, or from behind a reference.
        ("let b = Both { o: own(1), n: 1 }; eat(b.o);", &["R0305 b.o"]),
        ("let o = own(1); let r = &o; eat(*r);", &["R0305 *r"]),
        ("let os = [own(1), own(2)]; eat(os[0]);", &["R0305 os[0]"]),
        ("let _os = [own(1); 2];", &["R0305 own(1)"]),
        ("eat(Both { o: own(1), n: 1 }.o);", &NONE),
        ("let o = own(1); let r = &o; eat(o); look(r);", &["R0306 o"]),
    ] {
        assert_eq!(body("c: bool", text), want, "{text}");
    }
}

/// Rule 10 of docs/borrow.md, which lowering follows too.
#[test]
fn a_let_keeps_the_value_that_it_refers_to() {
    for (text, want) in [
        ("let r = &5; print_i64(*r);", &NONE[..]),
        ("let r = &mut 5; *r += 1; print_i64(*r);", &NONE),
        ("let r: &[i64] = &[1, 2]; print_i64(r[0] + r[1]);", &NONE),
        ("let r = &P { a: 1, b: 2, c: [3, 4] }.c[1]; print_i64(*r);", &NONE),
        ("let r = &*&5; print_i64(*r);", &NONE),
        ("let r = { print_i64(1); &5 }; print_i64(*r);", &NONE),
        ("let r = if c { &5 } else if d { &6 } else { &7 }; print_i64(*r);", &NONE),
        ("while c { let r = &5; print_i64(*r); }", &NONE),
        // For the rest of the block, and no longer.
        ("let a = 1; let mut s = &a; { let r = &5; s = r; print_i64(*s); } print_i64(*s);", &["R0307 &5"]),
        ("let a = 1; let mut s = &a; while c { print_i64(*s); let r = &5; s = r; }", &["R0307 &5"]),
        ("let a = 1; let mut s = &a; loop { let r = &5; s = r; break; } print_i64(*s);", &["R0307 &5"]),
        // Not in a call, nor where a `break` or an assignment gives it.
        ("let r = part(&P { a: 1, b: 2, c: [3, 4] }); print_i64(*r);", &["R0307 &P { a: 1, b: 2, c: [3, 4] }"]),
        ("let r = loop { break &5; }; print_i64(*r);", &["R0307 &5"]),
        ("let r: &i64; r = &5; print_i64(*r);", &["R0307 &5"]),
        ("let r = &*{ &5 }; print_i64(*r);", &["R0307 &5"]),
        ("let r = { let x = 5; &x }; print_i64(*r);", &["R0307 &x"]),
    ] {
        assert_eq!(body("c: bool, d: bool", text), want, "{text}");
    }
}

/// Each is what a mistake in the checker would let through.
#[test]
fn what_a_reference_was_made_from_is_known_on_every_way() {
    for (text, want) in [
        // `r` is made from `s` in the end, not the other way round.
        ("let mut r = x; let s = &mut *r; r = &mut *s; *s = 1; *r = 2;", &["R0306 *s"][..]),
        ("let mut r = x; let s = &mut *r; *s = 1; *r = 2;", &NONE),
        (
            "let mut r = y; let mut s = y2; if c { r = &mut *x; s = &mut *r; } else { s = &mut *x; r = &mut *s; } *s = 1; *r = 2;",
            &["R0306 *s"],
        ),
        ("let mut n = x; let mut l = y; while c { l = &mut *n; if c { *n = 1; } *l = 2; n = l; }", &["R0306 *n"]),
        // An index that gives the variable another reference.
        (
            "let mut a = [1]; let mut b = [2]; let mut r = &mut a; r[{ r = &mut b; 0 }] = 1; print_i64(r[0]);",
            &["R0306 r[{ r = &mut b; 0 }]"],
        ),
        // What a `break` leaves is gone.
        ("let a = 1; let mut r = &a; loop { let b = 1; r = &b; break; } print_i64(*r);", &["R0307 &b"]),
        ("let a = 1; let mut r = &a; loop { let b = 1; r = &b; if c { r = &a; break; } } print_i64(*r);", &NONE),
    ] {
        assert_eq!(body("c: bool, x: &mut i64, y: &mut i64, y2: &mut i64", text), want, "{text}");
    }
}

#[test]
fn a_body_that_type_checking_did_not_finish_is_refused_and_nothing_is_said() {
    for text in ["fn f() { g(1); } fn g(x: Nothing) {}", "fn f(x: i64) { let y: S = h(); } struct S { x: Nothing } fn h() -> S { h() }"] {
        let mut db = db(text);
        let view = db.sync();
        let found = view.borrow_check(named(view, "f")).unwrap();
        assert!(found.broken && found.diagnostics.is_empty(), "{text}");
    }
}

#[test]
fn a_loop_inside_loops_is_walked_a_few_times_and_not_twice_for_each() {
    // Each level gives a variable of its own another reference, so each start learns something from its end.
    let depth = 60;
    let mut text = "let mut a = 1; ".to_string();
    for i in 0..depth {
        text += &format!("let mut r{i} = &a; ");
    }
    for i in 0..depth {
        text += &format!("while c {{ let x{i} = 1; r{i} = &x{i}; ");
    }
    text += "a = 2;";
    text += &"}".repeat(depth);
    assert_eq!(body("c: bool", &text), NONE);
    let text = text + &format!("print_i64(*r{});", depth - 1);
    assert_eq!(body("c: bool", &text), [format!("R0307 &x{}", depth - 1)]);
}

#[test]
fn long_chains_take_no_stack() {
    let sum = "x".to_string() + &" + x".repeat(50_000);
    assert_eq!(body("x: i64", &format!("print_i64({sum});")), NONE);
    let ifs = "if x == 1 { y = 1; } else ".repeat(20_000) + "{ y = 2; }";
    assert_eq!(body("x: i64", &format!("let y: i64; {ifs} print_i64(y);")), NONE);
}

/// No program that is accepted breaks a rule in any of its runs, and what is refused breaks one often enough
/// to say that the two look at the same things.
#[test]
fn what_is_accepted_breaks_no_rule_when_it_runs() {
    judge(0..3000);
}

/// The same with many more programs: `cargo test --release --lib borrow -- --ignored --nocapture`.
#[test]
#[ignore = "takes minutes"]
fn what_is_accepted_breaks_no_rule_when_it_runs_at_length() {
    judge(1_000_000..2_000_000);
}

fn judge(seeds: std::ops::Range<u64>) {
    const RUNS: u64 = 40;
    let (mut accepted, mut refused, mut spared) = (0, 0, 0);
    // By the error's code: how many functions with that one error alone broke a rule, and how many none.
    let mut alone: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut broke: BTreeMap<String, u32> = BTreeMap::new();
    for seed in seeds {
        let text = written(seed);
        let mut db = db(&text);
        let view = db.sync();
        let owns = |def| owned(view, def);
        // `f` calls `g`, so it is judged only if `g` is right.
        for name in ["g", "f"] {
            let errors = errors(view, name);
            let broken = (0..RUNS).find_map(|i| Machine::run(view, &owns, named(view, name), i));
            if errors.is_empty() {
                assert!(broken.is_none(), "seed {seed}, `{name}`: {broken:?}\n{text}");
                accepted += 1;
                continue;
            }
            refused += 1;
            spared += u32::from(broken.is_none());
            if let Some(b) = broken {
                *broke.entry(format!("{b:?}")).or_default() += 1;
            }
            if let [only] = &errors[..] {
                let n = alone.entry(only[..5].to_string()).or_default();
                *if broken.is_none() { &mut n.1 } else { &mut n.0 } += 1;
                if broken.is_none() && std::env::var_os("SPARED").is_some() {
                    println!("SPARED {name} {only}\n{}", &text[COMMON.len()..]);
                }
            }
            break;
        }
    }
    println!("accepted {accepted}; refused {refused}, {spared} of which broke no rule in {RUNS} runs");
    println!("rules broken by refused functions: {broke:?}");
    println!("with one error alone, how many broke a rule and how many none: {alone:?}");
    assert!(accepted > 1000 && refused > 1000, "{accepted} {refused}");
    assert!(broke.len() == 4 && broke.values().all(|&n| n > 10), "{broke:?}");
}
