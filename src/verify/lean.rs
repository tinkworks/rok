//! MIR to Lean. Each function is a `def` in the monad `M` of the prelude, in `do` notation, which reads much as
//! the source does: a local is a `let mut`, an `if` is an `if`, and a stop is a `throw` inside the prelude's
//! arithmetic. Each `loop` is a `def` of its own, `f.loop0`, that runs one turn and calls itself for the next; it
//! is given the locals the loop uses and gives back those it changes, in a `Flow`. Definitions that call each
//! other are `partial_fixpoint`, so they may run forever and Lean still accepts them, and gives their equations.
//!
//! A value of the MIR is used once, so it is written where it is used, `(← n.sub 1)`, when nothing happens between
//! the two; else it gets a name, `«%3»`. A reference is no value of the model: it stands for the place it refers
//! to, and a call that is given a `&mut` gives back what it wrote there.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::{NAMESPACE, Names, Unsupported};
use crate::check::{ScalarKind, Ty, TypeKind};
use crate::mir::{BinOp, Body, Builtin, CmpOp, Fit, InstId, LocalId, Op, Operand, Overflow, PlaceId, Step, Use};
use crate::query::DefId;
use crate::syntax::NodeId;

type Res<T> = Result<T, Unsupported>;

/// How deep `if`s and loops may nest, and expressions be written in each other.
const DEEPEST: usize = 64;

/// Lean's keywords: a name that is one is written `«if»`. `a_word_of_leans_can_be_any_name` in tests/verify.rs asks Lean for
/// them, and names any that isn't here.
const KEYWORDS: &str = "\
    Prop Sort StateRefT Type abbrev add_decl_doc assert_not_exists assert_not_imported at attribute axiom bif \
    binder_predicate break builtin_cbv_simproc builtin_cbv_simproc_decl builtin_dsimproc builtin_dsimproc_decl \
    builtin_grind_propagator builtin_initialize builtin_simproc builtin_simproc_decl by by_elab calc catch cbv_eval \
    cbv_simproc cbv_simproc_decl class coinductive coinductive_fixpoint continue dbg_trace declare_bitwise_int_theorems \
    declare_bitwise_uint_theorems declare_decidable_int_quantifiers declare_decidable_uint_quantifiers \
    declare_int_theorems declare_simp_like_tactic declare_syntax_cat declare_uint_theorems decreasing_by def \
    deprecated_module deprecated_syntax deriving do docs_to_verso dsimproc dsimproc_decl elab elab_rules else end \
    eval_prec eval_prio example exists export extends finally for forall from fun generalizing grind_annotated \
    grind_pattern grind_propagator have haveI hiding idbg if import in include include_str inductive inductive_fixpoint \
    inferInstanceAs infix infixl infixr init_grind_norm init_quot initialize instance leading_parser let letI let_delayed \
    let_expr let_fun let_tmp local logNamedError logNamedErrorAt logNamedWarning logNamedWarningAt macro macro_rules match \
    match_expr matches max_prec meta mod_cast monotonicity_by mut mutual namespace nat_lit no_index nofun nomatch \
    noncomputable nonrec norm_cast_add_elim notation omit opaque open partial partial_fixpoint postfix prefix private \
    protected public recall recommended_spelling register_error_explanation register_sym_dsimp register_sym_simp \
    register_tactic_tag renaming repeat return run_cmd run_elab run_meta scoped seal section set_library_suggestions \
    set_option show show_term show_term_elab simproc simproc_decl sorry structure suffices syntax tactic_alt \
    tactic_extension tactic_name tactic_tag termination_by then theorem this throwNamedError throwNamedErrorAt \
    trailing_parser try unif_hint universe unless unlock_limits unsafe unseal until using variable where while with \
    with_weak_namespace without_expected_type";

/// Words that Lean reads as its own only in some of the places where the export writes a name, such as the start of a line or
/// a definition's types: they are written as keywords are.
const SOMETIMES: &str = "assert ensures given rec requires throws";

/// Names that the prelude, Lean or the export itself use, which a rok name would hide: such a name gets a number.
const TAKEN: &str = "Array Bool DecidableEq Elems Flow Inhabited Int M Nat Repr Rok Stop Unit Vector Word alloc decide default \
    false i8 i16 i32 i64 len load pure report store true u8 u16 u32 u64 unreachable xor";

/// Parts of names that Lean's own code looks for, and takes for a sign: they get a number wherever they are.
const SIGNS: &str = "_hyg _root_ _unsafe_rec";

/// What a print is refused with.
const PRINTING: &str = "printing: the model has no output yet";

/// What Lean makes of each structure, which a field can't be called.
const STRUCTURE: &str = "_sizeOf_1 _sizeOf_inst below brecOn casesOn ctorIdx mk noConfusion noConfusionType rec recOn";

/// The classes that each structure gets an instance of.
const DERIVED: [&str; 3] = ["Repr", "Inhabited", "DecidableEq"];

/// Gives each name once: a second `x` is `x₁`. Without quotes, since `«x»` and `x` are the same name to Lean.
struct Taken(HashSet<String>);

impl Taken {
    fn of(words: &str) -> Taken {
        Taken(words.split_whitespace().chain(SIGNS.split_whitespace()).map(str::to_string).collect())
    }

    fn reserved() -> Taken {
        Taken::of(TAKEN)
    }

    /// Whether the name wasn't taken yet.
    fn add(&mut self, name: &str) -> bool {
        self.0.insert(name.replace(['«', '»'], ""))
    }

    fn give(&mut self, want: &str) -> String {
        let plain = want.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && want.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let want = want.replace(['«', '»'], "");
        let base = if plain && !KEYWORDS.split_whitespace().chain(SOMETIMES.split_whitespace()).any(|k| k == want) {
            want
        } else {
            format!("«{want}»")
        };
        let mut name = base.clone();
        let mut n = 0u32;
        while is_loop_name(&name) || is_number(&name) || !self.add(&name) {
            n += 1;
            let digits: String =
                n.to_string().chars().map(|c| char::from_u32(0x2080 + c.to_digit(10).unwrap_or(0)).unwrap_or('_')).collect();
            name = match base.strip_suffix('»') {
                Some(quoted) => format!("{quoted}{digits}»"),
                None => format!("{base}{digits}"),
            };
        }
        name
    }
}

/// `loop0`: a loop's definition is `f.loop0`, inside which `loop0` would be that.
fn is_loop_name(name: &str) -> bool {
    name.strip_prefix("loop").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `_3`: a local without a name in the source is `«_3»`, which is the same to Lean.
fn is_number(name: &str) -> bool {
    name.strip_prefix('_').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A name with a `'`, for what is given back for it.
fn primed(name: &str) -> String {
    match name.strip_suffix('»') {
        Some(quoted) => format!("{quoted}'»"),
        None => format!("{name}'"),
    }
}

/// A definition of the file and what it calls, which decides the order and which are `partial_fixpoint`.
struct Item {
    name: String,
    text: String,
    calls: BTreeSet<String>,
}

pub(super) fn export(bodies: &[(DefId, &Body)], names: &dyn Names) -> Res<String> {
    let mut bodies = bodies.to_vec();
    bodies.sort_by_key(|&(d, _)| d);
    bodies.dedup_by_key(|&mut (d, _)| d);

    if let Some(&(def, _)) = bodies.iter().find(|b| b.1.type_params > 0) {
        return Err(Unsupported { function: names.def(def), node: NodeId(0), what: "a function with type parameters".into() });
    }

    // Structs in the order they are first used, the inner ones first, as each body lists them.
    let mut structs: Vec<(DefId, &Body, usize)> = Vec::new();
    let mut seen = HashSet::new();
    for &(_, body) in &bodies {
        for (i, s) in body.structs.iter().enumerate() {
            if seen.insert(s.of.def) {
                structs.push((s.of.def, body, i));
            }
        }
    }

    let mut taken = Taken::reserved();
    // What `deriving` calls its instances: `instReprPoint`.
    for &(d, _, _) in &structs {
        let name = names.def(d);
        let (first, rest) = name.split_at(name.chars().next().map_or(0, char::len_utf8));
        for class in DERIVED {
            taken.add(&format!("inst{class}{}{rest}", first.to_uppercase()));
        }
    }
    let mut global = HashMap::new();
    let mut defs: Vec<DefId> = bodies.iter().map(|&(d, _)| d).chain(structs.iter().map(|&(d, _, _)| d)).collect();
    defs.sort_unstable();
    for d in defs {
        global.insert(d, taken.give(&names.def(d)));
    }
    let mut fields: HashMap<DefId, Vec<String>> = HashMap::new();
    for &(d, body, i) in &structs {
        let count = body.ty_list(body.structs[i].fields).map_or(0, <[Ty]>::len);
        let mut own = Taken::of(STRUCTURE);
        // In the types of the fields after it, a field's name would be the field.
        for &t in body.ty_list(body.structs[i].fields).unwrap_or_default() {
            // One that the model doesn't have is an error below.
            let ty = type_text(body, t, &global).unwrap_or_default();
            ty.split([' ', '(', ')']).for_each(|word| _ = own.add(word));
        }
        let given = (0..count).map(|f| own.give(&names.field(d, index(f)).unwrap_or_else(|| format!("f{f}"))));
        fields.insert(d, given.collect());
    }

    let mut out = format!("{HEADER}\nnamespace {NAMESPACE}\n");
    for &(d, body, i) in &structs {
        let s = &body.structs[i];
        let no = |what: &str| Unsupported { function: names.def(d), node: NodeId(0), what: what.to_string() };
        if !s.of.args.is_none() {
            return Err(no("a generic struct"));
        }
        out.push_str(&format!("\nstructure {} where\n", global[&d]));
        for (f, &t) in body.ty_list(s.fields).unwrap_or_default().iter().enumerate() {
            let ty = type_text(body, t, &global).map_err(|what| no(&what))?;
            out.push_str(&format!("  {} : {}\n", fields[&d][f], bare(ty)));
        }
        out.push_str(&format!("  deriving {}\n", DERIVED.join(", ")));
    }

    let mut items = Vec::new();
    for &(def, body) in &bodies {
        let mut f = Fun::new(def, body, names, &global, &fields)?;
        if let Some(text) = f.out_type()? {
            out.push_str(&text);
        }
        f.translate()?;
        items.append(&mut f.items);
    }
    for group in components(&items) {
        out.push('\n');
        let recursive = group.len() > 1 || items[group[0]].calls.contains(&items[group[0]].name);
        if group.len() > 1 {
            out.push_str("mutual\n\n");
        }
        for (n, &i) in group.iter().enumerate() {
            if n > 0 {
                out.push('\n');
            }
            out.push_str(&items[i].text);
            if recursive {
                out.push_str("partial_fixpoint\n");
            }
        }
        if group.len() > 1 {
            out.push_str("\nend\n");
        }
    }
    out.push_str(&format!("\nend {NAMESPACE}\n"));
    Ok(out)
}

const HEADER: &str = "\
-- A model of rok functions, exported from their MIR. docs/verify.md says what it covers and what is trusted.
import Rok
open Rok

set_option linter.unusedVariables false
";

/// Definitions that call each other, those they call first: Tarjan's algorithm, without recursion.
fn components(items: &[Item]) -> Vec<Vec<usize>> {
    let by_name: HashMap<&str, usize> = items.iter().enumerate().map(|(i, it)| (it.name.as_str(), i)).collect();
    let edges: Vec<Vec<usize>> =
        items.iter().map(|it| it.calls.iter().filter_map(|c| by_name.get(c.as_str()).copied()).collect()).collect();
    let (mut order, mut low, mut on) = (vec![usize::MAX; items.len()], vec![0; items.len()], vec![false; items.len()]);
    let (mut stack, mut groups, mut next) = (Vec::new(), Vec::new(), 0);
    for root in 0..items.len() {
        if order[root] != usize::MAX {
            continue;
        }
        let mut work = vec![(root, 0)];
        while let Some(&mut (v, ref mut e)) = work.last_mut() {
            if *e == 0 {
                order[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on[v] = true;
            }
            if let Some(&w) = edges[v].get(*e) {
                *e += 1;
                if order[w] == usize::MAX {
                    work.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(order[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(u, _)) = work.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == order[v] {
                let mut group = Vec::new();
                while let Some(w) = stack.pop() {
                    on[w] = false;
                    group.push(w);
                    if w == v {
                        break;
                    }
                }
                group.sort_unstable();
                groups.push(group);
            }
        }
    }
    groups
}

/// A type as the model has it. A reference is what it refers to.
fn type_text(body: &Body, ty: Ty, global: &HashMap<DefId, String>) -> Result<String, String> {
    Ok(match body.types.kind(ty) {
        TypeKind::Unit => "Unit".into(),
        TypeKind::Scalar(s) if s.lanes != 1 => return Err("vectors of numbers".into()),
        TypeKind::Scalar(s) => match (s.kind, s.bits) {
            (ScalarKind::Bool, _) => "Bool".into(),
            (k, 8 | 16 | 32 | 64) => format!("{}{}", if k == ScalarKind::Signed { "i" } else { "u" }, s.bits),
            (k, bits) => format!("(Word {} {bits})", k == ScalarKind::Signed),
        },
        TypeKind::Struct(of) if !of.args.is_none() => return Err("a generic struct".into()),
        TypeKind::Struct(of) => global.get(&of.def).cloned().ok_or("a struct that the body doesn't list")?,
        TypeKind::Param(_) => return Err("a type parameter".into()),
        TypeKind::Array { elem, len } => format!("(Vector {} {len})", type_text(body, elem, global)?),
        TypeKind::Slice { elem } => format!("(Array {})", type_text(body, elem, global)?),
        TypeKind::Ref { to, .. } => type_text(body, to, global)?,
        TypeKind::Str => return Err("strings".into()),
        TypeKind::Never | TypeKind::Error => return Err("a type that has no values".into()),
    })
}

/// Without the parentheses that only an argument needs.
fn bare(text: String) -> String {
    match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) if !inner.contains(['(', ')']) => inner.to_string(),
        _ => text,
    }
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// Some Lean text, and how it may be used.
#[derive(Clone, Debug)]
struct Expr {
    text: String,
    kind: Kind,
    /// It holds a `(← …)`, which runs where the statement it is in runs.
    effect: bool,
    /// A constant's type, for where Lean can't tell it.
    ty: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A name, a number or something in brackets.
    Atom,
    /// An application, which an argument puts in parentheses.
    App,
    /// A proposition that can be decided, such as `n < 2`, where a `Bool` is wanted.
    Prop,
}

impl Expr {
    fn atom(text: String) -> Expr {
        Expr { text, kind: Kind::Atom, effect: false, ty: None }
    }

    fn app(text: String, effect: bool) -> Expr {
        Expr { text, kind: Kind::App, effect, ty: None }
    }

    /// As an argument of a function.
    fn arg(&self) -> String {
        match self.kind {
            Kind::Atom => self.text.clone(),
            Kind::App => format!("({})", self.text),
            Kind::Prop => format!("(decide ({}))", self.text),
        }
    }

    /// As what a method is called on: a constant says its type.
    fn recv(&self) -> String {
        match &self.ty {
            Some(ty) => format!("({} : {})", self.text, bare(ty.clone())),
            None => self.arg(),
        }
    }

    /// As a value, on the right of `:=`.
    fn value(&self) -> String {
        if self.kind == Kind::Prop { format!("decide ({})", self.text) } else { self.text.clone() }
    }
}

/// What a local of a reference type is in the model.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ref {
    /// No reference: the local is itself.
    No,
    /// A parameter, which holds what it refers to; a `&mut` one is given back.
    Param,
    /// What `alloc_array` gave, which nothing else refers to.
    Owned,
    /// A name for a place.
    Alias(Path),
    /// Not set yet.
    Unset,
}

/// A place without references: a local and the fields and elements in it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Path {
    local: LocalId,
    steps: Vec<PathStep>,
    ty: Ty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PathStep {
    Field(String),
    Index(Operand),
}

/// Where the code being written runs: in the function, or in a turn of one of its loops.
#[derive(Clone)]
struct Ctx {
    loop_: Option<LoopCtx>,
}

#[derive(Clone)]
struct LoopCtx {
    at: InstId,
    name: String,
    params: Vec<LocalId>,
    state: Vec<LocalId>,
}

struct Fun<'a> {
    body: &'a Body,
    rok_name: String,
    name: String,
    global: &'a HashMap<DefId, String>,
    fields: &'a HashMap<DefId, Vec<String>>,
    locals: Vec<String>,
    refs: Vec<Ref>,
    /// How often each local is written, which decides `let` or `let mut`.
    writes: Vec<u32>,
    inline: Vec<bool>,
    value_no: Vec<u32>,
    loop_no: Vec<u32>,
    mut_params: Vec<LocalId>,
    /// What a `return` gives before the `&mut` parameters: the result, or `f.Out` if the function has exits.
    leave: Option<String>,
    has_exits: bool,
    result_ty: String,
    items: Vec<Item>,
    calls: Vec<BTreeSet<String>>,
    live: Vec<LocalId>,
    /// Locals that have begun and are declared when they are first set.
    pending: Vec<LocalId>,
}

impl<'a> Fun<'a> {
    fn new(
        def: DefId,
        body: &'a Body,
        names: &dyn Names,
        global: &'a HashMap<DefId, String>,
        fields: &'a HashMap<DefId, Vec<String>>,
    ) -> Res<Fun<'a>> {
        let mut taken = Taken::reserved();
        for g in global.values() {
            taken.add(g);
        }
        let locals = (0..body.locals.len()).map(|l| match names.local(def, LocalId(index(l))) {
            Some(n) => taken.give(&n),
            None => format!("«_{l}»"),
        });
        let locals = locals.collect();
        let mut f = Fun {
            body,
            rok_name: names.def(def),
            name: global[&def].clone(),
            global,
            fields,
            locals,
            refs: vec![Ref::No; body.locals.len()],
            writes: vec![0; body.locals.len()],
            inline: vec![false; body.insts.len()],
            value_no: vec![0; body.insts.len()],
            loop_no: vec![0; body.insts.len()],
            mut_params: Vec::new(),
            leave: None,
            has_exits: body.exits.len > 0,
            result_ty: String::new(),
            items: Vec::new(),
            calls: Vec::new(),
            live: Vec::new(),
            pending: Vec::new(),
        };
        f.plan()?;
        Ok(f)
    }

    fn no<T>(&self, at: InstId, what: impl Into<String>) -> Res<T> {
        let node = self.body.insts.get(at.index()).map_or(NodeId(0), |i| i.node);
        Err(Unsupported { function: self.rok_name.clone(), node, what: what.into() })
    }

    /// About the function as a whole, such as a type in its signature.
    fn whole<T>(&self, what: impl Into<String>) -> Res<T> {
        Err(Unsupported { function: self.rok_name.clone(), node: NodeId(0), what: what.into() })
    }

    fn ty(&self, ty: Ty) -> Res<String> {
        type_text(self.body, ty, self.global).or_else(|what| self.whole(what))
    }

    fn kind(&self, ty: Ty) -> TypeKind {
        self.body.types.kind(ty)
    }

    fn local_ty(&self, l: LocalId) -> Ty {
        self.body.local_ty(l).unwrap_or(Ty::ERROR)
    }

    fn op(&self, i: InstId) -> Op {
        self.body.insts[i.index()].op
    }

    /// What the function gives, with what its `&mut` parameters hold at the end.
    fn plan(&mut self) -> Res<()> {
        let body = self.body;
        for (l, local) in body.locals.iter().enumerate().take(body.params as usize) {
            if let TypeKind::Ref { mutable, .. } = self.kind(local.ty) {
                self.refs[l] = Ref::Param;
                if mutable {
                    self.mut_params.push(LocalId(index(l)));
                }
            }
        }
        for (l, local) in body.locals.iter().enumerate().skip(body.params as usize) {
            if matches!(self.kind(local.ty), TypeKind::Ref { .. }) {
                self.refs[l] = Ref::Unset;
            }
        }
        if matches!(self.kind(body.ret), TypeKind::Ref { .. }) {
            return self.whole("a function that returns a reference");
        }
        if self.has_exits {
            self.leave = Some(format!("{}.Out", self.name));
        } else if body.ret != Ty::UNIT {
            self.leave = Some(self.ty(body.ret)?);
        }
        let mut parts: Vec<String> = self.leave.iter().cloned().collect();
        for &p in &self.mut_params {
            parts.push(self.ty(self.local_ty(p))?);
        }
        self.result_ty = tuple_ty(&parts);

        let (mut values, mut loops) = (0, 0);
        for (i, inst) in body.insts.iter().enumerate() {
            let id = InstId(index(i));
            if body.value_ty(id).is_some() {
                self.value_no[i] = values;
                values += 1;
            }
            if matches!(inst.op, Op::Loop { .. }) {
                self.loop_no[i] = loops;
                loops += 1;
            }
            match inst.op {
                Op::Set { to, value } if self.refs[to.index()] != Ref::No => self.set_ref(id, to, value)?,
                Op::OnExit { to: Some(l), .. } if self.refs[l.index()] != Ref::No => {
                    return self.no(id, "an exit that carries a reference");
                }
                _ => {}
            }
            for l in self.written(id)? {
                self.writes[l.index()] += 1;
            }
        }
        self.plan_inline();
        Ok(())
    }

    /// What a local of a reference type stands for, from the one time it is set.
    fn set_ref(&mut self, at: InstId, to: LocalId, value: Operand) -> Res<()> {
        if self.refs[to.index()] != Ref::Unset {
            return self.no(at, "a reference variable that is set more than once");
        }
        let is_alloc = |f: &Self, v: InstId| matches!(f.op(v), Op::CallBuiltin { which: Builtin::AllocArray, .. });
        self.refs[to.index()] = match value.get() {
            Use::Value(v) if is_alloc(self, v) => Ref::Owned,
            _ => {
                let path = self.ref_target(at, value)?;
                if path.steps.iter().any(|s| matches!(s, PathStep::Index(_))) {
                    return self.no(at, "a reference to an element, kept in a variable");
                }
                Ref::Alias(path)
            }
        };
        Ok(())
    }

    /// The place a reference refers to.
    fn ref_target(&self, at: InstId, of: Operand) -> Res<Path> {
        match of.get() {
            Use::Value(v) => match self.op(v) {
                Op::Ref { place, .. } => self.resolve(v, place),
                Op::Coerce { value, .. } => self.ref_target(v, value),
                _ => self.no(at, "a reference that is made by something else than `ref`"),
            },
            Use::Copy(l) | Use::Move(l) => match &self.refs[l.index()] {
                Ref::Param | Ref::Owned => Ok(Path { local: l, steps: Vec::new(), ty: self.deref(self.local_ty(l)) }),
                Ref::Alias(p) => Ok(p.clone()),
                Ref::No | Ref::Unset => self.no(at, "a reference that is read before it is set"),
            },
            Use::Const(_) => self.no(at, "a constant reference"),
        }
    }

    fn deref(&self, ty: Ty) -> Ty {
        if let TypeKind::Ref { to, .. } = self.kind(ty) { to } else { ty }
    }

    /// A place as a local of the model and the steps from it.
    fn resolve(&self, at: InstId, place: PlaceId) -> Res<Path> {
        let Some(&p) = self.body.places.get(place.index()) else { return self.no(at, "a place that isn't there") };
        let steps = self.body.steps(p).unwrap_or_default();
        let (mut path, rest) = match &self.refs[p.local.index()] {
            Ref::No => (Path { local: p.local, steps: Vec::new(), ty: self.local_ty(p.local) }, steps),
            r => {
                let Some((Step::Deref, rest)) = steps.split_first() else { return self.no(at, "a reference that is used as a value") };
                match r {
                    Ref::Alias(path) => (path.clone(), rest),
                    Ref::Param | Ref::Owned => (Path { local: p.local, steps: Vec::new(), ty: self.deref(self.local_ty(p.local)) }, rest),
                    _ => return self.no(at, "a reference that is read before it is set"),
                }
            }
        };
        for &s in rest {
            match (s, self.kind(path.ty)) {
                (Step::Field(i), TypeKind::Struct(of)) => {
                    let name = self.fields.get(&of.def).and_then(|f| f.get(i as usize)).cloned();
                    let ty = self.body.fields(path.ty).and_then(|f| f.get(i as usize).copied());
                    let (Some(name), Some(ty)) = (name, ty) else { return self.no(at, "a field that isn't there") };
                    path.steps.push(PathStep::Field(name));
                    path.ty = ty;
                }
                (Step::Index(o), TypeKind::Array { elem, .. } | TypeKind::Slice { elem }) => {
                    path.steps.push(PathStep::Index(o));
                    path.ty = elem;
                }
                _ => return self.no(at, "a reference inside a struct or an array"),
            }
        }
        Ok(path)
    }

    /// Whether a callee is given a `&mut`, or leaves by an exit: then its call is a statement of its own.
    fn is_statement_call(&self, callee: crate::mir::CalleeId) -> bool {
        let Some(c) = self.body.callees.get(callee.index()) else { return true };
        let params = self.body.ty_list(c.params).unwrap_or_default();
        c.exits.len > 0 || params.iter().any(|&t| matches!(self.kind(t), TypeKind::Ref { mutable: true, .. }))
    }

    /// A value that is no code: a reference, which stands for its place.
    fn is_ref_value(&self, i: usize) -> bool {
        matches!(self.body.insts[i].op, Op::Ref { .. } | Op::Coerce { .. })
    }

    /// Which values are written where they are used. A value is, when everything between it and its use is part of
    /// the same expression, in the order Lean runs the `(← …)`s of one: from the left, the inner ones first.
    fn plan_inline(&mut self) {
        let n = self.body.insts.len();
        let mut forced = vec![false; n];
        for i in 0..n {
            self.inline[i] = self.is_ref_value(i);
            // An index that is read and written again is named, so that it runs once.
            let named = match self.body.insts[i].op {
                Op::Call { callee, .. } if self.is_statement_call(callee) => vec![InstId(index(i))],
                Op::Ref { place, .. } => self.place_values(place, false),
                Op::Store { to, .. } | Op::Copy { to, .. } => self.place_values(to, true),
                _ => Vec::new(),
            };
            for v in named {
                forced[v.index()] = true;
            }
        }
        let quiet = |f: &Self, i: usize| f.is_ref_value(i) || matches!(f.body.insts[i].op, Op::Live(_) | Op::Dead(_));
        let (mut start, mut depth) = ((0..n).collect::<Vec<_>>(), vec![0usize; n]);
        for u in 0..n {
            let mut pos = u;
            for o in reads(self.body, InstId(index(u))).iter().rev() {
                let Use::Value(v) = o.get() else { continue };
                let v = v.index();
                if self.is_ref_value(v) {
                    continue;
                }
                while pos > 0 && quiet(self, pos - 1) {
                    pos -= 1;
                }
                if pos == 0 || pos - 1 != v || forced[v] || depth[v] >= DEEPEST {
                    break;
                }
                self.inline[v] = true;
                depth[u] = depth[u].max(depth[v] + 1);
                pos = start[v];
            }
            start[u] = pos;
        }
    }

    /// The values a place's indexes are, but the last one's if `but_last`.
    fn place_values(&self, place: PlaceId, but_last: bool) -> Vec<InstId> {
        let Some(&p) = self.body.places.get(place.index()) else { return Vec::new() };
        let steps = self.body.steps(p).unwrap_or_default();
        let steps = if but_last { &steps[..steps.len().saturating_sub(1)] } else { steps };
        steps
            .iter()
            .filter_map(|s| match s {
                Step::Index(o) => match o.get() {
                    Use::Value(v) => Some(v),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// The locals of the model that an operation writes.
    fn written(&self, i: InstId) -> Res<Vec<LocalId>> {
        let mut out = Vec::new();
        match self.op(i) {
            Op::Set { to, .. } if self.refs[to.index()] == Ref::No || self.refs[to.index()] == Ref::Owned => out.push(to),
            Op::Make { to, .. } | Op::Fill { to, .. } | Op::CallInto { to, .. } => out.push(to),
            Op::Store { to, .. } | Op::Copy { to, .. } => out.push(self.resolve(i, to)?.local),
            _ => {}
        }
        if let Op::Call { callee, args } | Op::CallInto { callee, args, .. } = self.op(i) {
            for (o, t) in self.call_args(callee, args) {
                if matches!(self.kind(t), TypeKind::Ref { mutable: true, .. }) {
                    out.push(self.ref_target(i, o)?.local);
                }
            }
        }
        Ok(out)
    }

    /// The locals of the model that an operation reads or writes.
    fn mentions(&self, i: InstId) -> Res<Vec<LocalId>> {
        let mut out = self.written(i)?;
        let place = |p: PlaceId, out: &mut Vec<LocalId>| -> Res<()> {
            out.push(self.resolve(i, p)?.local);
            Ok(())
        };
        match self.op(i) {
            Op::Live(l) | Op::Dead(l) | Op::OnExit { to: Some(l), .. } => out.push(l),
            Op::Load { from: p, .. } | Op::Copy { from: p, .. } | Op::Ref { place: p, .. } => place(p, &mut out)?,
            _ => {}
        }
        for o in reads(self.body, i) {
            if let Use::Copy(l) | Use::Move(l) = o.get() {
                match &self.refs[l.index()] {
                    Ref::Alias(p) => out.push(p.local),
                    _ => out.push(l),
                }
            }
        }
        Ok(out)
    }

    fn call_args(&self, callee: crate::mir::CalleeId, args: crate::mir::ArgsId) -> Vec<(Operand, Ty)> {
        let Some(c) = self.body.callees.get(callee.index()) else { return Vec::new() };
        let params = self.body.ty_list(c.params).unwrap_or_default();
        let given = self.body.args(args, params.len()).unwrap_or_default();
        given.iter().copied().zip(params.iter().copied()).collect()
    }

    /// The type `f.Out` of a function with exits: how it leaves, and what that carries.
    fn out_type(&self) -> Res<Option<String>> {
        if !self.has_exits {
            return Ok(None);
        }
        let mut text = format!("\ninductive {}.Out where\n", self.name);
        let ret = if self.body.ret == Ty::UNIT { String::new() } else { format!(" (result : {})", self.ty(self.body.ret)?) };
        text.push_str(&format!("  | ret{ret}\n"));
        for (k, &t) in self.body.ty_list(self.body.exits).unwrap_or_default().iter().enumerate() {
            let carried = if t == Ty::UNIT { String::new() } else { format!(" (carried : {})", self.ty(t)?) };
            text.push_str(&format!("  | exit{}{carried}\n", k + 1));
        }
        text.push_str("  deriving Repr\n");
        Ok(Some(text))
    }

    fn translate(&mut self) -> Res<()> {
        let params: Vec<LocalId> = (0..self.body.params).map(LocalId).collect();
        let mut text = format!("def {}{} : M {} := do\n", self.name, self.binders(&params)?, paren(&self.result_ty));
        self.calls.push(BTreeSet::new());
        self.live.clone_from(&params);
        for &p in &params {
            if self.writes[p.index()] > 0 {
                let name = &self.locals[p.index()];
                text.push_str(&format!("  let mut {name} := {name}\n"));
            }
        }
        let ctx = Ctx { loop_: None };
        self.block(&mut text, 1, 0, self.body.insts.len(), &ctx)?;
        let calls = self.calls.pop().unwrap_or_default();
        self.items.insert(0, Item { name: self.name.clone(), text, calls });
        Ok(())
    }

    /// `(x low : i64) (p : Point)`: parameters, those of the same type together.
    fn binders(&self, params: &[LocalId]) -> Res<String> {
        let mut groups: Vec<(Vec<&str>, String)> = Vec::new();
        for &p in params {
            let ty = bare(self.ty(self.local_ty(p))?);
            match groups.last_mut() {
                Some((names, t)) if *t == ty => names.push(&self.locals[p.index()]),
                _ => groups.push((vec![&self.locals[p.index()]], ty)),
            }
        }
        Ok(groups.iter().fold(String::new(), |all, (names, ty)| all + &format!(" ({} : {ty})", names.join(" "))))
    }

    fn line(out: &mut String, depth: usize, text: &str) {
        for _ in 0..depth {
            out.push_str("  ");
        }
        out.push_str(text);
        out.push('\n');
    }

    /// Declares the locals that began and aren't set yet, so that what comes next may set them.
    fn flush(&mut self, out: &mut String, depth: usize, only: Option<&[LocalId]>) -> Res<()> {
        let mut keep = Vec::new();
        for l in std::mem::take(&mut self.pending) {
            if only.is_some_and(|o| !o.contains(&l)) {
                keep.push(l);
                continue;
            }
            let ty = bare(self.ty(self.local_ty(l))?);
            Self::line(out, depth, &format!("let mut {} : {ty} := default", self.locals[l.index()]));
        }
        self.pending = keep;
        Ok(())
    }

    /// The operations from `i` up to `end`, a region's inside. Whether its end is reached.
    fn block(&mut self, out: &mut String, depth: usize, mut i: usize, end: usize, ctx: &Ctx) -> Res<bool> {
        if depth > DEEPEST {
            return self.no(InstId(index(i)), format!("regions inside each other more than {DEEPEST} deep"));
        }
        let (live, pending) = (self.live.len(), self.pending.len());
        let mut falls = true;
        let start = out.len();
        while i < end {
            let id = InstId(index(i));
            let op = self.op(id);
            if !matches!(op, Op::Live(_) | Op::Dead(_) | Op::Set { .. } | Op::Make { .. } | Op::Fill { .. } | Op::CallInto { .. }) {
                let mentioned = self.mentions(id)?;
                self.flush(out, depth, Some(&mentioned))?;
            }
            i = self.inst(out, depth, i, ctx, &mut falls)?;
        }
        if out.len() == start {
            Self::line(out, depth, "pure ()");
        }
        self.live.truncate(live);
        self.pending.truncate(pending);
        Ok(falls)
    }

    /// One operation, or a region with all of it. Where the next one is.
    #[expect(clippy::too_many_lines, reason = "one case for each operation")]
    fn inst(&mut self, out: &mut String, depth: usize, i: usize, ctx: &Ctx, falls: &mut bool) -> Res<usize> {
        let id = InstId(index(i));
        let line = |out: &mut String, text: &str| Self::line(out, depth, text);
        match self.op(id) {
            Op::Live(l) => {
                self.live.push(l);
                if matches!(self.refs[l.index()], Ref::No | Ref::Owned) {
                    self.pending.push(l);
                }
            }
            Op::Dead(l) => {
                self.live.retain(|&x| x != l);
                self.pending.retain(|&x| x != l);
            }
            Op::Set { to, value } => {
                if matches!(self.refs[to.index()], Ref::No | Ref::Owned) {
                    let (text, monadic) = self.rhs(value)?;
                    self.assign(out, depth, to, &text, monadic)?;
                }
            }
            Op::Store { to, value } => {
                let path = self.resolve(id, to)?;
                let value = self.operand(value)?.arg();
                self.write(out, depth, &path, value)?;
            }
            Op::Copy { to, from } => {
                let to = self.resolve(id, to)?;
                let value = self.read(&self.resolve(id, from)?)?.arg();
                self.write(out, depth, &to, value)?;
            }
            Op::Make { to, parts } => {
                let ty = self.local_ty(to);
                let text = match self.kind(ty) {
                    TypeKind::Struct(of) => {
                        let names = self.fields.get(&of.def).cloned().unwrap_or_default();
                        let given = self.body.args(parts, names.len()).unwrap_or_default();
                        let mut fields = Vec::new();
                        for (n, &o) in names.iter().zip(given) {
                            fields.push(format!("{n} := {}", self.operand(o)?.value()));
                        }
                        format!("{{ {} }}", fields.join(", "))
                    }
                    TypeKind::Array { len, .. } => {
                        let given = self.body.args(parts, usize::try_from(len).unwrap_or(0)).unwrap_or_default();
                        let elems: Res<Vec<String>> = given.iter().map(|&o| Ok(self.operand(o)?.value())).collect();
                        format!("#v[{}]", elems?.join(", "))
                    }
                    _ => return self.no(id, "`make` of something that is no struct or array"),
                };
                self.assign(out, depth, to, &text, false)?;
            }
            Op::Fill { to, value } => {
                let TypeKind::Array { len, .. } = self.kind(self.local_ty(to)) else { return self.no(id, "`fill` of no array") };
                let text = format!("Vector.replicate {len} {}", self.operand(value)?.arg());
                self.assign(out, depth, to, &text, false)?;
            }
            Op::Ref { .. } | Op::Coerce { .. } => {}
            Op::Call { callee, args } if self.is_statement_call(callee) => {
                let value = self.body.value_ty(id).map(|_| id);
                return self.call_statement(out, depth, id, callee, args, Target::Value(value), ctx, falls);
            }
            Op::CallInto { callee, args, to } => {
                return self.call_statement(out, depth, id, callee, args, Target::Local(to), ctx, falls);
            }
            Op::Call { .. } if self.body.value_ty(id).is_none() => {
                let (text, _) = self.op_expr(id)?;
                line(out, &text.text);
            }
            Op::Load { .. }
            | Op::Len { .. }
            | Op::Bounds { .. }
            | Op::Binary { .. }
            | Op::Compare { .. }
            | Op::Neg { .. }
            | Op::Not { .. }
            | Op::Convert { .. }
            | Op::Call { .. }
            | Op::CallBuiltin { .. } => {
                if let Op::CallBuiltin { which: Builtin::Print | Builtin::PrintI64 | Builtin::Debug, .. } = self.op(id) {
                    return self.no(id, PRINTING);
                }
                if !self.inline[i] {
                    let (e, monadic) = self.op_expr(id)?;
                    let ty = self.body.value_ty(id).map_or(Ok("Unit".into()), |t| self.ty(t))?;
                    let arrow = if monadic { "←" } else { ":=" };
                    line(out, &format!("let «%{}» : {} {arrow} {}", self.value_no[i], bare(ty), e.value()));
                }
            }
            Op::Discard { value } => {
                if let Use::Value(v) = value.get()
                    && self.inline[v.index()]
                {
                    let (e, monadic) = self.op_expr(v)?;
                    if monadic {
                        line(out, &format!("let _ ← {}", e.text));
                    } else if e.effect {
                        line(out, &format!("let _ := {}", e.value()));
                    }
                }
            }
            Op::If { cond, other, end } => {
                self.flush(out, depth, None)?;
                let c = self.operand(cond)?;
                line(out, &format!("if {} then", c.text));
                let then_falls = self.block(out, depth + 1, i + 1, other.index(), ctx)?;
                let mut else_falls = true;
                if other != end {
                    line(out, "else");
                    else_falls = self.block(out, depth + 1, other.index() + 1, end.index(), ctx)?;
                }
                *falls = then_falls || else_falls;
                return Ok(end.index() + 1);
            }
            Op::Loop { end } => {
                self.flush(out, depth, None)?;
                *falls = self.loop_site(out, depth, id, end, ctx)?;
                return Ok(end.index() + 1);
            }
            Op::Break { of } => {
                line(out, &self.jump(id, ctx, of, false)?);
                *falls = false;
            }
            Op::Continue { of } => {
                line(out, &self.jump(id, ctx, of, true)?);
                *falls = false;
            }
            Op::BreakUnless { cond, of } => {
                let c = self.operand(cond)?;
                let jump = self.jump(id, ctx, of, false)?;
                line(out, &format!("unless {} do {jump}", c.text));
            }
            Op::Return { value } => {
                let v = value.map(|o| self.operand(o)).transpose()?;
                let leave = match (self.has_exits, v) {
                    (true, Some(v)) => Some(format!(".ret {}", v.arg())),
                    (true, None) => Some(".ret".into()),
                    (false, v) => v.map(|v| v.value()),
                };
                line(out, &self.leave(ctx, leave));
                *falls = false;
            }
            Op::Exit { exit, value } => {
                let v = value.map(|o| self.operand(o)).transpose()?;
                let leave = match v {
                    Some(v) => format!(".exit{exit} {}", v.arg()),
                    None => format!(".exit{exit}"),
                };
                line(out, &self.leave(ctx, Some(leave)));
                *falls = false;
            }
            Op::OnExit { .. } | Op::Else { .. } | Op::End { .. } => return self.no(id, "a region where none can begin"),
        }
        Ok(i + 1)
    }

    /// `return` from the function, with the `&mut` parameters as they are.
    fn leave(&self, ctx: &Ctx, leave: Option<String>) -> String {
        let mut parts: Vec<String> = leave.into_iter().collect();
        parts.extend(self.mut_params.iter().map(|p| self.locals[p.index()].clone()));
        let result = tuple(&parts);
        match ctx.loop_ {
            None => format!("return {result}"),
            Some(_) => format!("return .ret {}", paren(&result)),
        }
    }

    /// `break` or `continue` of the loop at `of`, from inside a turn of a loop.
    fn jump(&self, at: InstId, ctx: &Ctx, of: InstId, cont: bool) -> Res<String> {
        let Some(l) = &ctx.loop_ else { return self.no(at, "a jump to a loop that it isn't in") };
        let state = tuple(&l.state.iter().map(|s| self.locals[s.index()].clone()).collect::<Vec<_>>());
        let no = self.loop_no[of.index()];
        Ok(match (cont, of == l.at) {
            (true, true) => {
                let args: Vec<&str> = l.params.iter().map(|p| self.locals[p.index()].as_str()).collect();
                format!("return (← {})", [l.name.as_str()].into_iter().chain(args).collect::<Vec<_>>().join(" "))
            }
            (true, false) => format!("return .cont {no} {}", paren(&state)),
            (false, _) => format!("return .brk {no} {}", paren(&state)),
        })
    }

    /// The right side of `x := …` or `x ← …`, and which it is.
    fn rhs(&mut self, value: Operand) -> Res<(String, bool)> {
        if let Use::Value(v) = value.get()
            && self.inline[v.index()]
        {
            let (e, monadic) = self.op_expr(v)?;
            return Ok((e.value(), monadic));
        }
        Ok((self.operand(value)?.value(), false))
    }

    /// Sets a whole local, declaring it if it began just before.
    fn assign(&mut self, out: &mut String, depth: usize, to: LocalId, text: &str, monadic: bool) -> Res<()> {
        let arrow = if monadic { "←" } else { ":=" };
        let name = &self.locals[to.index()];
        if let Some(at) = self.pending.iter().position(|&l| l == to) {
            self.pending.remove(at);
            let ty = bare(self.ty(self.local_ty(to))?);
            let kw = if self.writes[to.index()] > 1 { "let mut" } else { "let" };
            Self::line(out, depth, &format!("{kw} {name} : {ty} {arrow} {text}"));
        } else {
            Self::line(out, depth, &format!("{name} {arrow} {text}"));
        }
        Ok(())
    }

    /// Writes `value` to a place.
    fn write(&mut self, out: &mut String, depth: usize, path: &Path, value: String) -> Res<()> {
        let name = self.locals[path.local.index()].clone();
        let steps = self.step_texts(&path.steps)?;
        match steps.as_slice() {
            [] => Self::line(out, depth, &format!("{name} := {}", bare_value(&value))),
            [Text::Index(i)] => Self::line(out, depth, &format!("{name} ← store {name} {i} {value}")),
            _ => {
                let text = update(&name, &steps, value);
                Self::line(out, depth, &format!("{name} := {}", bare_value(&text)));
            }
        }
        Ok(())
    }

    fn step_texts(&mut self, steps: &[PathStep]) -> Res<Vec<Text>> {
        steps
            .iter()
            .map(|s| {
                Ok(match s {
                    PathStep::Field(f) => Text::Field(f.clone()),
                    PathStep::Index(o) => Text::Index(self.operand(*o)?.arg()),
                })
            })
            .collect()
    }

    /// What a place holds.
    fn read(&mut self, path: &Path) -> Res<Expr> {
        let mut text = self.locals[path.local.index()].clone();
        let mut effect = false;
        for s in self.step_texts(&path.steps)? {
            match s {
                Text::Field(f) => text = format!("{text}.{f}"),
                Text::Index(i) => {
                    text = format!("(← load {text} {i})");
                    effect = true;
                }
            }
        }
        Ok(Expr { text, kind: Kind::Atom, effect, ty: None })
    }

    fn operand(&mut self, o: Operand) -> Res<Expr> {
        match o.get() {
            Use::Value(v) if self.inline[v.index()] => {
                if self.is_ref_value(v.index()) {
                    return self.no(v, "a reference that is used as a value");
                }
                let (e, monadic) = self.op_expr(v)?;
                if monadic { Ok(Expr { text: format!("(← {})", e.text), kind: Kind::Atom, effect: true, ty: None }) } else { Ok(e) }
            }
            Use::Value(v) => Ok(Expr::atom(format!("«%{}»", self.value_no[v.index()]))),
            Use::Copy(l) | Use::Move(l) => match self.refs[l.index()] {
                Ref::No => Ok(Expr::atom(self.locals[l.index()].clone())),
                _ => self.whole("a reference that is used as a value"),
            },
            Use::Const(c) => self.constant(c.index()),
        }
    }

    fn constant(&self, c: usize) -> Res<Expr> {
        let Some(k) = self.body.consts.get(c) else { return self.whole("a constant that isn't there") };
        let TypeKind::Scalar(s) = self.kind(k.ty) else { return self.whole("a string") };
        if s.kind == ScalarKind::Bool {
            return Ok(Expr::atom((k.bits != 0).to_string()));
        }
        let bits = u32::from(s.bits.clamp(1, 64));
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        let raw = k.bits & mask;
        let n =
            if s.kind == ScalarKind::Signed && raw >> (bits - 1) & 1 == 1 { i128::from(raw) - (1i128 << bits) } else { i128::from(raw) };
        let ty = Some(self.ty(k.ty)?);
        if n < 0 {
            Ok(Expr { text: format!("Word.wrap ({n})"), kind: Kind::App, effect: false, ty })
        } else {
            Ok(Expr { text: n.to_string(), kind: Kind::Atom, effect: false, ty })
        }
    }

    /// What a value is, and whether that is an action of `M` that has to run.
    #[expect(clippy::too_many_lines, reason = "one case for each operation")]
    fn op_expr(&mut self, id: InstId) -> Res<(Expr, bool)> {
        let pure = |text: String| Ok((Expr::app(text, false), false));
        let action = |text: String| Ok((Expr::app(text, false), true));
        match self.op(id) {
            Op::Load { from, .. } => Ok((self.read(&self.resolve(id, from)?)?, false)),
            Op::Len { of } => {
                let path = self.ref_target(id, of)?;
                pure(format!("len {}", self.read(&path)?.arg()))
            }
            Op::Bounds { index, len } => {
                let (i, n) = (self.operand(index)?, self.operand(len)?);
                action(format!("{}.bounds {}", i.recv(), n.arg()))
            }
            Op::Binary { op, overflow, ty, left, right } => {
                let (l, r) = (self.operand(left)?, self.operand(right)?);
                let effect = l.effect || r.effect;
                if matches!(self.kind(ty), TypeKind::Scalar(s) if s.kind == ScalarKind::Bool) {
                    let text = match op {
                        BinOp::And => format!("{} && {}", l.arg(), r.arg()),
                        BinOp::Or => format!("{} || {}", l.arg(), r.arg()),
                        BinOp::Xor => format!("Bool.xor {} {}", l.arg(), r.arg()),
                        _ => return self.no(id, "arithmetic on `bool`"),
                    };
                    return Ok((Expr::app(text, effect), false));
                }
                self.int_type(id, ty)?;
                let (name, monadic) = binary_method(op, overflow);
                // A shift's amount may be of any type, so a constant one says which.
                let r = if op.is_shift() { r.recv() } else { r.arg() };
                Ok((Expr::app(format!("{}.{name} {r}", l.recv()), effect), monadic))
            }
            Op::Compare { op, ty, left, right } => {
                let (l, r) = (self.operand(left)?, self.operand(right)?);
                let effect = l.effect || r.effect;
                let left = if l.ty.is_some() && r.ty.is_some() { l.recv() } else { l.arg() };
                if matches!(self.kind(ty), TypeKind::Scalar(s) if s.kind == ScalarKind::Bool) {
                    let r = r.arg();
                    let text = match op {
                        CmpOp::Eq => return Ok((Expr { text: format!("{left} = {r}"), kind: Kind::Prop, effect, ty: None }, false)),
                        CmpOp::Ne => return Ok((Expr { text: format!("{left} ≠ {r}"), kind: Kind::Prop, effect, ty: None }, false)),
                        CmpOp::Lt => format!("!{left} && {r}"),
                        CmpOp::Le => format!("!{left} || {r}"),
                        CmpOp::Gt => format!("{left} && !{r}"),
                        CmpOp::Ge => format!("{left} || !{r}"),
                    };
                    return Ok((Expr::app(text, effect), false));
                }
                self.int_type(id, ty)?;
                let sign = match op {
                    CmpOp::Eq => "=",
                    CmpOp::Ne => "≠",
                    CmpOp::Lt => "<",
                    CmpOp::Le => "≤",
                    CmpOp::Gt => ">",
                    CmpOp::Ge => "≥",
                };
                Ok((Expr { text: format!("{left} {sign} {}", r.arg()), kind: Kind::Prop, effect, ty: None }, false))
            }
            Op::Neg { overflow, ty, of } => {
                self.int_type(id, ty)?;
                let x = self.operand(of)?;
                match overflow {
                    Overflow::Stops => action(format!("{}.neg", x.recv())),
                    Overflow::Wraps => Ok((Expr::app(format!("{}.wrappingNeg", x.recv()), x.effect), false)),
                }
            }
            Op::Not { ty, of } => {
                let x = self.operand(of)?;
                if matches!(self.kind(ty), TypeKind::Scalar(s) if s.kind == ScalarKind::Bool) {
                    if x.kind == Kind::Prop {
                        return Ok((Expr { text: format!("¬({})", x.text), kind: Kind::Prop, effect: x.effect, ty: None }, false));
                    }
                    return Ok((Expr::app(format!("!{}", x.arg()), x.effect), false));
                }
                self.int_type(id, ty)?;
                Ok((Expr::app(format!("{}.not", x.recv()), x.effect), false))
            }
            Op::Convert { fit, ty, of } => {
                self.int_type(id, ty)?;
                if let Some(t) = self.body.operand_ty(of) {
                    self.int_type(id, t)?;
                }
                let (x, to) = (self.operand(of)?, bare(self.ty(ty)?));
                match fit {
                    Fit::Stops => action(format!("({}.convert : M {})", x.recv(), paren(&to))),
                    Fit::Wraps => Ok((Expr::atom(format!("({}.wrapTo : {to})", x.recv())), false)),
                    Fit::Clamps => Ok((Expr::atom(format!("({}.clampTo : {to})", x.recv())), false)),
                }
            }
            Op::Call { callee, args } => {
                let text = self.call_text(id, callee, args)?.0;
                action(text)
            }
            Op::CallBuiltin { which: Builtin::AllocArray, ty, args } => {
                let TypeKind::Slice { elem } = self.kind(self.deref(ty)) else {
                    return self.no(id, "`alloc_array` of something that is no slice");
                };
                let size = match self.kind(elem) {
                    TypeKind::Scalar(s) if s.lanes == 1 => u32::from(s.bits).div_ceil(8),
                    _ => return self.no(id, "`alloc_array` of elements that are no number or `bool`"),
                };
                let n = self.body.args(args, 1).and_then(|a| a.first().copied());
                let Some(n) = n else { return self.no(id, "`alloc_array` without a length") };
                let n = self.operand(n)?;
                action(format!("alloc {size} {}", n.recv()))
            }
            Op::CallBuiltin { .. } => self.no(id, PRINTING),
            Op::Ref { .. } | Op::Coerce { .. } => self.no(id, "a reference that is made and never used"),
            _ => self.no(id, "a value of an operation that gives none, which no valid MIR has"),
        }
    }

    fn int_type(&self, at: InstId, ty: Ty) -> Res<()> {
        match self.kind(ty) {
            TypeKind::Scalar(s) if s.lanes != 1 => self.no(at, "vectors of numbers"),
            TypeKind::Scalar(s) if s.kind != ScalarKind::Bool => Ok(()),
            _ => self.no(at, "arithmetic on something that is no integer"),
        }
    }

    /// `f a b`, and the places of what is passed as `&mut`.
    fn call_text(&mut self, at: InstId, callee: crate::mir::CalleeId, args: crate::mir::ArgsId) -> Res<(String, Vec<Path>)> {
        let Some(c) = self.body.callees.get(callee.index()).copied() else { return self.no(at, "a callee that isn't there") };
        let crate::mir::Called::Fn(of) = c.of;
        if !of.args.is_none() {
            return self.no(at, "a call of a generic function");
        }
        let Some(name) = self.global.get(&of.def).cloned() else {
            return self.no(at, "a call of a function whose body isn't exported with it");
        };
        if let Some(calls) = self.calls.last_mut() {
            calls.insert(name.clone());
        }
        let mut text = name;
        let mut muts = Vec::new();
        let mut refs: Vec<(Path, bool)> = Vec::new();
        for (o, t) in self.call_args(callee, args) {
            let arg = match self.kind(t) {
                TypeKind::Ref { mutable, to, .. } => {
                    let path = self.ref_target(at, o)?;
                    // The callee's writes through one would be missed through the other. Borrow checking refuses this
                    // in a source; MIR that hasn't been through it, such as the text form's, is refused here.
                    if refs.iter().any(|(p, m)| (mutable || *m) && overlap(p, &path)) {
                        return self.no(at, "two references to one place in one call, one of them `&mut`");
                    }
                    refs.push((path.clone(), mutable));
                    let mut arg = self.read(&path)?.arg();
                    if matches!(self.kind(to), TypeKind::Slice { .. }) && matches!(self.kind(path.ty), TypeKind::Array { .. }) {
                        if mutable {
                            return self.no(at, "an array that is passed as a `&mut` slice");
                        }
                        arg = format!("{arg}.toArray");
                    }
                    if mutable {
                        muts.push(path);
                    }
                    arg
                }
                _ => self.operand(o)?.arg(),
            };
            text.push(' ');
            text.push_str(&arg);
        }
        Ok((text, muts))
    }

    /// A call that is given a `&mut` or leaves by an exit: what it gives back is written where it belongs, and each
    /// exit runs its `on_exit` region.
    #[expect(clippy::too_many_arguments, reason = "where the call is, what it calls and where its result goes")]
    fn call_statement(
        &mut self,
        out: &mut String,
        depth: usize,
        at: InstId,
        callee: crate::mir::CalleeId,
        args: crate::mir::ArgsId,
        target: Target,
        ctx: &Ctx,
        falls: &mut bool,
    ) -> Res<usize> {
        let Some(c) = self.body.callees.get(callee.index()).copied() else { return self.no(at, "a callee that isn't there") };
        let exits = self.body.ty_list(c.exits).unwrap_or_default().to_vec();
        let (call, muts) = self.call_text(at, callee, args)?;
        let gives = !exits.is_empty() || c.ret != Ty::UNIT;
        let result = match target {
            Target::Value(Some(v)) if exits.is_empty() => format!("«%{}»", self.value_no[v.index()]),
            _ if !exits.is_empty() => "out'".to_string(),
            Target::Local(to) => primed(&self.locals[to.index()]),
            Target::Value(_) => "_".to_string(),
        };
        let mut parts: Vec<String> = if gives { vec![result.clone()] } else { Vec::new() };
        let mut primes: Vec<String> = Vec::new();
        for p in &muts {
            let mut name = primed(&self.locals[p.local.index()]);
            while primes.contains(&name) || parts.contains(&name) {
                name = primed(&name);
            }
            primes.push(name.clone());
            parts.push(name);
        }
        if let Target::Local(to) = target {
            if exits.is_empty() && muts.is_empty() {
                self.assign(out, depth, to, &call, true)?;
                return Ok(at.index() + 1);
            }
            self.flush(out, depth, Some(&[to]))?;
        }
        if parts.is_empty() {
            Self::line(out, depth, &call);
        } else {
            Self::line(out, depth, &format!("let {} ← {call}", tuple(&parts)));
        }
        for (p, name) in muts.iter().zip(&primes) {
            self.write(out, depth, p, name.clone())?;
        }
        let mut next = at.index() + 1;
        if exits.is_empty() {
            if let Target::Local(to) = target {
                self.assign(out, depth, to, &result, false)?;
            }
            return Ok(next);
        }
        let value = match target {
            Target::Value(Some(v)) => {
                let ty = bare(self.ty(c.ret)?);
                let name = format!("«%{}»", self.value_no[v.index()]);
                Self::line(out, depth, &format!("let mut {name} : {ty} := default"));
                Some(name)
            }
            Target::Local(to) => {
                self.flush(out, depth, Some(&[to]))?;
                Some(self.locals[to.index()].clone())
            }
            Target::Value(None) => None,
        };
        self.flush(out, depth, None)?;
        Self::line(out, depth, &format!("match {result} with"));
        match value {
            Some(v) => Self::line(out, depth, &format!("| .ret r' => {v} := r'")),
            None => Self::line(out, depth, "| .ret => pure ()"),
        }
        for _ in &exits {
            let Some(Op::OnExit { exit, end, to }) = self.body.op(InstId(index(next))) else {
                return self.no(at, "a call with exits that isn't followed by an `on_exit` for each");
            };
            let bind = match to {
                Some(l) => format!(" {}", self.locals[l.index()]),
                None => String::new(),
            };
            Self::line(out, depth, &format!("| .exit{exit}{bind} =>"));
            let live = self.live.len();
            if let Some(l) = to {
                self.live.push(l);
                if self.writes[l.index()] > 0 {
                    let name = &self.locals[l.index()];
                    Self::line(out, depth + 1, &format!("let mut {name} := {name}"));
                }
            }
            self.block(out, depth + 1, next + 1, end.index(), ctx)?;
            self.live.truncate(live);
            next = end.index() + 1;
        }
        *falls = true;
        Ok(next)
    }

    /// A loop: the definition of a turn of it, and its call here.
    fn loop_site(&mut self, out: &mut String, depth: usize, at: InstId, end: InstId, ctx: &Ctx) -> Res<bool> {
        let range = at.index() + 1..end.index();
        let (mut used, mut changed) = (BTreeSet::new(), BTreeSet::new());
        let (mut own_break, mut returns) = (false, false);
        let mut outer: BTreeSet<(u32, bool, InstId)> = BTreeSet::new();
        for i in range.clone() {
            let id = InstId(index(i));
            used.extend(self.mentions(id)?);
            changed.extend(self.written(id)?);
            match self.op(id) {
                Op::Break { of } | Op::BreakUnless { of, .. } if of == at => own_break = true,
                Op::Break { of } | Op::BreakUnless { of, .. } if !range.contains(&of.index()) => {
                    outer.insert((self.loop_no[of.index()], false, of));
                }
                Op::Continue { of } if of != at && !range.contains(&of.index()) => {
                    outer.insert((self.loop_no[of.index()], true, of));
                }
                Op::Return { .. } | Op::Exit { .. } => returns = true,
                _ => {}
            }
        }
        if returns {
            used.extend(self.mut_params.iter().copied());
        }
        let params: Vec<LocalId> = self.live.iter().copied().filter(|l| used.contains(l)).collect::<BTreeSet<_>>().into_iter().collect();
        let state: Vec<LocalId> = params.iter().copied().filter(|l| changed.contains(l)).collect();
        let name = format!("{}.loop{}", self.name, self.loop_no[at.index()]);

        let mut state_tys = Vec::new();
        for &s in &state {
            state_tys.push(self.ty(self.local_ty(s))?);
        }
        let mut text =
            format!("def {name}{} : M (Flow {} {}) := do\n", self.binders(&params)?, paren(&tuple_ty(&state_tys)), paren(&self.result_ty));
        for &s in &state {
            let n = &self.locals[s.index()];
            text.push_str(&format!("  let mut {n} := {n}\n"));
        }
        let saved = (std::mem::replace(&mut self.live, params.clone()), std::mem::take(&mut self.pending));
        self.calls.push(BTreeSet::new());
        let inner = Ctx { loop_: Some(LoopCtx { at, name: name.clone(), params: params.clone(), state: state.clone() }) };
        let args: Vec<&str> = params.iter().map(|p| self.locals[p.index()].as_str()).collect();
        let again = [name.as_str()].into_iter().chain(args.iter().copied()).collect::<Vec<_>>().join(" ");
        let falls = self.block(&mut text, 1, range.start, range.end, &inner)?;
        if falls {
            text.push_str(&format!("  {again}\n"));
        }
        let mut calls = self.calls.pop().unwrap_or_default();
        // A turn that never goes back to the start is no recursion: a plain `def` is easier to prove things about.
        if falls || range.clone().any(|i| self.op(InstId(index(i))) == Op::Continue { of: at }) {
            calls.insert(name.clone());
        }
        self.items.push(Item { name: name.clone(), text, calls });
        (self.live, self.pending) = saved;
        if let Some(calls) = self.calls.last_mut() {
            calls.insert(name);
        }

        let primes: Vec<String> = state.iter().map(|s| primed(&self.locals[s.index()])).collect();
        let pattern = if state.is_empty() { "_".to_string() } else { paren(&tuple(&primes)) };
        let assigns: Vec<String> = state.iter().zip(&primes).map(|(s, p)| format!("{} := {p}", self.locals[s.index()])).collect();
        let line = |out: &mut String, d: usize, text: &str| Self::line(out, d, text);
        line(out, depth, &format!("match ← {again} with"));
        let no = self.loop_no[at.index()];
        if own_break {
            line(out, depth, &format!("| .brk {no} {pattern} =>"));
            for a in &assigns {
                line(out, depth + 1, a);
            }
            if assigns.is_empty() {
                line(out, depth + 1, "pure ()");
            }
        }
        for &(n, cont, of) in &outer {
            line(out, depth, &format!("| .{} {n} {pattern} =>", if cont { "cont" } else { "brk" }));
            for a in &assigns {
                line(out, depth + 1, a);
            }
            line(out, depth + 1, &self.jump(at, ctx, of, cont)?);
        }
        if returns {
            let leave = match ctx.loop_ {
                None => "return r'",
                Some(_) => "return .ret r'",
            };
            // With a `'`, which no name of a program has: Lean refuses one that hides a `let mut`.
            line(out, depth, &format!("| .ret r' => {leave}"));
        }
        line(out, depth, "| _ => unreachable");
        Ok(own_break)
    }
}

/// Where a call's result goes.
#[derive(Clone, Copy)]
enum Target {
    /// It is a value, if it gives one.
    Value(Option<InstId>),
    Local(LocalId),
}

/// Whether two places may be the same or one inside the other: the same local, and no field where their paths part.
/// Two indexes count as the same element, whatever they are.
fn overlap(a: &Path, b: &Path) -> bool {
    a.local == b.local
        && a.steps.iter().zip(&b.steps).all(|pair| match pair {
            (PathStep::Field(x), PathStep::Field(y)) => x == y,
            _ => true,
        })
}

/// A step of a place, as text.
enum Text {
    Field(String),
    Index(String),
}

/// `{ x with f := … }` and `store`s: a place written, from its local out.
fn update(cur: &str, steps: &[Text], value: String) -> String {
    match steps.split_first() {
        None => value,
        Some((Text::Field(f), rest)) => {
            let inner = update(&format!("{cur}.{f}"), rest, value);
            format!("{{ {cur} with {f} := {} }}", bare_value(&inner))
        }
        Some((Text::Index(i), rest)) => {
            let inner = if rest.is_empty() { value } else { paren(&update(&format!("(← load {cur} {i})"), rest, value)) };
            format!("(← store {cur} {i} {inner})")
        }
    }
}

/// An argument as a value: without the parentheses around it.
fn bare_value(text: &str) -> String {
    match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) if balanced(inner) && !inner.starts_with('←') => inner.to_string(),
        _ => text.to_string(),
    }
}

/// Whether the brackets of a text close in order, so that `(a) (b)` isn't taken for one.
fn balanced(text: &str) -> bool {
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

fn paren(text: &str) -> String {
    if text.contains(' ') && !(text.starts_with('(') && text.ends_with(')') && balanced(&text[1..text.len() - 1])) {
        format!("({text})")
    } else {
        text.to_string()
    }
}

/// `()`, `x` or `(x, y)`.
fn tuple(parts: &[String]) -> String {
    match parts {
        [] => "()".into(),
        [one] => one.clone(),
        _ => format!("({})", parts.join(", ")),
    }
}

/// `Unit`, `T` or `T × U`.
fn tuple_ty(parts: &[String]) -> String {
    match parts {
        [] => "Unit".into(),
        [one] => one.clone(),
        _ => parts.iter().map(|p| bare(p.clone())).collect::<Vec<_>>().join(" × "),
    }
}

/// The prelude's method for an operation, and whether it may stop.
fn binary_method(op: BinOp, overflow: Overflow) -> (&'static str, bool) {
    match (op, overflow) {
        (BinOp::Add, Overflow::Stops) => ("add", true),
        (BinOp::Sub, Overflow::Stops) => ("sub", true),
        (BinOp::Mul, Overflow::Stops) => ("mul", true),
        (BinOp::Div, Overflow::Stops) => ("div", true),
        (BinOp::Rem, Overflow::Stops) => ("rem", true),
        (BinOp::Shl, Overflow::Stops) => ("shl", true),
        (BinOp::Shr, Overflow::Stops) => ("shr", true),
        (BinOp::Add, Overflow::Wraps) => ("wrappingAdd", false),
        (BinOp::Sub, Overflow::Wraps) => ("wrappingSub", false),
        (BinOp::Mul, Overflow::Wraps) => ("wrappingMul", false),
        (BinOp::Div, Overflow::Wraps) => ("wrappingDiv", true),
        (BinOp::Rem, Overflow::Wraps) => ("wrappingRem", true),
        (BinOp::Shl, Overflow::Wraps) => ("wrappingShl", false),
        (BinOp::Shr, Overflow::Wraps) => ("wrappingShr", false),
        (BinOp::And, _) => ("and", false),
        (BinOp::Or, _) => ("or", false),
        (BinOp::Xor, _) => ("xor", false),
    }
}

/// An operation's operands, in the order it reads them: a place's indexes first.
fn reads(body: &Body, i: InstId) -> Vec<Operand> {
    let place = |p: PlaceId| -> Vec<Operand> {
        let Some(&p) = body.places.get(p.index()) else { return Vec::new() };
        body.steps(p).unwrap_or_default().iter().filter_map(|s| if let Step::Index(o) = s { Some(*o) } else { None }).collect()
    };
    let args = |first, len: usize| body.args(first, len).unwrap_or_default().to_vec();
    let Some(op) = body.op(i) else { return Vec::new() };
    match op {
        Op::Set { value, .. } | Op::Fill { value, .. } | Op::Coerce { value, .. } | Op::Discard { value } => vec![value],
        Op::Load { from, .. } => place(from),
        Op::Store { to, value } => [place(to), vec![value]].concat(),
        Op::Copy { to, from } => [place(to), place(from)].concat(),
        Op::Ref { place: p, .. } => place(p),
        Op::Make { to, parts } => {
            let ty = body.local_ty(to).unwrap_or(Ty::ERROR);
            let len = match body.types.kind(ty) {
                TypeKind::Struct(_) => body.fields(ty).map_or(0, <[Ty]>::len),
                TypeKind::Array { len, .. } => usize::try_from(len).unwrap_or(0),
                _ => 0,
            };
            args(parts, len)
        }
        Op::Len { of } | Op::Neg { of, .. } | Op::Not { of, .. } | Op::Convert { of, .. } => vec![of],
        Op::Bounds { index, len } => vec![index, len],
        Op::Binary { left, right, .. } | Op::Compare { left, right, .. } => vec![left, right],
        Op::Call { callee, args: a } | Op::CallInto { callee, args: a, .. } => {
            let len = body.callees.get(callee.index()).map_or(0, |c| c.params.len as usize);
            args(a, len)
        }
        Op::CallBuiltin { which, args: a, .. } => args(a, which.arity()),
        Op::If { cond, .. } | Op::BreakUnless { cond, .. } => vec![cond],
        Op::Return { value } | Op::Exit { value, .. } => value.into_iter().collect(),
        Op::Live(_)
        | Op::Dead(_)
        | Op::Else { .. }
        | Op::Loop { .. }
        | Op::OnExit { .. }
        | Op::End { .. }
        | Op::Break { .. }
        | Op::Continue { .. } => Vec::new(),
    }
}

#[cfg(test)]
pub(super) fn tests_taken() -> impl FnMut(&str) -> String {
    let mut taken = Taken::reserved();
    move |name| taken.give(name)
}
