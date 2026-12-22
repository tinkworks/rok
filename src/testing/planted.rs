//! Properties and models with a planted bug whose simplest case is known: how often the engine finds the bug, and
//! how often it shrinks to that case.

use std::collections::BTreeMap;
use std::time::Duration;

use super::model::{Machine, Model};
use super::run::{Config, Verdict, check};
use super::saved::Saved;
use super::shape::{Bits, Param, Shape, Value, Variant};
use super::{Failure, Outcome, Property, Test};

fn holds(ok: bool) -> Outcome {
    if ok { Outcome::Pass } else { Outcome::Fail(Failure { place: "planted".into(), message: String::new() }) }
}

fn int(v: &Value) -> i128 {
    if let Value::Int(n) = v { *n } else { panic!("{v:?} is no integer") }
}

fn many(v: &Value) -> &[Value] {
    if let Value::Many(values) = v { values } else { panic!("{v:?} has no items") }
}

fn ints(v: &Value) -> Vec<i128> {
    many(v).iter().map(int).collect()
}

fn slice(item: Shape) -> Shape {
    Shape::Slice(Box::new(item))
}

struct Planted {
    name: &'static str,
    simplest: &'static str,
    test: Box<dyn Test>,
}

fn property(name: &'static str, simplest: &'static str, shapes: Vec<Shape>, ok: impl Fn(&[Value]) -> bool + 'static) -> Planted {
    let params = shapes.into_iter().zip(["a", "b", "c"]).map(|(s, n)| Param::new(n, s)).collect();
    Planted { name, simplest, test: Box::new(Property { params, body: move |v: &[Value]| holds(ok(v)) }) }
}

fn model(name: &'static str, simplest: &'static str, operations: Vec<Variant>, machine: impl Machine + 'static) -> Planted {
    Planted { name, simplest, test: Box::new(Model { operations, machine }) }
}

/// The shrinker's steps were chosen with these.
fn planted() -> Vec<Planted> {
    let (i64s, u64s) = (|| Shape::I64, || Shape::U64);
    let byte = || Shape::Int { signed: false, bits: Bits::B8 };
    let item = Shape::Struct {
        name: "Item".into(),
        fields: vec![Param::new("price", Shape::Int { signed: true, bits: Bits::B32 }), Param::new("sold", Shape::Bool)],
    };
    let op = |name: &str, fields: Vec<Shape>| Variant::new(name, fields);
    vec![
        property("above a limit", "a = 1001", vec![i64s()], |v| int(&v[0]) <= 1_000),
        property("below a limit", "a = -501", vec![i64s()], |v| int(&v[0]) >= -500),
        property("above 2^40", "a = 1099511627777", vec![u64s()], |v| int(&v[0]) <= 1 << 40),
        property("above a limit, one in seven", "a = 101", vec![i64s()], |v| int(&v[0]) <= 100 || int(&v[0]) % 7 != 3),
        property("the lowest integer", "a = -9223372036854775808", vec![i64s()], |v| int(&v[0]) != i128::from(i64::MIN)),
        property("a sum overflows", "a = 1, b = 18446744073709551615", vec![u64s(), u64s()], |v| {
            int(&v[0]) + int(&v[1]) <= i128::from(u64::MAX)
        }),
        property("a sum above a limit", "a = 0, b = 1001", vec![i64s(), i64s()], |v| int(&v[0]) + int(&v[1]) <= 1_000),
        property("two equal and above a limit", "a = 11, b = 11", vec![i64s(), i64s()], |v| v[0] != v[1] || int(&v[0]) <= 10),
        property("two 10 apart", "a = 0, b = -10", vec![i64s(), i64s()], |v| int(&v[0]) != int(&v[1]) + 10),
        property("a duplicate", "a = [0, 0]", vec![slice(i64s())], |v| {
            let mut n = ints(&v[0]);
            n.sort_unstable();
            n.windows(2).all(|w| w[0] != w[1])
        }),
        property("not sorted", "a = [0, -1]", vec![slice(i64s())], |v| ints(&v[0]).is_sorted()),
        property("three different", "a = [0, 1, -1]", vec![slice(i64s())], |v| {
            let mut n = ints(&v[0]);
            n.sort_unstable();
            n.dedup();
            n.len() < 3
        }),
        property("ten items", "a = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]", vec![slice(byte())], |v| many(&v[0]).len() < 10),
        property("a list's sum", "a = [1001]", vec![slice(i64s())], |v| ints(&v[0]).iter().sum::<i128>() <= 1_000),
        property("ten items in lists", "a = [[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]]", vec![slice(slice(byte()))], |v| {
            many(&v[0]).iter().map(|l| many(l).len()).sum::<usize>() < 10
        }),
        property("a struct in a list", "a = [Item { price: 101, sold: true }]", vec![slice(item)], |v| {
            many(&v[0]).iter().all(|item| int(&many(item)[0]) <= 100 || many(item)[1] == Value::Bool(false))
        }),
        property("an index at the end", "a = [0], b = 0", vec![slice(i64s()), u64s()], |v| int(&v[1]) + 1 != many(&v[0]).len() as i128),
        model(
            "a stack's third pop",
            "push(0); push(0); push(1); pop()",
            vec![op("push", vec![byte()]), op("pop", vec![])],
            Stack::default(),
        ),
        model("a list's last item", "push(0); push(1); get(1)", vec![op("push", vec![byte()]), op("get", vec![u64s()])], List::default()),
        model(
            "a ring that wraps",
            "put(0); put(0); put(0); put(0); take(); put(1); take()",
            vec![op("put", vec![byte()]), op("take", vec![])],
            Ring::default(),
        ),
        model(
            "a hash set's removal",
            "insert(0); insert(8); remove(0); contains(8)",
            vec![op("insert", vec![byte()]), op("remove", vec![byte()]), op("contains", vec![byte()])],
            Set::default(),
        ),
    ]
}

/// Written after the shrinker's steps, which weren't changed for them: they show what to expect of other bugs. Only
/// when the slow steps run was changed, for "close but not equal".
fn unseen() -> Vec<Planted> {
    let i16s = || slice(Shape::Int { signed: true, bits: Bits::B16 });
    let byte = || Shape::Int { signed: false, bits: Bits::B8 };
    let option = Shape::Enum(vec![Variant::new("None", vec![]), Variant::new("Some", vec![Shape::I64])]);
    let op = |name: &str, fields: Vec<Shape>| Variant::new(name, fields);
    let wrap = |v: &Value| ints(v).iter().fold(0_i16, |sum, n| sum.wrapping_add(i16::try_from(*n).unwrap()));
    vec![
        property("not its own reverse", "a = [0, 1]", vec![slice(Shape::I64)], |v| ints(&v[0]).iter().eq(ints(&v[0]).iter().rev())),
        property("five different in lists", "a = [[0, 1, -1, 2, -2]]", vec![slice(slice(Shape::I64))], |v| {
            let mut n: Vec<i128> = many(&v[0]).iter().flat_map(ints).collect();
            n.sort_unstable();
            n.dedup();
            n.len() < 5
        }),
        property("two small sums that wrap", "a = [-1], b = [-32768]", vec![i16s(), i16s()], move |v| {
            let (a, b) = (wrap(&v[0]), wrap(&v[1]));
            a >= 256 || b >= 256 || a.wrapping_add(b) < 1_280
        }),
        property("two that point at each other", "a = [1, 0]", vec![slice(byte())], |v| {
            let n = ints(&v[0]);
            let at = |i: i128| usize::try_from(i).ok().and_then(|i| n.get(i).copied());
            (0_i128..).zip(&n).all(|(i, to)| *to == i || at(*to) != Some(i))
        }),
        property("close but not equal", "a = 10, b = 6", vec![Shape::U64, Shape::U64], |v| {
            let (a, b) = (int(&v[0]), int(&v[1]));
            a < 10 || a == b || (a - b).abs() >= 5
        }),
        property("a product above a limit", "a = 1, b = 1001", vec![Shape::U64, Shape::U64], |v| {
            int(&v[0]).saturating_mul(int(&v[1])) <= 1_000
        }),
        property("a missing value before one", "a = [None, Some(0)]", vec![slice(option)], |v| {
            !many(&v[0]).windows(2).any(|w| matches!(w, [Value::Variant(0, _), Value::Variant(1, _)]))
        }),
        model(
            "a transfer to itself",
            "deposit(0, 1); transfer(0, 0, 1)",
            vec![op("deposit", vec![byte(), Shape::U64]), op("transfer", vec![byte(), byte(), Shape::U64])],
            Bank::default(),
        ),
        model(
            "a cache that forgets a use",
            "put(0); put(1); get(0); put(2); get(0)",
            vec![op("put", vec![byte()]), op("get", vec![byte()])],
            Cache::default(),
        ),
    ]
}

/// Four accounts. A transfer writes the target's new balance last, also when it is the source.
#[derive(Default)]
struct Bank([i128; 4]);

impl Machine for Bank {
    fn start(&mut self) {
        self.0 = [0; 4];
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        let account = |v: &Value| usize::try_from(int(v)).ok().filter(|i| *i < 4);
        let amount = int(&args[args.len() - 1]);
        let Some(from) = account(&args[0]) else { return Outcome::Skip };
        if operation == 0 {
            self.0[from] += amount;
            return Outcome::Pass;
        }
        let Some(to) = account(&args[1]).filter(|_| self.0[from] >= amount) else { return Outcome::Skip };
        let before: i128 = self.0.iter().sum();
        let (less, more) = (self.0[from] - amount, self.0[to] + amount);
        self.0[from] = less;
        self.0[to] = more;
        holds(self.0.iter().sum::<i128>() == before)
    }
}

/// Room for two, the longest unused goes first. The real one doesn't count a `get` as a use.
#[derive(Default)]
struct Cache {
    real: Vec<i128>,
    right: Vec<i128>,
}

impl Machine for Cache {
    fn start(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        let key = int(&args[0]);
        if operation == 0 {
            for keys in [&mut self.real, &mut self.right] {
                keys.retain(|k| *k != key);
                keys.push(key);
                if keys.len() > 2 {
                    keys.remove(0);
                }
            }
            return Outcome::Pass;
        }
        let right = self.right.contains(&key);
        if right {
            self.right.retain(|k| *k != key);
            self.right.push(key);
        }
        holds(self.real.contains(&key) == right)
    }
}

/// `pop` gives the first item instead of the last when there are three.
#[derive(Default)]
struct Stack(Vec<i128>);

impl Machine for Stack {
    fn start(&mut self) {
        self.0.clear();
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        if operation == 0 {
            self.0.push(int(&args[0]));
            return Outcome::Pass;
        }
        let wrong = if self.0.len() == 3 { self.0.first().copied() } else { self.0.last().copied() };
        holds(self.0.pop() == wrong)
    }
}

/// `get` of the last item gives the first. `requires` an index in the list.
#[derive(Default)]
struct List(Vec<i128>);

impl Machine for List {
    fn start(&mut self) {
        self.0.clear();
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        if operation == 0 {
            self.0.push(int(&args[0]));
            return Outcome::Pass;
        }
        let Some(right) = usize::try_from(int(&args[0])).ok().and_then(|i| self.0.get(i)) else { return Outcome::Skip };
        holds(int(&args[0]) + 1 < self.0.len() as i128 || self.0.first() == Some(right))
    }
}

/// A queue in four slots. A full one that has wrapped writes its last item twice: into its slot and the first.
#[derive(Default)]
struct Ring {
    slots: [i128; 4],
    from: usize,
    len: usize,
    right: Vec<i128>,
}

impl Machine for Ring {
    fn start(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        if operation == 0 {
            if self.len == 4 {
                return Outcome::Skip;
            }
            let n = int(&args[0]);
            self.slots[(self.from + self.len) % 4] = n;
            self.len += 1;
            if self.len == 4 && self.from > 0 {
                self.slots[self.from] = n;
            }
            self.right.push(n);
            return Outcome::Pass;
        }
        if self.len == 0 {
            return Outcome::Skip;
        }
        let taken = self.slots[self.from];
        self.from = (self.from + 1) % 4;
        self.len -= 1;
        holds(taken == self.right.remove(0))
    }
}

/// Eight slots and linear probing. `remove` empties the slot, so a key that was pushed past it isn't found.
#[derive(Default)]
struct Set {
    slots: [Option<i128>; 8],
    right: Vec<i128>,
}

impl Set {
    /// The key's slot, or the free one where the search for it ends.
    fn find(&self, key: i128) -> usize {
        let first = usize::try_from(key).unwrap() % 8;
        (0..8).map(|i| (first + i) % 8).find(|at| self.slots[*at].is_none_or(|k| k == key)).unwrap()
    }
}

impl Machine for Set {
    fn start(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, operation: usize, args: &[Value]) -> Outcome {
        let key = int(&args[0]);
        let at = self.find(key);
        match operation {
            0 if self.right.contains(&key) || self.right.len() == 7 => return Outcome::Skip,
            0 => {
                self.slots[at] = Some(key);
                self.right.push(key);
            }
            // Not a key the bug has hidden: the slot it left would never be freed.
            1 if self.slots[at].is_none() => return Outcome::Skip,
            1 => {
                self.slots[at] = None;
                self.right.retain(|k| *k != key);
            }
            _ => return holds(self.slots[at].is_some() == self.right.contains(&key)),
        }
        Outcome::Pass
    }
}

struct Measured {
    name: &'static str,
    found: u32,
    simplest: u32,
    /// How often shrinking ran the test, sorted.
    runs: Vec<u32>,
    /// The cases it shrank to that aren't the simplest, and how often.
    others: BTreeMap<String, u32>,
}

fn measure(seeds: u32, planted: Vec<Planted>) -> Vec<Measured> {
    planted
        .into_iter()
        .map(|mut p| {
            let mut m = Measured { name: p.name, found: 0, simplest: 0, runs: Vec::new(), others: BTreeMap::new() };
            for seed in 0..seeds {
                let config = Config { seed: u64::from(seed), ..Config::default() };
                let report = check(&mut *p.test, &Saved::new(p.name), &config, &|| Duration::ZERO);
                let Verdict::Failed(found) = report.verdict else { continue };
                m.found += 1;
                m.runs.push(found.shrink_runs);
                if found.case == p.simplest {
                    m.simplest += 1;
                } else {
                    *m.others.entry(found.case).or_default() += 1;
                }
            }
            m.runs.sort_unstable();
            m
        })
        .collect()
}

fn table(seeds: u32, measured: &[Measured]) -> String {
    let mut out =
        format!("| Planted bug | Found, of {seeds} | Shrunk to the simplest | Runs to shrink: median | most |\n|---|---|---|---|---|\n");
    for m in measured {
        let (median, most) = (m.runs.get(m.runs.len() / 2).unwrap_or(&0), m.runs.last().unwrap_or(&0));
        out += &format!("| {} | {} | {} | {median} | {most} |\n", m.name, m.found, m.simplest);
    }
    for m in measured {
        let mut others: Vec<_> = m.others.iter().collect();
        others.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        for (case, n) in others.into_iter().take(4) {
            out += &format!("{}: {n} times {case}\n", m.name);
        }
    }
    out
}

/// The table in docs/testing.md, for fewer seeds.
#[test]
fn planted_bugs_are_found_and_shrunk_to_the_simplest_case() {
    let measured = measure(50, planted());
    for m in &measured {
        assert!(m.found >= 48 && m.simplest == m.found, "{}\n{}", m.name, table(50, &measured));
        assert!(m.runs.iter().all(|runs| *runs < 2_000), "{}", table(50, &measured));
    }
}

#[test]
fn unseen_bugs_are_found_and_shrinking_them_ends_by_itself() {
    let measured = measure(50, unseen());
    for m in &measured {
        assert!(m.found == 50 && m.runs.iter().all(|runs| *runs < 5_000), "{}", table(50, &measured));
        // Once, lowering one of two close numbers at a time took all the runs there were.
        assert!(m.name != "close but not equal" || m.simplest == 50, "{}", table(50, &measured));
    }
}

/// The table in docs/testing.md.
#[test]
#[ignore = "a measurement: cargo test --release planted_table -- --ignored --nocapture"]
fn planted_table() {
    for planted in [planted(), unseen()] {
        println!("{}", table(1_000, &measure(1_000, planted)));
    }
}
