//! Random macros and calls from fixed seeds, each against an answer found another way.

use std::fmt::Write as _;

use super::{hole, tree};
use crate::macros::*;
use crate::syntax::{Kind, NodeId, Tree, parse};
use crate::testgen::{Rng, program};

fn slice<'a>(t: &Tree, text: &'a str, n: NodeId) -> &'a str {
    let s = t.span(n);
    &text[s.start as usize..s.end as usize]
}

fn nodes(t: &Tree) -> impl Iterator<Item = NodeId> {
    (0..u32::try_from(t.len()).unwrap()).map(NodeId)
}

fn is_expr(k: Kind) -> bool {
    use Kind::*;
    matches!(
        k,
        Literal
            | NameExpr
            | ParenExpr
            | ArrayExpr
            | ArrayRepeatExpr
            | StructExpr
            | CallExpr
            | IndexExpr
            | FieldExpr
            | PrefixExpr
            | RefExpr
            | BinExpr
            | IfExpr
            | WhileExpr
            | LoopExpr
            | BreakExpr
            | ContinueExpr
            | ReturnExpr
            | Block
    )
}

/// The tree without its parentheses and commas: what must survive an expansion.
fn shape(t: &Tree, text: &str, n: NodeId, out: &mut String, swap: &mut dyn FnMut(NodeId, &mut String) -> bool) {
    if swap(n, out) {
        return;
    }
    let paren = t.kind(n) == Kind::ParenExpr;
    // `S { x }` is `S { x: x }`, which it becomes if `x` gets another name.
    if t.kind(n) == Kind::FieldInit && t.children(n).is_empty() {
        let x = t.token_text(text, t.token_range(n).0);
        return write!(out, "(FieldInit {x} : (NameExpr {x} ) ) ").unwrap();
    }
    if !paren {
        write!(out, "({:?} ", t.kind(n)).unwrap();
    }
    let (mut at, end) = t.token_range(n);
    let tokens = |from: usize, to: usize, out: &mut String| {
        for i in from..to {
            if !paren && !matches!(t.tokens().kind(i), Kind::Comma | Kind::Eof) {
                write!(out, "{} ", t.token_text(text, i)).unwrap();
            }
        }
    };
    for c in t.children(n) {
        let (from, to) = t.token_range(c);
        tokens(at, from, out);
        shape(t, text, c, out, swap);
        at = to;
    }
    tokens(at, end, out);
    if !paren {
        out.push_str(") ");
    }
}

/// Replaces nodes of a text, none inside another, by other texts.
fn replace(t: &Tree, text: &str, parts: &[(NodeId, String)]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (n, new) in parts {
        let s = t.span(*n);
        // A comment to the end of the line could otherwise swallow what follows.
        writeln!(out, "{} {new}", &text[at..s.start as usize]).unwrap();
        at = s.end as usize;
    }
    out + &text[at..]
}

/// Whether a node is in a function's body, where calls of macros are allowed.
fn in_body(t: &Tree, n: NodeId) -> bool {
    let (from, to) = t.token_range(n);
    let bodies = t.items().into_iter().filter(|&i| t.kind(i) == Kind::Fn).filter_map(|i| t.children_rev(i).next());
    bodies.map(|b| t.token_range(b)).any(|(start, end)| start <= from && to <= end)
}

/// Up to `max` nodes of `t` under `top` that are expressions, in order and none inside another.
fn choose(rng: &mut Rng, t: &Tree, top: NodeId, max: usize) -> Vec<NodeId> {
    let (from, to) = t.token_range(top);
    let inside = |n: &NodeId| *n < top && is_expr(t.kind(*n)) && t.token_range(*n).0 >= from && t.token_range(*n).1 <= to;
    let all: Vec<NodeId> = nodes(t).filter(inside).collect();
    let mut chosen: Vec<NodeId> = Vec::new();
    for _ in 0..max {
        if all.is_empty() {
            break;
        }
        let n = all[rng.below(all.len())];
        let (a, b) = t.token_range(n);
        if chosen.iter().all(|&c| t.token_range(c).1 <= a || b <= t.token_range(c).0) {
            chosen.push(n);
        }
    }
    chosen.sort_by_key(|&n| t.token_range(n));
    chosen
}

/// The generator now and then writes `if break { … }`, which is an error.
fn clean_program(rng: &mut Rng) -> String {
    loop {
        let text = program(rng.next(), false);
        if parse(&text).unwrap().diagnostics().is_empty() {
            return text;
        }
    }
}

/// A program and one of its expressions.
fn expression(rng: &mut Rng) -> (String, Tree, NodeId) {
    loop {
        let text = clean_program(rng);
        let t = tree(&text);
        let all: Vec<NodeId> = nodes(&t).filter(|&n| is_expr(t.kind(n))).collect();
        if !all.is_empty() {
            let n = all[rng.below(all.len())];
            return (text, t, n);
        }
    }
}

const HOLES: [&str; 3] = ["hole_0", "hole_1", "hole_2"];

/// The same program with `t_` before every name.
fn prefixed(t: &Tree, text: &str) -> String {
    let mut out = String::new();
    for i in 0..t.tokens().len() {
        let gap = t.tokens().trivia_before(i);
        out.push_str(&text[gap.start as usize..gap.end as usize]);
        out.push_str(if t.tokens().kind(i) == Kind::Ident { "t_" } else { "" });
        out.push_str(t.token_text(text, i));
    }
    out
}

/// Any expression in any hole of any template, called anywhere: the tree is the one that putting trees into
/// trees gives, and it formats. The engine itself checks that its text reads back as its tree.
#[test]
fn an_expansion_is_the_tree_that_substitution_gives() {
    let mut rng = Rng(30);
    let (mut done, mut tight, mut outside) = (0, 0, 0);
    for _ in 0..6000 {
        let (mut template_text, mut template_tree, top) = expression(&mut rng);
        if rng.chance(70) {
            // Names of its own, which nothing in the program hides.
            let named = prefixed(&template_tree, &template_text);
            let t = parse(&named).unwrap();
            // Not if one of the names was a word of the language in its place.
            if t.diagnostics().is_empty() && t.len() == template_tree.len() {
                (template_text, template_tree) = (named, t);
            }
        }
        let holes_at = choose(&mut rng, &template_tree, top, HOLES.len());
        let used: Vec<Hole> = HOLES[..holes_at.len()].iter().map(|h| hole(h, HoleKind::Expr)).collect();
        let args: Vec<(String, Tree, NodeId)> = holes_at.iter().map(|_| expression(&mut rng)).collect();
        // Cut the template out of its program with the holes put in.
        let parts: Vec<(NodeId, String)> = holes_at.iter().zip(HOLES).map(|(&n, h)| (n, h.to_string())).collect();
        let marked = replace(&template_tree, &template_text, &parts);
        let begin = template_tree.span(top).start as usize;
        let rest = template_text.len() - template_tree.span(top).end as usize;
        let template = format!("{}\n", &marked[begin..marked.len() - rest]);
        let pattern = format!("m({})", HOLES[..holes_at.len()].join(", "));
        let Ok(m) = Macro::new("m", Makes::Expr, &[RuleText { holes: &used, pattern: &pattern, template: &template }]) else {
            continue;
        };
        let mut all = Macros::default();
        all.add(m).unwrap();

        // Mostly in a function's body, where it is allowed.
        let (text, t, at) = loop {
            let (text, t, at) = expression(&mut rng);
            if in_body(&t, at) || rng.chance(20) {
                break (text, t, at);
            }
        };
        let given: Vec<String> = args.iter().map(|(text, t, n)| format!("{}\n", slice(t, text, *n))).collect();
        let call = format!("m({})", given.join(", "));
        let called = replace(&t, &text, &[(at, call)]);
        // A block that was a statement by itself now needs a `;`, or takes a `(` after it for its arguments.
        let called_tree = parse(&called).unwrap();
        let (mut before, mut after) = (String::new(), String::new());
        shape(&t, &text, t.root(), &mut before, &mut |n, _| n == at);
        shape(&called_tree, &called, called_tree.root(), &mut after, &mut |n, _| {
            called_tree.kind(n) == Kind::CallExpr && called_tree.token_text(&called, called_tree.token_range(n).0) == "m"
        });
        if !called_tree.diagnostics().is_empty() || before != after {
            continue;
        }
        // The template and the program are cut anywhere, so also between a loop and its `break`.
        let unlucky = |e: &Error| e.message.contains("can't leave each other's loops") || e.message.contains("hides it");
        let e = match all.expand(&called_tree, &called, &called_tree.items(), None) {
            Ok(Some(e)) if e.errors.iter().any(unlucky) => continue,
            Ok(e) => e.expect("a call"),
            Err(e) if unlucky(&e) => continue,
            Err(e) => panic!("{e}\n{called}\n{template}"),
        };
        if !in_body(&t, at) {
            let [error] = &e.errors[..] else { panic!("{:?}\n{called}", e.errors) };
            assert!(error.message.starts_with("`m` can't be called here"), "{error}");
            outside += 1;
            continue;
        }
        assert_eq!(e.errors, []);

        let mut expected = String::new();
        shape(&t, &text, t.root(), &mut expected, &mut |n, out| {
            if n != at {
                return false;
            }
            shape(&template_tree, &template_text, top, out, &mut |n, out| {
                let Some(i) = holes_at.iter().position(|&h| h == n) else { return false };
                let (text, t, arg) = &args[i];
                shape(t, text, *arg, out, &mut |_, _| false);
                true
            });
            true
        });
        let mut got = String::new();
        shape(&e.tree, &e.text, e.tree.root(), &mut got, &mut |_, _| false);
        let (got, expected) = (plain(&got), plain(&expected));
        assert_same(&got, &expected, &format!("{called}\n{template}"));
        // Each argument is used once, so more parentheses than the call and the template have are new.
        let parens = |t: &Tree| nodes(t).filter(|&n| t.kind(n) == Kind::ParenExpr).count();
        let marked = tree(&format!("fn f() {{ let x = {template}; }}"));
        tight += usize::from(parens(&e.tree) > parens(&called_tree) + parens(&marked));

        let before: Vec<Kind> = nodes(&e.tree).map(|n| e.tree.kind(n)).collect();
        let places: Vec<Place> = nodes(&e.tree).map(|n| e.node_place(n)).collect();
        let pretty = e.formatted().unwrap();
        assert_eq!(crate::fmt::format(&pretty.text).unwrap(), pretty.text);
        assert_eq!(nodes(&pretty.tree).map(|n| pretty.tree.kind(n)).collect::<Vec<_>>(), before, "{}", pretty.text);
        assert_eq!(nodes(&pretty.tree).map(|n| pretty.node_place(n)).collect::<Vec<_>>(), places);
        done += 1;
    }
    assert!(
        done > 3000 && tight > 200 && outside > 100,
        "{done} expansions, {tight} that needed parentheses, {outside} calls outside a body"
    );
}

/// Shows the first difference, not all of both.
fn assert_same(got: &[String], expected: &[String], of: &str) {
    let same = got.iter().zip(expected).take_while(|(a, b)| a == b).count();
    let near = |w: &[String]| w[same.saturating_sub(5)..w.len().min(same + 5)].join(" ");
    assert!(got == expected, "{}\n{}\n{of}", near(got), near(expected));
}

/// Without the new names and the `;` a last statement may need: other tests are about those.
fn plain(shape: &str) -> Vec<String> {
    shape
        .split(' ')
        .filter(|w| *w != ";")
        .map(|w| {
            let w = w.trim_start_matches('(');
            match w.rsplit_once('_') {
                Some((name, n))
                    if !name.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()) && n.parse::<u32>().is_ok() && w != "n_1" =>
                {
                    name
                }
                _ => w,
            }
        })
        .map(str::to_string)
        .collect()
}

/// A program's shape, seen through every `id( … )`.
fn without_ids(t: &Tree, text: &str) -> String {
    fn see(t: &Tree, text: &str, n: NodeId, out: &mut String) {
        shape(t, text, n, out, &mut |c, out| {
            let is_id = c != n && t.kind(c) == Kind::CallExpr && t.token_text(text, t.token_range(c).0) == "id";
            let args = is_id.then(|| t.children(c)).filter(|parts| t.kind(parts[0]) == Kind::NameExpr);
            if let Some(args) = &args {
                // From the argument list down, so that a call right inside is seen through as well.
                let mut inner = String::new();
                see(t, text, args[1], &mut inner);
                let arg = inner.strip_prefix("(ArgList ( ").and_then(|s| s.strip_suffix(") ) "));
                out.push_str(arg.unwrap_or(&inner));
            }
            args.is_some()
        });
    }
    let mut out = String::new();
    see(t, text, t.root(), &mut out);
    out
}

/// `id(e)` in place of `e`, in many places and inside each other, gives the program back token for token: no
/// parentheses that weren't needed, and no other name.
#[test]
fn an_identity_changes_nothing() {
    let m =
        Macro::new("id", Makes::Expr, &[RuleText { holes: &[hole("hole_0", HoleKind::Expr)], pattern: "id(hole_0)", template: "hole_0" }]);
    let mut all = Macros::default();
    all.add(m.unwrap()).unwrap();
    let mut rng = Rng(31);
    let mut done = 0;
    for _ in 0..4000 {
        let original = clean_program(&mut rng);
        let meant = without_ids(&tree(&original), &original);
        let mut text = original.clone();
        for _ in 0..2 {
            let t = tree(&text);
            // The program's root holds every expression. `id` alone is what is called.
            let parts: Vec<(NodeId, String)> = choose(&mut rng, &t, t.root(), 8)
                .into_iter()
                .filter(|&n| slice(&t, &text, n) != "id" && in_body(&t, n))
                .map(|n| (n, format!("id({}\n)", slice(&t, &text, n))))
                .collect();
            let new = replace(&t, &text, &parts);
            let t = parse(&new).unwrap();
            // As above, a call in place of a block may take what follows it.
            if t.diagnostics().is_empty() && without_ids(&t, &new) == meant {
                text = new;
            }
        }
        let t = tree(&text);
        if t.items().is_empty() {
            continue;
        }
        let Some(e) = all.expand(&t, &text, &t.items(), None).unwrap() else { continue };
        let old = tree(&original);
        let words = |t: &Tree, text: &str| (0..t.tokens().len()).map(|i| t.token_text(text, i).to_string()).collect::<Vec<_>>();
        assert_same(&words(&e.tree, &e.text), &words(&old, &original), &text);
        done += 1;
    }
    assert!(done > 1000, "{done}");
}

// Hygiene.

/// Statements over three names, so that they clash all the time. Every name is written `@name`, for whoever
/// renames them.
struct Names {
    rng: Rng,
    out: String,
}

impl Names {
    fn name(&mut self) {
        let n = self.rng.pick(&["@a", "@b", "@c"]);
        self.out.push_str(n);
    }

    fn expr(&mut self, depth: usize, holes: &[&str]) {
        match self.rng.below(if depth == 0 { 2 } else { 6 }) {
            0 if !holes.is_empty() => {
                let h = self.rng.pick(holes);
                self.out.push_str(h);
            }
            0 | 1 => self.name(),
            2 => {
                self.expr(depth - 1, holes);
                self.out.push_str(" + ");
                self.expr(depth - 1, holes);
            }
            3 => {
                self.name();
                self.out.push('(');
                self.expr(depth - 1, holes);
                self.out.push(')');
            }
            4 => {
                self.out.push_str("S { ");
                self.name();
                self.out.push_str(", f: ");
                self.expr(depth - 1, holes);
                self.out.push_str(" }");
            }
            _ => {
                self.out.push_str("{ ");
                self.stmts(depth - 1, holes, &[]);
                self.expr(depth - 1, holes);
                self.out.push_str(" }");
            }
        }
    }

    /// `calls` are the macros that may be called here, each at most once.
    fn stmts(&mut self, depth: usize, holes: &[&str], calls: &[&str]) {
        let mut calls = calls.to_vec();
        for _ in 0..=self.rng.below(4) {
            match self.rng.below(7) {
                0 | 1 => {
                    self.out.push_str("let ");
                    if !holes.is_empty() && self.rng.chance(40) {
                        self.out.push_str("hole_0");
                    } else {
                        self.name();
                    }
                    self.out.push_str(" = ");
                    self.expr(depth, holes);
                    self.out.push_str("; ");
                }
                2 if depth > 0 => {
                    self.out.push_str("{ ");
                    self.stmts(depth - 1, holes, &[]);
                    self.out.push_str(" } ");
                }
                3 if !holes.is_empty() => self.out.push_str("/*each*/ hole_2; "),
                4 | 5 if !calls.is_empty() => {
                    let call = calls.remove(0);
                    write!(self.out, "{call}(").unwrap();
                    self.name();
                    self.out.push_str(", ");
                    self.expr(1, holes);
                    self.out.push_str(", { ");
                    self.stmts(1, holes, &[]);
                    self.out.push_str(" }); ");
                }
                _ => {
                    // A block would be a statement by itself.
                    self.out.push('(');
                    self.expr(depth, holes);
                    self.out.push_str("); ");
                }
            }
        }
    }
}

/// What each name in a program means, by another way than the engine's: a variable is the number of its `let`,
/// and any other name is itself without the prefix it was given.
struct Meaning<'a> {
    t: &'a Tree,
    text: &'a str,
    scope: Vec<(String, usize)>,
    lets: usize,
    out: String,
}

impl Meaning<'_> {
    fn of(text: &str) -> String {
        let t = tree(text);
        let mut m = Meaning { t: &t, text, scope: Vec::new(), lets: 0, out: String::new() };
        m.node(t.root());
        m.out
    }

    fn outer(name: &str) -> &str {
        ["x_", "m0_", "m1_", "m2_"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(name)
    }

    fn uses(&mut self, name: &str) {
        match self.scope.iter().rev().find(|(n, _)| n == name) {
            Some((_, i)) => write!(self.out, "#{i} ").unwrap(),
            None => write!(self.out, "{} ", Self::outer(name)).unwrap(),
        }
    }

    fn node(&mut self, n: NodeId) {
        let (from, to) = self.t.token_range(n);
        let word = |i: usize| self.t.token_text(self.text, i);
        let kids = self.t.children(n);
        let depth = self.scope.len();
        match self.t.kind(n) {
            Kind::NameExpr => return self.uses(word(from)),
            Kind::Param => {
                self.scope.push((word(from).to_string(), self.lets));
                self.lets += 1;
                return;
            }
            Kind::LetStmt => {
                let name = word(from + 1).to_string();
                self.out.push_str("let ");
                self.node(kids[0]);
                write!(self.out, "as #{} ", self.lets).unwrap();
                self.scope.push((name, self.lets));
                self.lets += 1;
                return;
            }
            Kind::FieldInit => {
                let field = word(from);
                write!(self.out, ".{} ", Self::outer(field)).unwrap();
                return if let Some(&value) = kids.first() { self.node(value) } else { self.uses(field) };
            }
            Kind::ParenExpr => return self.node(kids[0]),
            _ => {}
        }
        write!(self.out, "({:?} {} ", self.t.kind(n), if kids.is_empty() { to - from } else { 0 }).unwrap();
        for k in kids {
            self.node(k);
        }
        self.out.push(')');
        if self.t.kind(n) == Kind::Block {
            self.scope.truncate(depth);
        }
    }
}

/// The same program twice: with names that clash, and with every name marked by who wrote it, so that none can.
/// Both have to mean the same. Each macro is called once at most, or its own names would clash in the second.
#[test]
fn names_mean_what_they_meant_where_they_were_written() {
    let holes = [hole("hole_0", HoleKind::Name), hole("hole_1", HoleKind::Expr), hole("hole_2", HoleKind::Stmt)];
    let mut rng = Rng(32);
    let (mut renamed, mut refused) = (0, 0);
    for _ in 0..5000 {
        let mut write = |holes: &[&str], calls: &[&str]| {
            let mut g = Names { rng: Rng(rng.next()), out: String::new() };
            g.stmts(2, holes, calls);
            g.out
        };
        // The first macro calls the second.
        let templates = [write(&["hole_0", "hole_1"], &["m1"]), write(&["hole_0", "hole_1"], &[]), write(&["hole_0", "hole_1"], &[])];
        let body = write(&[], &["m0", "m2"]);
        // A parameter called `a` often hides what a template means, so half of the programs have none.
        let param = rng.pick(&["@a", "p"]);
        let program = format!("fn f({param}: i64) {{ {body} }}");
        let run = |prefixes: [&str; 4]| {
            let mut all = Macros::default();
            for (i, template) in templates.iter().enumerate() {
                let name = format!("m{i}");
                let pattern = format!("{name}(hole_0, hole_1, {{ /*each*/ hole_2; }})");
                let template = template.replace('@', prefixes[i + 1]);
                let rule = RuleText { holes: &holes, pattern: &pattern, template: &template };
                all.add(Macro::new(&name, Makes::Stmts, &[rule]).unwrap()).unwrap();
            }
            let text = program.replace('@', prefixes[0]);
            match all.expand(&tree(&text), &text, &tree(&text).items(), None) {
                Err(e) => {
                    assert!(e.message.contains("whose parameter `a` hides it"), "{e}");
                    None
                }
                Ok(Some(e)) => {
                    assert_eq!(e.errors, [], "{text}\n{templates:#?}");
                    Some(e.text)
                }
                Ok(None) => Some(text),
            }
        };
        let clashing = run([""; 4]);
        let apart = run(["x_", "m0_", "m1_", "m2_"]).expect("nothing hides another's name");
        // `a` is the parameter, and stays. If a template means another `a`, outside, there is no way to write it.
        let means_outer = Meaning::of(&apart).split([' ', '(', ')']).any(|w| w == "a");
        let Some(clashing) = clashing else {
            assert!(means_outer, "{apart}");
            refused += 1;
            continue;
        };
        assert!(param == "p" || !means_outer, "{clashing}");
        let kept = format!("f ( {} : i64 )", param.replace('@', ""));
        assert!(clashing.contains(&kept) || clashing == program.replace('@', ""), "{clashing}");
        assert!(!["_1", "_2"].iter().any(|n| apart.contains(&format!("a{n}"))), "{apart}");
        assert_eq!(Meaning::of(&clashing), Meaning::of(&apart), "{program}\n{templates:#?}\n{clashing}\n{apart}");
        renamed += usize::from(clashing.contains("_1"));
    }
    assert!(renamed > 1000 && refused > 1000, "{renamed} programs with a clash, {refused} refused");
}

// Matching.

/// Expressions of lists, names and numbers, with holes in a pattern: `x…` one expression, `n…` a name, and
/// `xs…` and `ns…` the same in a repeated element.
struct Patterns {
    rng: Rng,
    /// Each with the number of repetitions it is in.
    holes: Vec<(String, HoleKind, usize)>,
}

impl Patterns {
    fn hole(&mut self, repeats: usize) -> String {
        let kind = if self.rng.chance(30) { HoleKind::Name } else { HoleKind::Expr };
        let name = format!("hole_{}", self.holes.len());
        self.holes.push((name.clone(), kind, repeats));
        name
    }

    fn pattern(&mut self, depth: usize, repeats: usize) -> String {
        match self.rng.below(if depth == 0 { 3 } else { 6 }) {
            0 => self.rng.pick(&["a", "b", "1", "2"]).to_string(),
            1 | 2 => self.hole(repeats),
            3 => format!("({} + {})", self.pattern(depth - 1, repeats), self.pattern(depth - 1, repeats)),
            k => {
                let mut items: Vec<String> = Vec::new();
                let repeated = (repeats < 2 && self.rng.chance(60)).then(|| self.rng.below(3));
                for i in 0..3 {
                    if repeated == Some(i) {
                        items.push(format!("/*each*/ {}", self.pattern(depth - 1, repeats + 1)));
                    } else if self.rng.chance(40) {
                        items.push(self.pattern(depth - 1, repeats));
                    }
                }
                format!("{}{}{}", if k == 4 { "g(" } else { "[" }, items.join(", "), if k == 4 { ")" } else { "]" })
            }
        }
    }

    fn value(&mut self, depth: usize) -> String {
        match self.rng.below(if depth == 0 { 2 } else { 5 }) {
            0 => self.rng.pick(&["a", "b"]).to_string(),
            1 => self.rng.pick(&["1", "2"]).to_string(),
            2 => format!("({} + {})", self.value(depth - 1), self.value(depth - 1)),
            k => {
                let items: Vec<String> = (0..self.rng.below(4)).map(|_| self.value(depth - 1)).collect();
                format!("{}{}{}", if k == 3 { "g(" } else { "[" }, items.join(", "), if k == 3 { ")" } else { "]" })
            }
        }
    }
}

/// A tree as plain lists.
#[derive(Clone, Debug, PartialEq)]
enum Term {
    Word(String),
    /// An element of a pattern that may be there any number of times.
    Each(Box<Term>),
    Node(Kind, Vec<Term>),
}

fn term(t: &Tree, text: &str, n: NodeId) -> Term {
    let mut parts = Vec::new();
    let (mut at, end) = t.token_range(n);
    let words = |from: usize, to: usize, parts: &mut Vec<Term>| {
        let kept = (from..to).filter(|&i| t.tokens().kind(i) != Kind::Comma);
        parts.extend(kept.map(|i| Term::Word(t.token_text(text, i).to_string())));
    };
    for c in t.children(n) {
        let (from, to) = t.token_range(c);
        words(at, from, &mut parts);
        let before = t.tokens().trivia_before(from);
        let each = text[before.start as usize..before.end as usize].contains(EACH) && t.token_range(n).0 != from;
        let c = term(t, text, c);
        parts.push(if each { Term::Each(Box::new(c)) } else { c });
        at = to;
    }
    words(at, end, &mut parts);
    Term::Node(t.kind(n), parts)
}

fn value_term(text: &str) -> Term {
    let whole = format!("fn f() {{ let x = {text}; }}");
    let t = tree(&whole);
    let value = nodes(&t).find(|&n| t.kind(n) == Kind::LetStmt).and_then(|n| t.children(n).pop()).unwrap();
    term(&t, &whole, value)
}

fn words(t: &Term, out: &mut Vec<String>) {
    match t {
        Term::Word(w) => out.push(w.clone()),
        Term::Each(t) => words(t, out),
        Term::Node(_, parts) => parts.iter().for_each(|p| words(p, out)),
    }
}

type Taken = Vec<(String, Term)>;
type HoleList = [(String, HoleKind, usize)];

/// Every way a list can fit, trying each number of elements for each repeated one.
fn all_fits(holes: &HoleList, pattern: &[Term], call: &[Term]) -> Vec<Taken> {
    let Some((p, rest)) = pattern.split_first() else { return if call.is_empty() { vec![Vec::new()] } else { Vec::new() } };
    let (one, counts) = match p {
        Term::Each(p) => (&**p, 0..=call.len()),
        _ if call.is_empty() => return Vec::new(),
        _ => (p, 1..=1),
    };
    let mut found = Vec::new();
    for count in counts {
        let mut ways: Vec<Taken> = vec![Vec::new()];
        for c in &call[..count] {
            let taken = fits(holes, one, c);
            ways = ways.iter().flat_map(|w| taken.iter().map(|t| [w.clone(), t.clone()].concat())).collect();
        }
        let after = all_fits(holes, rest, &call[count..]);
        found.extend(ways.iter().flat_map(|w| after.iter().map(|a| [w.clone(), a.clone()].concat())));
    }
    found
}

fn fits(holes: &HoleList, pattern: &Term, call: &Term) -> Vec<Taken> {
    let hole = |t: &Term| match t {
        Term::Word(w) => holes.iter().find(|h| h.0 == *w),
        _ => None,
    };
    match (pattern, call) {
        (Term::Node(Kind::NameExpr, p), Term::Node(..)) if hole(&p[0]).is_some_and(|h| h.1 == HoleKind::Expr) => {
            vec![vec![(hole(&p[0]).unwrap().0.clone(), call.clone())]]
        }
        (Term::Word(p), Term::Word(c)) => match hole(pattern) {
            Some(_) if c.starts_with(char::is_alphabetic) => vec![vec![(p.clone(), call.clone())]],
            None if p == c => vec![Vec::new()],
            _ => Vec::new(),
        },
        (Term::Node(a, p), Term::Node(b, c)) if a == b => all_fits(holes, p, c),
        _ => Vec::new(),
    }
}

#[test]
fn matching_agrees_with_trying_everything() {
    let mut rng = Rng(33);
    let (mut fit, mut not) = (0, 0);
    for _ in 0..20_000 {
        let mut g = Patterns { rng: Rng(rng.next()), holes: Vec::new() };
        let args: Vec<String> = (0..=g.rng.below(2)).map(|_| g.pattern(2, 0)).collect();
        let pattern = format!("m({})", args.join(", "));
        // The call is the pattern with its holes filled at random, and sometimes a word more or less.
        let mut call = pattern.clone();
        for i in (0..g.holes.len()).rev() {
            let (name, kind, repeats) = g.holes[i].clone();
            let count = if repeats > 0 && g.rng.chance(70) { 1 + g.rng.below(3) } else { 1 };
            let values: Vec<String> = (0..count).map(|_| if kind == HoleKind::Name { "a".into() } else { g.value(1) }).collect();
            call = call.replace(&name, &values.join(", "));
        }
        if g.rng.chance(50) {
            let new = g.value(1);
            let old = g.rng.pick(&["a", "1", "b, ", "2, ", "[", "g("]);
            call = call.replacen(old, if old.len() == 1 && old != "[" { &new } else { "" }, 1);
        }
        let text = format!("fn f() {{ let x = {call}; }}");
        if !parse(&text).unwrap().diagnostics().is_empty() || !call.starts_with("m(") {
            continue;
        }
        let holes: Vec<Hole> = g.holes.iter().map(|(n, k, _)| hole(n, *k)).collect();
        // Each hole by itself: `h`, `[/*each*/ h]` for one that repeats, and so on.
        let listed: Vec<String> = g.holes.iter().map(|(n, _, r)| format!("{}{n}{}", "[/*each*/ ".repeat(*r), "]".repeat(*r))).collect();
        let template = format!("[{}]", listed.join(", "));
        let m = Macro::new("m", Makes::Expr, &[RuleText { holes: &holes, pattern: &pattern, template: &template }]);
        let m = m.unwrap_or_else(|e| panic!("{e}: {pattern} => {template}"));
        let mut all = Macros::default();
        all.add(m).unwrap();
        let e = all.expand(&tree(&text), &text, &tree(&text).items(), None).unwrap().unwrap();

        let ways = fits(&g.holes, &value_term(&pattern), &value_term(&call.replace(EACH, "")));
        assert!(ways.len() <= 1, "{pattern} takes {call} in {} ways", ways.len());
        assert_eq!(e.errors.is_empty(), ways.len() == 1, "{pattern} and {call}: {:?}", e.errors);
        if let Some(way) = ways.first() {
            // In the order of the holes, each one's pieces in the order of the call.
            let mut expected = Vec::new();
            for (name, ..) in &g.holes {
                way.iter().filter(|(n, _)| n == name).for_each(|(_, t)| words(t, &mut expected));
            }
            let mut got = Vec::new();
            words(&value_term(e.text.trim().trim_start_matches("fn f ( ) { let x =").trim_end_matches("; }")), &mut got);
            let brackets = |v: Vec<String>| v.into_iter().filter(|w| w != "[" && w != "]").collect::<Vec<_>>();
            assert_eq!(brackets(got), brackets(expected), "{pattern} and {call}");
            fit += 1;
        } else {
            not += 1;
        }
    }
    assert!(fit > 3000 && not > 1000, "{fit} fit, {not} don't");
}

/// Whatever is asked, an answer or an error, and no panic.
#[test]
fn damaged_programs_never_panic() {
    let mut all = Macros::default();
    let holes = [hole("hole_0", HoleKind::Expr)];
    for name in ["a", "foo", "letter", "n_1", "x"] {
        let rule = RuleText { holes: &holes, pattern: &format!("{name}(hole_0)"), template: "[b(hole_0), a(1)]" };
        all.add(Macro::new(name, Makes::Expr, &[rule]).unwrap()).unwrap();
    }
    let mut rng = Rng(34);
    let mut expanded = 0;
    for seed in 0..4000 {
        let text = if seed % 2 == 0 { program(seed, false) } else { crate::testgen::damaged(seed, &mut rng) };
        let t = parse(&text).unwrap();
        for item in t.items() {
            if let Ok(Some(e)) = all.expand(&t, &text, &[item], None) {
                assert_eq!(e.tree.diagnostics(), []);
                expanded += 1;
            }
        }
    }
    assert!(expanded > 100, "{expanded}");
}
