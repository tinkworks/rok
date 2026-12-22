//! Bodies as they come out, and generated programs: right ones, ones with one mistake and nonsense.

use std::fmt::Write as _;

use super::*;
use crate::mir::Code as _;
use crate::query::{Db, QueryKind, ShownFix, View};
use crate::testgen::{Mistake, Rng, damaged, mixed, program, typed};

fn db(files: &[impl AsRef<str>]) -> Db {
    let mut db = Db::new();
    db.set_threads(1);
    for (i, text) in files.iter().enumerate() {
        db.set_source(&format!("m{i}.rok"), text.as_ref().to_string()).unwrap();
    }
    db
}

fn defs(view: View<'_>) -> impl Iterator<Item = DefId> {
    view.files().iter().flat_map(move |&f| view.items(f).defs.iter().copied())
}

/// Every diagnostic: its definition's name, its code and its message.
fn errors(view: View<'_>) -> Vec<(DefId, String)> {
    let of = |def| {
        let checked = view.type_check(def).unwrap();
        checked.diagnostics.iter().map(move |d| {
            let shown = view.show(def, d).unwrap();
            (def, format!("{} {}", shown.code.as_str(), shown.main.message))
        })
    };
    defs(view).flat_map(of).collect()
}

/// Reads a finished body with rules of its own: the types of an expression and its parts must agree, as the
/// next stages take for granted. Shares nothing with the checker but the types.
#[expect(clippy::too_many_lines, clippy::many_single_char_names, reason = "one rule for each kind of expression")]
fn verify(view: View<'_>, body: &Body) {
    let t = &body.types;
    let ty = |e: ExprId| body.expr(e).ty;
    let shown = |ty: Ty| t.show(ty, &|d| view.def_key(d).name);
    // Of another definition's type, by its text.
    let theirs = |sig: &Sig, ty: Ty| sig.types.show(ty, &|d| view.def_key(d).name);
    let fits = |e: ExprId, want: Ty| ty(e) == want || ty(e) == Ty::NEVER;
    let int = |ty: Ty| ty == Ty::I64 || ty == Ty::U64;
    let mut uses = vec![0; body.exprs().len()];
    for (i, e) in body.exprs().iter().enumerate() {
        body.parts(e.kind, |p| {
            assert!(p.index() < i, "a part comes before the whole");
            uses[p.index()] += 1;
        });
        let ok = match e.kind {
            ExprKind::Error => false,
            ExprKind::Int { value, negative } => match e.ty {
                Ty::I64 => i64::try_from(if negative { -i128::from(value) } else { i128::from(value) }).is_ok(),
                _ => e.ty == Ty::U64 && !negative,
            },
            ExprKind::Bool(_) => e.ty == Ty::BOOL,
            ExprKind::Str(i) => e.ty == Ty::STR && body.string(i).len() < 1000,
            ExprKind::Local(l) => body.locals[l.0 as usize].ty == e.ty,
            ExprKind::Field { base, index } => match t.kind(ty(base)) {
                TypeKind::Struct(Instance { def, .. }) => {
                    let sig = view.signature(def).unwrap();
                    theirs(sig, sig.fields()[index as usize].ty) == shown(e.ty)
                }
                _ => false,
            },
            ExprKind::Index { base, index } => {
                (int(ty(index)) || ty(index) == Ty::NEVER)
                    && matches!(t.kind(ty(base)), TypeKind::Array { elem, .. } | TypeKind::Slice { elem } if elem == e.ty)
            }
            ExprKind::Deref(of) => matches!(t.kind(ty(of)), TypeKind::Ref { to, .. } if to == e.ty),
            ExprKind::Ref { mutable, to } => matches!(t.kind(e.ty), TypeKind::Ref { mutable: m, to: x, .. } if m == mutable && x == ty(to)),
            ExprKind::Coerce(of) => match (t.kind(ty(of)), t.kind(e.ty)) {
                (TypeKind::Ref { mutable: m, to: a, .. }, TypeKind::Ref { mutable: n, to: b, .. }) => {
                    let unsized_ =
                        matches!((t.kind(a), t.kind(b)), (TypeKind::Array { elem: x, .. }, TypeKind::Slice { elem: y }) if x == y);
                    m >= n && ty(of) != e.ty && (a == b || unsized_)
                }
                _ => false,
            },
            ExprKind::Unary { op, of } => {
                fits(of, e.ty) && (e.ty == Ty::I64 || e.ty == Ty::NEVER || (op == UnOp::Not && (e.ty == Ty::U64 || e.ty == Ty::BOOL)))
            }
            ExprKind::Binary { op, left, right } => {
                let (l, r) = (ty(left), ty(right));
                let same = l == r || l == Ty::NEVER || r == Ty::NEVER;
                match op {
                    BinOp::And | BinOp::Or => fits(left, Ty::BOOL) && fits(right, Ty::BOOL) && e.ty == Ty::BOOL,
                    BinOp::Shl | BinOp::Shr => fits(left, e.ty) && (int(r) || r == Ty::NEVER),
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => same && e.ty == Ty::BOOL,
                    _ => fits(left, e.ty) && fits(right, e.ty),
                }
            }
            ExprKind::Assign { to, value } => (fits(value, ty(to)) || ty(to) == Ty::NEVER) && e.ty == Ty::UNIT,
            ExprKind::AssignOp { op, to, value } => {
                (fits(value, ty(to)) || ty(to) == Ty::NEVER || matches!(op, BinOp::Shl | BinOp::Shr) && int(ty(value))) && e.ty == Ty::UNIT
            }
            ExprKind::Call { def, args } => {
                let sig = view.signature(def).unwrap();
                let SigKind::Fn { params, ret } = &sig.kind else { panic!("a call of a struct") };
                let args = body.list(args);
                args.len() == params.len()
                    && args.iter().zip(params).all(|(&a, p)| ty(a) == Ty::NEVER || shown(ty(a)) == theirs(sig, p.ty))
                    && theirs(sig, *ret) == shown(e.ty)
            }
            ExprKind::CallBuiltin { which, args } => {
                let &[arg] = body.list(args) else { panic!("one argument each") };
                match which {
                    Builtin::Print => fits(arg, Ty::STR) && e.ty == Ty::UNIT,
                    Builtin::PrintI64 => fits(arg, Ty::I64) && e.ty == Ty::UNIT,
                    Builtin::Debug => [Ty::I64, Ty::U64, Ty::BOOL, Ty::STR, Ty::NEVER].contains(&ty(arg)) && e.ty == Ty::UNIT,
                    Builtin::AllocArray => (int(ty(arg)) || ty(arg) == Ty::NEVER) && shown(e.ty).starts_with("&mut ["),
                    Builtin::Len => {
                        let slice = |to| matches!(t.kind(to), TypeKind::Slice { .. });
                        matches!(t.kind(ty(arg)), TypeKind::Ref { mutable: false, to, .. } if slice(to)) && e.ty == Ty::I64
                    }
                    Builtin::Copy => {
                        matches!(t.kind(ty(arg)), TypeKind::Ref { mutable: false, to, .. } if to == e.ty && t.kind(to).storable())
                    }
                    Builtin::ToI64 | Builtin::ToU64 => false,
                }
            }
            ExprKind::Convert { of, .. } => (int(ty(of)) || ty(of) == Ty::NEVER) && int(e.ty),
            ExprKind::Struct { inits } => {
                let TypeKind::Struct(Instance { def, .. }) = t.kind(e.ty) else { panic!("a struct has a struct's type") };
                let sig = view.signature(def).unwrap();
                let mut given: Vec<u32> = body.inits(inits).iter().map(|i| i.field).collect();
                given.sort_unstable();
                given.iter().map(|&i| i as usize).eq(0..sig.fields().len())
                    && body
                        .inits(inits)
                        .iter()
                        .all(|i| ty(i.value) == Ty::NEVER || shown(ty(i.value)) == theirs(sig, sig.fields()[i.field as usize].ty))
            }
            ExprKind::Array { elems } => {
                matches!(t.kind(e.ty), TypeKind::Array { elem, len } if len == elems.len() as u64 && body.list(elems).iter().all(|&x| fits(x, elem)))
            }
            ExprKind::Repeat { value } => matches!(t.kind(e.ty), TypeKind::Array { elem, .. } if fits(value, elem)),
            ExprKind::Block { value, .. } => value.map_or(e.ty == Ty::UNIT || e.ty == Ty::NEVER, |v| ty(v) == e.ty),
            ExprKind::Let { local, init } => {
                let l = body.locals[local.0 as usize];
                e.ty == Ty::UNIT
                    && l.node == e.node
                    && init.is_none_or(|i| fits(i, l.ty))
                    && !matches!(t.kind(l.ty), TypeKind::Slice { .. })
            }
            ExprKind::If { cond, then, other } => {
                fits(cond, Ty::BOOL) && fits(then, e.ty) && other.map_or(e.ty == Ty::UNIT, |o| fits(o, e.ty))
            }
            ExprKind::While { cond, body } => fits(cond, Ty::BOOL) && fits(body, Ty::UNIT) && e.ty == Ty::UNIT,
            ExprKind::Loop { body: inner, breaks } => {
                fits(inner, Ty::UNIT)
                    && (!breaks.is_empty() || e.ty == Ty::NEVER)
                    && body.list(breaks).iter().all(|&b| match body.expr(b).kind {
                        ExprKind::Break(None) => e.ty == Ty::UNIT,
                        ExprKind::Break(Some(v)) => fits(v, e.ty),
                        _ => false,
                    })
            }
            ExprKind::Break(_) | ExprKind::Continue | ExprKind::Return(_) => e.ty == Ty::NEVER,
        };
        assert!(ok, "{i}: {e:?} of type {} in {body:?}", shown(e.ty));
    }
    // One tree, with nothing left over.
    let root = uses.pop().unwrap();
    assert_eq!((root, body.root.index()), (0, body.exprs().len() - 1));
    assert!(uses.iter().all(|&n| n == 1), "{uses:?}");
}

/// A body on one line, with the type of each `let` and each conversion.
fn dump(view: View<'_>, body: &Body, e: ExprId) -> String {
    let d = |e: ExprId| dump(view, body, e);
    let ty = |t: Ty| body.types.show(t, &|d| view.def_key(d).name);
    let all = |l: List| body.list(l).iter().map(|&e| d(e)).collect::<Vec<_>>().join(", ");
    let maybe = |e: Option<ExprId>| e.map_or_default(|e| format!(" {}", d(e)));
    let Expr { kind, ty: of, .. } = body.expr(e);
    match kind {
        ExprKind::Int { value, negative } => format!("{}{value}{}", if negative { "-" } else { "" }, ty(of)),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Str(i) => format!("{:?}", body.string(i)),
        ExprKind::Local(l) => format!("_{}", l.0),
        ExprKind::Field { base, index } => format!("{}.{index}", d(base)),
        ExprKind::Index { base, index } => format!("{}[{}]", d(base), d(index)),
        ExprKind::Deref(x) => format!("(*{})", d(x)),
        ExprKind::Ref { mutable, to } => format!("&{}{}", if mutable { "mut " } else { "" }, d(to)),
        ExprKind::Coerce(x) => format!("<{}>{}", ty(of), d(x)),
        ExprKind::Unary { op, of } => format!("{op:?}({})", d(of)),
        ExprKind::Binary { op, left, right } => format!("{op:?}({}, {})", d(left), d(right)),
        ExprKind::Assign { to, value } => format!("{} = {}", d(to), d(value)),
        ExprKind::AssignOp { op, to, value } => format!("{} {op:?}= {}", d(to), d(value)),
        ExprKind::Call { def, args } => format!("{}({})", view.def_key(def).name, all(args)),
        ExprKind::CallBuiltin { which, args } => format!("{}!({})", which.name(), all(args)),
        ExprKind::Convert { how, of: x } => format!("{}:{how:?}({})", ty(of), d(x)),
        ExprKind::Struct { inits } => {
            let inits = body.inits(inits).iter().map(|i| format!("{}: {}", i.field, d(i.value)));
            format!("{}{{{}}}", ty(of), inits.collect::<Vec<_>>().join(", "))
        }
        ExprKind::Array { elems } => format!("[{}]", all(elems)),
        ExprKind::Repeat { value } => format!("{}x{}", ty(of), d(value)),
        ExprKind::Block { stmts, value } => {
            let mut out = String::from("{");
            body.list(stmts).iter().for_each(|&s| write!(out, "{}; ", d(s)).unwrap());
            out + &value.map_or_default(d) + "}"
        }
        ExprKind::Let { local, init } => {
            format!("_{}: {}{}", local.0, ty(body.locals[local.0 as usize].ty), init.map_or_default(|i| format!(" = {}", d(i))))
        }
        ExprKind::If { cond, then, other } => {
            format!("if {} {}{}", d(cond), d(then), other.map_or_default(|o| format!(" else {}", d(o))))
        }
        ExprKind::While { cond, body } => format!("while {} {}", d(cond), d(body)),
        ExprKind::Loop { body, breaks } => format!("loop/{} {}", breaks.len(), d(body)),
        ExprKind::Break(v) => format!("break{}", maybe(v)),
        ExprKind::Continue => "continue".into(),
        ExprKind::Return(v) => format!("return{}", maybe(v)),
        ExprKind::Error => "error".into(),
    }
}

#[test]
fn a_body_says_what_the_text_leaves_unsaid() {
    let others = "struct P { x: i64, ok: bool }\nfn g(_p: &P, _xs: &[i64]) -> u64 { 0 }\n";
    for (text, want) in [
        (
            "fn f(p: &mut P, b: &mut [i64]) { p.x += b[1]; let _ = g(p, b); }",
            "{(*_0).0 Add= (*_1)[1i64]; _2: u64 = g(<&P>_0, <&[i64]>_1); }",
        ),
        (
            "fn f() { let a = [1, 2]; let _ = g(&P { ok: true, x: -(1) }, &a); }",
            "{_0: [i64; 2] = [1i64, 2i64]; _1: u64 = g(&P{1: true, 0: -1i64}, <&[i64]>&_0); }",
        ),
        ("fn f(u: u64) -> bool { 1 + 2 < u && (1 << 3) != u }", "{And(Lt(Add(1u64, 2u64), _0), Ne(Shl(1u64, 3i64), _0))}"),
        (
            "fn f() -> u64 { loop { if true { break 1 } break u64(2 + 3); } }",
            "{loop/2 {if true {break 1u64}; break u64:Stop(Add(2i64, 3i64)); }}",
        ),
        (
            "fn f() -> [u64; 2] { let x: [u64; 2] = [{ 7 }; 2]; if false { x } else { return [0, 1]; } }",
            "{_0: [u64; 2] = [u64; 2]x{7u64}; if false {_0} else {return [0u64, 1u64]; }}",
        ),
        (
            "fn f() { let x = 1; let x = !x; print(\"\\x41\"); let _y: &[bool] = alloc_array(x); }",
            "{_0: i64 = 1i64; _1: i64 = Not(_0); print!(\"A\"); _2: &[bool] = <&[bool]>alloc_array!(_1); }",
        ),
        (
            "fn f(a: [bool; 2], b: &mut [P], c: &[i64]) { print_i64(a.len() + b.len() + c.len()); let _ = [1].len(); let _ = (*c).len(); }",
            "{print_i64!(Add(Add(len!(<&[bool]>&_0), len!(<&[P]>_1)), len!(_2))); _3: i64 = len!(<&[i64]>&[1i64]); _4: i64 = len!(&(*_2)); }",
        ),
        (
            "fn f(p: &mut P, a: [P; 2], n: u64) -> P { let q = a.copy(); let _: [u64; 1] = [n.copy()]; let _ = q[0].x.copy(); p.copy() }",
            "{_3: [P; 2] = copy!(&_1); _4: [u64; 1] = [copy!(&_2)]; _5: i64 = copy!(&_3[0i64].0); copy!(<&P>_0)}",
        ),
        ("fn f(mut a: P) { ; while a.ok { continue; } a = P { x: 1, ok: false } }", "{while _0.1 {continue; }; _0 = P{0: 1i64, 1: false}}"),
    ] {
        let mut db = db(&[text, others]);
        let view = db.sync();
        assert_eq!(errors(view), [], "{text}");
        let body = view.type_check(defs(view).next().unwrap()).unwrap().body().unwrap();
        verify(view, body);
        assert_eq!(dump(view, body, body.root), want);
    }
}

#[test]
fn a_parameter_or_a_let_says_whether_it_is_mut() {
    let mut db = db(&["fn f(_a: i64, mut _b: i64) { let _c = 1; let mut _d = 2; }"]);
    let view = db.sync();
    let body = view.type_check(defs(view).next().unwrap()).unwrap().body().unwrap();
    assert_eq!(body.locals.iter().map(|l| l.mutable).collect::<Vec<_>>(), [false, true, false, true]);
    assert_eq!(body.params, 2);
}

/// Bytes give the value back, in a database that numbers definitions otherwise, and no other bytes do.
fn persists(files: &[String]) {
    let mut one = db(files);
    let mut other = db(&[] as &[&str]);
    for (i, text) in files.iter().enumerate().rev() {
        other.set_source(&format!("m{i}.rok"), text.clone()).unwrap();
        other.sync();
    }
    let (one, other) = (one.sync(), other.sync());
    for (&a, &b) in one.files().iter().zip(other.files()) {
        for (&a, &b) in one.items(a).defs.iter().zip(other.items(b).defs.iter()) {
            assert_eq!(one.def_key(a), other.def_key(b));
            for kind in [QueryKind::Signature, QueryKind::Resolve, QueryKind::TypeCheck] {
                assert_eq!(one.said(kind, a), other.said(kind, b), "{}", kind.name());
            }
            let write = |def: DefId, out: &mut Vec<u8>| out.extend_from_slice(&def.0.to_le_bytes());
            let read = |from: &mut &[u8]| {
                let (head, rest) = from.split_first_chunk()?;
                *from = rest;
                Some(DefId(u32::from_le_bytes(*head)))
            };
            let (checked, resolved) = (one.type_check(a).unwrap(), one.resolve(a).unwrap());
            let bytes = encode_checked(checked, &write);
            assert_eq!(decode_checked(&bytes, &read).as_ref(), Some(checked));
            assert_eq!(decode_resolved(&encode_resolved(resolved, &write), &read).as_ref(), Some(resolved));
            for cut in [0, bytes.len() / 2, bytes.len() - 1] {
                assert_eq!(decode_checked(&bytes[..cut], &read), None);
            }
        }
    }
}

#[test]
fn generated_typed_programs_have_no_error_and_their_bodies_hold_together() {
    let mut exprs = 0;
    for seed in 0..1500 {
        let p = typed(seed);
        let mut db = db(&p.files);
        let view = db.sync();
        assert_eq!(errors(view), [], "seed {seed}:\n{}", p.files.join("//#\n"));
        for def in defs(view) {
            assert!(!view.type_check(def).unwrap().broken, "seed {seed}: a syntax error in\n{}", p.files.join("//#\n"));
            if let Some(body) = view.type_check(def).unwrap().body() {
                verify(view, body);
                exprs += body.exprs().len();
            }
        }
        if seed % 20 == 0 {
            persists(&p.files);
        }
    }
    assert!(exprs > 50_000, "{exprs} expressions");
}

#[test]
fn one_word_changed_is_one_error_in_that_definition() {
    let (mut tried, mut fixes) = (0, 0);
    for seed in 0..400 {
        let p = typed(seed);
        let mut db = db(&p.files);
        for m in &p.mistakes {
            let Mistake { file, start, end, word } = *m;
            let path = format!("m{file}.rok");
            let mut text = p.files[file].clone();
            text.replace_range(start..end, word);
            db.set_source(&path, text.clone()).unwrap();
            let view = db.sync();
            let found = errors(view);
            assert_eq!(found.len(), 1, "seed {seed}, {word} at {start}: {found:?} in\n{text}");
            let (at, span) = view
                .node_span(found[0].0, crate::syntax::NodeId(view.def_syntax(found[0].0).unwrap().0.as_ref().unwrap().tree.root().0))
                .unwrap();
            assert_eq!(view.path(at), path);
            let def = found[0].0;
            let d = &view.type_check(def).unwrap().diagnostics[0];
            if d.code == Code::UnusedVariable {
                assert!(d.related.len() <= 8);
                let fix = view.show(def, d).unwrap().fix.unwrap();
                let after = apply(&text, &fix);
                db.set_source(&path, after.clone()).unwrap();
                assert_eq!(errors(db.sync()), [], "seed {seed}: {fix:?} of\n{text}\ngives\n{after}");
                fixes += 1;
            }
            assert!(span.start as usize <= start && start < span.end as usize, "seed {seed}: the error is in another definition");
            db.set_source(&path, p.files[file].clone()).unwrap();
            tried += 1;
        }
    }
    assert!(tried > 2000 && fixes > 200, "{tried} mistakes, {fixes} fixed");
}

#[test]
fn nonsense_never_panics_and_is_never_let_through() {
    let mut rng = Rng(7);
    let (mut kept, mut whole) = (0, 0);
    for seed in 0..3000 {
        let texts = match seed % 3 {
            0 => vec![program(seed, false)],
            1 => vec![damaged(seed, &mut rng)],
            // A typed program with a piece of it moved.
            _ => {
                let mut files = typed(seed).files;
                let text = &mut files[0];
                let [a, b, c] = [(); 3].map(|()| (0..=rng.below(text.len() + 1)).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0));
                let piece: String = text[a.min(b)..a.max(b)].chars().take(40).collect();
                text.insert_str(c, &piece);
                files
            }
        };
        let mut db = db(&texts);
        let view = db.sync();
        errors(view);
        for def in defs(view) {
            let checked = view.type_check(def).unwrap();
            let syntax = view.def_syntax(def).unwrap().0.as_ref().unwrap().tree.diagnostics().len();
            assert!(syntax == 0 || checked.broken);
            kept += usize::from(syntax > 0 && !checked.diagnostics.is_empty());
            if let Some(body) = checked.body() {
                verify(view, body);
                whole += 1;
            }
        }
        if seed % 50 == 0 {
            persists(&texts);
        }
    }
    assert!(kept > 50 && whole > 300, "{kept} definitions with both kinds of error, {whole} with none");
}

/// Every kind of expression in every place, whatever its type: what is let through holds together, and what isn't
/// says why.
#[test]
fn expressions_put_together_blindly_are_right_or_reported() {
    // One compiler for a quarter of them, in which only `f` is new each time: what is around it is the same, and is checked once.
    let quarter = |first: u64| {
        let mut db = db(&["", ""]);
        let (mut whole, mut wrong) = (0, 0);
        for seed in (first..40_000).step_by(4) {
            let text = mixed(seed);
            let (around, f) = text.split_at(text.find("fn f(").unwrap());
            db.set_source("m0.rok", around.to_string()).unwrap();
            db.set_source("m1.rok", f.to_string()).unwrap();
            let view = db.sync();
            let found = errors(view);
            wrong += usize::from(!found.is_empty());
            for def in defs(view) {
                let checked = view.type_check(def).unwrap();
                assert_eq!(view.def_syntax(def).unwrap().0.as_ref().unwrap().tree.diagnostics().len(), 0, "{text}");
                assert_eq!(checked.broken, found.iter().any(|e| e.0 == def), "seed {seed}: {found:?} in {text}");
                if view.def_key(def).name == "f"
                    && let Some(body) = checked.body()
                {
                    verify(view, body);
                    whole += 1;
                }
            }
        }
        let ran = db.stats().get(QueryKind::TypeCheck).executed;
        assert!(ran <= 10_002, "{ran} definitions were checked");
        (whole, wrong)
    };
    let (whole, wrong) = std::thread::scope(|scope| {
        let all = [0, 1, 2, 3].map(|first| scope.spawn(move || quarter(first)));
        all.map(|t| t.join().unwrap()).into_iter().fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1))
    });
    assert_eq!(whole + wrong, 40_000);
    assert!(whole > 1500, "{whole} right");
}

/// A function that uses something wrong isn't compiled, and says nothing: the error is told where it is.
#[test]
fn what_uses_something_wrong_has_no_body() {
    for (wrong, f) in [
        ("fn g() -> Foo { 1 }", "fn f() { g(); }"),
        ("fn g(x: Foo) {}", "fn f() { if true { g(1); } }"),
        ("fn g() -> Foo { 1 }", "fn f() { let _x = if true { g() } else { [1][0] }; }"),
        ("fn g(x: i64 y: i64) {}", "fn f() { g(1, 2); }"),
        ("struct A { a: A }", "fn f(_a: A) {}"),
        ("struct A { b: [B; 2] } struct B { a: A }", "fn f(_b: &B) { let _x = 1; }"),
        ("struct A { a: A } struct B { a: A } struct C { b: [B; 1] }", "fn f(_c: &[C]) {}"),
        ("struct A { a: A } fn g(a: &A) {}", "fn f() { g(return); }"),
        ("struct A { a: Foo } struct B { a: A }", "fn f(_b: &B) {}"),
        ("struct A { x: i64, x: i64 }", "fn f() { let _ = A { x: 1 }; }"),
        ("struct A { x: i64 y: i64 }", "fn f(a: &A) -> i64 { a.x }"),
    ] {
        let mut db = db(&[f, wrong]);
        let view = db.sync();
        let checked = view.type_check(defs(view).next().unwrap()).unwrap();
        assert_eq!((checked.diagnostics.len(), checked.broken, checked.body()), (0, true, None), "{f} with {wrong}");
        let syntax = |d: DefId| !view.def_syntax(d).unwrap().0.as_ref().unwrap().tree.diagnostics().is_empty();
        assert!(!errors(view).is_empty() || defs(view).any(syntax), "{wrong} says nothing");
    }
    // Nor is a struct right that holds a wrong one.
    let mut holds = db(&["struct B { a: [A; 2] }", "struct A { a: Foo }"]);
    let view = holds.sync();
    let b = view.type_check(defs(view).next().unwrap()).unwrap();
    assert_eq!((b.diagnostics.len(), b.broken), (0, true));
    // What is wrong inside a body is no concern of its callers, and neither is a struct found twice.
    for (other, f) in [
        ("fn g() -> i64 { true }", "fn f() { let _ = g(); }"),
        ("fn g() -> i64 { 1 + }", "fn f() { let _ = g(); }"),
        ("struct A { x: i64 } struct B { a: A, b: [A; 2] } struct C { b: B, a: A }", "fn f(c: C) -> i64 { c.b.a.x }"),
    ] {
        let mut db = db(&[f, other]);
        let view = db.sync();
        assert!(view.type_check(defs(view).next().unwrap()).unwrap().body().is_some(), "{f} with {other}");
    }
}

fn last_of(body: &Body) -> usize {
    body.exprs.len() - 1
}

type Break<'b> = &'b dyn Fn(&mut Body);

thread_local! {
    static SPOIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes a mistake in the checker's place, if this thread asked for it.
pub(super) fn spoil(body: &mut Option<Body>) {
    if SPOIL.get()
        && let Some(e) = body.as_mut().and_then(|b| b.exprs.last_mut())
    {
        e.ty = infer::INT;
    }
}

/// A body with a flaw is never handed on: a debug build stops, and any other says so.
#[test]
fn a_mistake_of_the_checker_gives_no_body() {
    let mut db = db(&["fn f() {}"]);
    let view = db.sync();
    let def = defs(view).next().unwrap();
    SPOIL.set(true);
    let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let checked = view.type_check(def).unwrap();
        assert!(checked.broken && checked.body().is_none());
        checked.diagnostics[0].message.clone()
    }));
    SPOIL.set(false);
    assert_eq!(said.is_err(), cfg!(debug_assertions));
    let said = said.unwrap_or_else(|panic| *panic.downcast::<String>().unwrap());
    assert!(said.contains("never settled"), "{said}");
}

/// The last look at a body finds what the checker should never leave in one.
#[test]
fn a_body_with_a_flaw_is_found() {
    let mut db = db(&["fn f(s: &[i64]) -> i64 { let _x = [1]; let _ = &*s; while true { break; } *&2 }"]);
    let view = db.sync();
    let def = defs(view).next().unwrap();
    let (sig, body) = (view.signature(def).unwrap(), view.type_check(def).unwrap().body().unwrap());
    assert_eq!(flaw::flaw(body, sig), None);
    let the = |is: &dyn Fn(ExprKind) -> bool| body.exprs.iter().position(|e| is(e.kind)).unwrap();
    let broke = the(&|k| matches!(k, ExprKind::Break(_)));
    let whiles = the(&|k| matches!(k, ExprKind::While { .. }));
    let truth = the(&|k| matches!(k, ExprKind::Bool(_)));
    let ExprKind::Block { stmts, .. } = body.exprs[last_of(body)].kind else { unreachable!() };
    let last = last_of(body);
    let slice = (7..100).map(Ty).find(|&t| matches!(body.types.kind(t), TypeKind::Slice { .. })).unwrap();
    let deref = body.exprs.iter().position(|e| e.ty == slice).unwrap();
    let make: &[(&str, Break<'_>)] = &[
        ("never settled", &|b| b.exprs[last].ty = infer::INT),
        ("never settled", &|b| b.locals[1].ty = infer::EMPTY),
        ("never settled", &|b| b.types.more[0].kind = TypeKind::Slice { elem: infer::ALLOC }),
        ("never reported", &|b| b.exprs[0].ty = Ty::ERROR),
        ("never reported", &|b| b.exprs[0].kind = ExprKind::Error),
        ("never reported", &|b| b.locals[0].ty = Ty::ERROR),
        ("can't be stored", &|b| b.types.more.push(TypeData { kind: TypeKind::Array { elem: slice, len: 1 }, marks: Marks(0) })),
        ("can't be stored", &|b| b.types.more.push(TypeData { kind: TypeKind::Slice { elem: Ty::NEVER }, marks: Marks(0) })),
        ("no size", &|b| b.locals[1].ty = slice),
        ("never given", &|b| b.exprs[last].ty = slice),
        // The `&` around it is another expression.
        ("no size", &|b| b.exprs[deref + 1].kind = ExprKind::Coerce(ExprId::new(deref))),
        ("never given", &|b| b.exprs[last].kind = ExprKind::Block { stmts, value: None }),
        ("never given", &|b| b.exprs[last] = Expr { ty: Ty::UNIT, kind: ExprKind::Block { stmts, value: None }, ..b.exprs[last] }),
        ("never given", &|b| b.exprs[last] = Expr { ty: Ty::NEVER, kind: ExprKind::Block { stmts, value: None }, ..b.exprs[last] }),
        ("never given", &|b| b.exprs[broke].kind = ExprKind::Return(None)),
        // It would end only if nothing left it.
        ("never given", &|b| (b.exprs[truth].kind, b.exprs[truth].ty, b.exprs[whiles].ty) = (ExprKind::Break(None), Ty::NEVER, Ty::NEVER)),
        ("never given", &|b| b.locals[1].ty = Ty::NEVER),
    ];
    for (i, (want, make)) in make.iter().enumerate() {
        let mut bad = body.clone();
        make(&mut bad);
        let d = flaw::flaw(&bad, sig).unwrap_or_else(|| panic!("{i} isn't found"));
        assert!(d.code == Code::Internal && d.message.contains(want), "{i}: {}", d.message);
    }
}

fn apply(text: &str, fix: &ShownFix) -> String {
    let mut after = text.to_string();
    assert!(fix.edits.is_sorted_by(|a, b| a.span.end <= b.span.start), "{fix:?}");
    fix.edits.iter().rev().for_each(|e| after.replace_range(e.span.start as usize..e.span.end as usize, &e.message));
    after
}

#[test]
fn a_fix_makes_the_error_go_away() {
    for (text, fixed) in [
        ("fn f(n: u64) { let i = 0; while i < n {} }", "fn f(n: u64) { let i = 0u64; while i < n {} }"),
        (
            "fn f(n: u64) { let i = (0x1_f); let _ = n == i * i + 1; let _ = i == n; }",
            "fn f(n: u64) { let i = (0x1_fu64); let _ = n == i * i + 1; let _ = i == n; }",
        ),
        (
            "fn f(n: u64) -> u64 { let mut i = if n == 1 { 2 } else { 3 }; i = n; i }",
            "fn f(n: u64) -> u64 { let mut i: u64 = if n == 1 { 2 } else { 3 }; i = n; i }",
        ),
        ("fn f(n: u64) { let i = 0; while i + 64 < n {} }", "fn f(n: u64) { let i = 0u64; while i + 64 < n {} }"),
        ("fn f(xs: &[i64]) { (xs[0] + 1); }", "fn f(xs: &[i64]) { let _ = (xs[0] + 1); }"),
        ("fn f(c: bool) { if c { 1 } else { 2 }; }", "fn f(c: bool) { let _ = if c { 1 } else { 2 }; }"),
        ("fn f(c: bool) { if c {} /* é */ f(c); u64(1); }", "fn f(c: bool) { if c {} /* é */ f(c); let _ = u64(1); }"),
        ("fn f(x: i64) -> i64 { x + 1; }", "fn f(x: i64) -> i64 { x + 1 }"),
        ("fn f() { let x = 1; }", "fn f() {  }"),
        ("fn f(a: i64, mut b: i64) -> i64 { a }", "fn f(a: i64, mut _b: i64) -> i64 { a }"),
        ("fn f(mut b: [i64; 2]) { b[0] = 1; b = [2; 2]; }", "fn f(mut _b: [i64; 2]) { _b[0] = 1; _b = [2; 2]; }"),
        // What it does stays, and so does what that needs.
        ("fn f(c: bool) { let y = !c; let mut x = f(y); let _ = c; x = {}; }", "fn f(c: bool) { let y = !c; let _ = f(y); let _ = c;  }"),
        (
            "fn f(p: i64, c: bool) { let y = p ^ 2; let mut z = 0; z |= y; let x = [z; 2]; if c { let _ = p; } else { z = 1 } }",
            "fn f(p: i64, c: bool) {     if c { let _ = p; } else {  } }",
        ),
        ("fn g() -> i64 { 1 } fn f() { let mut x = 0; x = g(); }", "fn g() -> i64 { 1 } fn f() {  let _ = g(); }"),
        ("fn f() { let x = { print(\"a\"); 1 }; }", "fn f() { let _ = { print(\"a\"); 1 }; }"),
        ("fn f() { let x = { debug(1); 1 }; }", "fn f() { let _ = { debug(1); 1 }; }"),
        // `n` is still read, though what is taken out reads it, and is in something else that is.
        (
            "fn f(n: i64) -> i64 { let n = n * 2; let mut last = n; last = if n > 1 { let d = last ^ n; n } else { 0 }; n }",
            "fn f(n: i64) -> i64 { let n = n * 2;   n }",
        ),
        // The type that the variable said stays.
        (
            "fn g() {} fn f() { let mut x: u64 = 0; x = { g(); 18446744073709551615 }; }",
            "fn g() {} fn f() {  let _: u64 = { g(); 18446744073709551615 }; }",
        ),
        ("fn g() {} fn f() { let mut x: &[u64] = &[1]; x = { g(); &[] }; }", "fn g() {} fn f() {  let _: &[u64] = { g(); &[] }; }"),
        ("fn f(c: bool) -> i64 { if c { 1; } else { 2; } }", "fn f(c: bool) -> i64 { if c { 1 } else { 2 } }"),
        (
            "fn f(c: bool) -> u64 { let x: u64 = if c { 1; } else { return 2; }; x }",
            "fn f(c: bool) -> u64 { let x: u64 = if c { 1 } else { return 2; }; x }",
        ),
        ("fn f(c: bool) -> i64 { let x = if c { 1; } else { 2 }; x }", "fn f(c: bool) -> i64 { let x = if c { 1 } else { 2 }; x }"),
        ("fn f(c: bool) -> i64 { let x = if c { 1 } else { 2; }; x }", "fn f(c: bool) -> i64 { let x = if c { 1 } else { 2 }; x }"),
        ("fn f() -> u64 { 1 + 2; }", "fn f() -> u64 { 1 + 2 }"),
        // There is no other way to write these.
        ("fn g() -> i64 { 1 } fn f() { let mut x = 0; x += g(); }", "fn g() -> i64 { 1 } fn f() { let mut _x = 0; _x += g(); }"),
        ("fn f() { let mut x = 0; let _ = { let _a = x = 1; }; }", "fn f() { let mut _x = 0; let _ = { let _a = _x = 1; }; }"),
        ("fn f() { let x = { let mut y = 1; let z = y; y = z; 2 }; }", "fn f() {  }"),
        // So does what may stop the program.
        ("fn f(xs: &[i64], i: i64) { let x = xs[i]; }", "fn f(xs: &[i64], i: i64) { let _ = xs[i]; }"),
        ("fn f(xs: [i64; 2]) { let x = xs[2]; }", "fn f(xs: [i64; 2]) { let _ = xs[2]; }"),
        ("fn f(n: i64) { let mut x = 0u64; x = u64(n); }", "fn f(n: i64) {  let _: u64 = u64(n); }"),
        ("fn f(n: i64) { let x = [-n, 1 << n]; }", "fn f(n: i64) { let _ = [-n, 1 << n]; }"),
        ("fn f(n: i64) { let x = 1 / n; }", "fn f(n: i64) { let _ = 1 / n; }"),
        ("fn f(n: i64) { let x = n % -1; }", "fn f(n: i64) { let _ = n % -1; }"),
        ("fn f(n: i64) { let x = n > 1 && n + 1 > 2; }", "fn f(n: i64) { let _ = n > 1 && n + 1 > 2; }"),
        ("fn f() { let x = alloc_array(1); }", "fn f() { let _ = alloc_array(1); }"),
        ("fn f() { let x = 9223372036854775807 + 1; }", "fn f() { let _ = 9223372036854775807 + 1; }"),
        ("fn f() { let x = 0u64 - 1; }", "fn f() { let _ = 0u64 - 1; }"),
        ("fn f() { let mut x = 0; x += 1; }", "fn f() { let mut _x = 0; _x += 1; }"),
        ("fn f(i: i64) { let mut xs = [0; 2]; xs[i] = 1; }", "fn f(i: i64) { let mut _xs = [0; 2]; _xs[i] = 1; }"),
        // This can't.
        ("fn f(xs: [i64; 2]) { let x = xs[1] / 2 % -3 >> 63 & 1 << 5; let _ = xs; }", "fn f(xs: [i64; 2]) {  let _ = xs; }"),
        ("fn f() { let x = u64(60 * 60 * 24 - 1) / 7; }", "fn f() {  }"),
        ("fn f(n: u64) { let x = u64(n); let _ = n; }", "fn f(n: u64) {  let _ = n; }"),
        ("fn f() { let x = 18446744073709551615u64 - 1; }", "fn f() {  }"),
        ("fn f() { let mut xs = [0; 2]; xs[1] = 1; }", "fn f() {   }"),
        ("fn f(xs: [i64; 2]) { let _ = xs.copy; }", "fn f(xs: [i64; 2]) { let _ = xs.copy(); }"),
        ("fn f(xs: &[i64]) -> i64 { xs.len }", "fn f(xs: &[i64]) -> i64 { xs.len() }"),
    ] {
        let mut db = db(&[text]);
        let view = db.sync();
        let def = defs(view).find(|&d| !view.type_check(d).unwrap().diagnostics.is_empty()).unwrap_or_else(|| panic!("no error in {text}"));
        let [d] = &view.type_check(def).unwrap().diagnostics[..] else { panic!("one error in {text}") };
        let fix = view.show(def, d).unwrap().fix.unwrap_or_else(|| panic!("no fix of {d:?} in {text}"));
        let after = apply(text, &fix);
        assert_eq!(after, fixed);
        db.set_source("m0.rok", after).unwrap();
        assert_eq!(errors(db.sync()), []);
    }
}

/// What only an unused variable used has an error of its own then, if it can't go with it: a parameter, and a variable whose value
/// has to be kept but can't be without it.
#[test]
fn a_fix_leaves_what_it_cannot_take_out() {
    for (text, fixed, left) in [
        ("fn f(n: i64) { let a = n; }", "fn f(n: i64) {  }", "name it `_n`"),
        ("fn f(mut n: i64) { n = 2; let a = n; }", "fn f(mut n: i64) { n = 2;  }", "name it `_n`"),
        ("fn f() { let mut y = 0; y += 1; let a = [y; 2]; }", "fn f() { let mut y = 0; y += 1;  }", "name it `_y`"),
    ] {
        let mut db = db(&[text]);
        for (text, message) in [(text, "remove `a`"), (fixed, left)] {
            db.set_source("m0.rok", text.into()).unwrap();
            let view = db.sync();
            let def = defs(view).next().unwrap();
            let [d] = &view.type_check(def).unwrap().diagnostics[..] else { panic!("one error in {text}") };
            let fix = view.show(def, d).unwrap().fix.unwrap();
            assert_eq!((fix.message.as_str(), d.suggestion().unwrap().is_safe()), (message, text != fixed));
            if text != fixed {
                assert_eq!(apply(text, &fix), fixed);
            }
        }
    }
}

/// What a piece of code with an error in it does isn't known, so nothing takes it out.
#[test]
fn there_is_no_fix_where_something_else_is_wrong() {
    let load = "fn load() -> i64 { print(\"\"); 1 } ";
    for body in [
        "let big = if load().length() > 2 { 1 } else { 0 };",
        "let mut x = 1; x = if load() { 1 } else { 0 };",
        "let mut x = 1; x += load().y;",
        "let y = load(); let x = [y, true][0] == 1 && load();",
        "let x = { load(); 2 };",
    ] {
        let mut db = db(&[format!("{load}fn f() {{ {body} }}")]);
        let view = db.sync();
        let def = defs(view).nth(1).unwrap();
        let found = &view.type_check(def).unwrap().diagnostics;
        let unused: Vec<_> = found.iter().filter(|d| d.code == Code::UnusedVariable).collect();
        assert!(found.len() > unused.len(), "{body}");
        assert!(
            unused.iter().all(|d| d.fix.is_none() && !d.related.iter().any(|r| r.message.contains("used only"))),
            "{unused:?} in {body}"
        );
    }
}

/// What a program's functions are compiled to, and its errors, without the numbers of nodes.
fn compiled(text: &str) -> (Vec<String>, String) {
    let mut db = db(&[text]);
    let view = db.sync();
    let bodies: Vec<_> = defs(view).filter_map(|d| Some((d, view.body(d)?))).collect();
    let mir = crate::mir::print(&bodies, &|d| view.def_key(d).name.to_string());
    let mut parts = mir.split(" @");
    let first = parts.next().unwrap().to_string();
    let mir = parts.fold(first, |s, part| s + part.trim_start_matches(|c: char| c.is_ascii_digit()));
    (errors(view).into_iter().map(|e| e.1).collect(), mir)
}

/// The text with a contract on each function.
fn with_contracts(text: &str, contract: &str) -> String {
    let tree = crate::syntax::parse(text).unwrap();
    let mut out = text.to_string();
    for item in tree.items().into_iter().rev() {
        if let Some(body) = tree.children_rev(item).find(|&n| tree.kind(n) == crate::syntax::Kind::Block) {
            out.insert_str(tree.span(body).start as usize, contract);
        }
    }
    out
}

/// Clauses aren't checked yet, and whatever is in one, the function is what it is without it.
#[test]
fn a_contract_changes_no_body_and_no_error() {
    // Names that are nowhere, a `let` and a block, what isn't a `bool`, and an assignment.
    let contract = " requires amuont > 0 requires zz = 1 ensures result == old(zz.len()) \
                    ensures ({ let zz: Zz = Zz { a: [result; 2] }; zz }) ensures \"\" ";
    let (mut lines, mut wrong) = (0, 0);
    for seed in 0..400 {
        for text in [typed(seed).files.concat(), mixed(seed)] {
            let with = with_contracts(&text, contract);
            assert!(with.len() > text.len());
            let (plain, contracted) = (compiled(&text), compiled(&with));
            assert_eq!(plain, contracted, "seed {seed}:\n{with}");
            lines += plain.1.lines().count();
            wrong += plain.0.len();
        }
    }
    assert!(lines > 5000 && wrong > 100, "{lines} lines of MIR, {wrong} errors");
}

#[test]
fn the_contracts_of_the_document_leave_their_functions_right() {
    let doc = include_str!("../../docs/contracts.md");
    for text in doc.split("```rok\n").skip(1).filter_map(|rest| rest.split("```").next()) {
        assert_eq!(compiled(text).0, Vec::<String>::new(), "{text}");
    }
}

/// Taking such a parameter out, or naming it `_n` as the error would say, breaks the condition.
#[test]
fn a_parameter_that_only_a_contract_reads_is_used() {
    let unused = "R0223 ";
    for (text, errors) in [
        ("fn f(n: i64) {}", 1),
        ("fn f(n: i64) requires n > 0 {}", 0),
        ("fn f(n: i64) ensures old(n) > 0 {}", 0),
        ("fn f(n: i64, m: i64) requires n > 0 {}", 1),
        ("fn f(n: i64) requires n > 0 { let a = n; }", 1),
        ("fn requires(requires: i64) requires true {}", 1),
    ] {
        let found = compiled(text).0;
        assert_eq!(found.len(), errors, "{found:?} in {text}");
        assert!(found.iter().all(|e| e.starts_with(unused)), "{found:?} in {text}");
    }
    let mut db = db(&["fn f(n: i64) requires n > 0 { let a = n; }"]);
    let view = db.sync();
    let def = defs(view).next().unwrap();
    let d = &view.type_check(def).unwrap().diagnostics[0];
    assert!(!d.related.iter().any(|r| r.message.starts_with("`n`")), "{d:?}");
}

/// What is read in a statement inside another is read once.
#[test]
fn nothing_that_is_used_is_said_to_be_unused() {
    for text in [
        "fn f(a: i64, b: i64) -> i64 { let x = if a > b { let diff = a - b; a } else { b }; a + b }",
        "fn f(y: i64) -> i64 { let mut b = 0; let a = if y > 0 { b = y; b } else { f(1) }; y }",
        "fn f(n: i64) -> i64 { let y = n + 1; let mut x = y; x = { let t = x + y; 5 }; y }",
        "fn f(n: i64) -> i64 { let n = n * 2; let mut last = n; let mut i = 0; while i < 3 { last = if i > 1 { let d = last - n; i } else { 0 }; i += 1; } n }",
    ] {
        let mut db = db(&[text]);
        let view = db.sync();
        let def = defs(view).next().unwrap();
        for d in &view.type_check(def).unwrap().diagnostics {
            assert_eq!(d.code, Code::UnusedVariable);
            let wrong = |r: &Related| {
                ["`y`", "`n`", "`b` is used only by"].iter().any(|n| r.message.starts_with(n)) || r.message.starts_with("`a`")
            };
            assert!(!d.related.iter().any(wrong), "{d:?} in {text}");
        }
    }
}

/// The work grows with what goes, and not with its square.
#[test]
fn many_unused_variables_are_one_error_for_each_cause() {
    let n = 20_000;
    let mut db = db(&[format!("fn f(x: i64) {{ {} }}", "let x = x; ".repeat(n))]);
    let view = db.sync();
    let def = defs(view).next().unwrap();
    let [d] = &view.type_check(def).unwrap().diagnostics[..] else { panic!("one error") };
    assert_eq!((d.related.len(), d.fix.as_ref().unwrap().edits.len()), (8, n));
    let mut text = String::from("fn f(x: i64) { let mut y = x; ");
    for i in 0..n {
        write!(text, "let v{i} = y; y = 1; ").unwrap();
    }
    db.set_source("m0.rok", text + "}").unwrap();
    assert_eq!(errors(db.sync()).len(), n);
}

/// Each error looks at what came before it, so this is the worst there is.
#[test]
fn many_variables_of_the_wrong_type_are_each_reported_once() {
    let n = 4000;
    let (mut lets, mut uses) = (String::new(), String::new());
    for i in 0..n {
        write!(lets, "let v{i} = 0; ").unwrap();
        write!(uses, "while v{i} + 1 < n {{}} ").unwrap();
    }
    let mut db = db(&[format!("fn f(n: u64) {{ {lets}{uses} }}")]);
    let found = errors(db.sync());
    assert_eq!(found.len(), n);
    assert!(found.iter().all(|e| e.1.starts_with("R0201 both sides of `<`")), "{found:?}");
}

/// Neither how long a chain is nor how deep the parser lets it nest may overflow the stack.
#[test]
fn long_chains_and_deep_nesting_are_checked() {
    let n = 50_000;
    let deep = |open: &str, x: &str, close: &str| format!("{}{x}{}", open.repeat(80), close.repeat(80));
    for body in [
        format!("x = 1{};", " + 1".repeat(n)),
        format!("x = 1{} + x;", " + 1".repeat(n)),
        format!("let _y: u64 = 1{};", " + 1".repeat(n)),
        format!("if x == 0 {{}}{}", " else if x == 1 {}".repeat(n)),
        format!("x = if x == 0 {{ 1 }}{} else {{ 2 }};", " else if x == 1 { 3 }".repeat(n)),
        "let x = x; ".repeat(n),
        format!("x = {};", deep("(", "1", ")")),
        format!("x = {};", deep("{ ", "1", " }")),
        format!("let _y = {};", deep("[", "1", "]")),
        format!("let _y: {} = y;", deep("[", "i64", "; 1]")),
        format!("let _y = [{}];", "1, ".repeat(n) + "x"),
    ] {
        let mut db = db(&[format!("fn f(mut x: i64) {{ {body} print_i64(x); }}")]);
        let view = db.sync();
        let found = errors(view);
        assert!(found.is_empty() || (found.len() == 1 && body.contains("= y")), "{:?} for {}", found, &body[..60]);
    }
}
