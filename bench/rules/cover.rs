//! A prototype of the check that a `when` covers every case: one walk that finds the missing cases and the arms never reached.
//! A step is a row looked at. It is compared with trying every value, then timed. For docs/cases.md.
//!
//! rustc -O -o /tmp/cover bench/rules/cover.rs && /tmp/cover
use std::time::Instant;
#[derive(Clone, Debug)]
enum Ty {
    Enum(Vec<Vec<usize>>),
    Num(i64, i64),
} // cases -> part types; inclusive range
#[derive(Clone, Debug)]
enum P {
    Any,
    Case(usize, Vec<P>),
    Num(i64, i64),
}
#[derive(Clone, Debug)]
enum V {
    Case(usize, Vec<V>),
    Num(i64),
}
struct Cx<'a> {
    tys: &'a [Ty],
    guard: &'a [bool],
    reached: Vec<bool>,
    missing: usize,
    steps: u64,
    limit: u64,
}
static ANY: P = P::Any;
impl<'a> Cx<'a> {
    // rows: (arm, columns as a stack, the next column last)
    fn walk(&mut self, rows: Vec<(usize, Vec<&'a P>)>, mut tys: Vec<usize>) -> Result<(), ()> {
        let mut rows = rows;
        self.steps += rows.len() as u64 + 1;
        if self.steps > self.limit {
            return Err(());
        }
        loop {
            // columns that no row looks at
            let Some(&t) = tys.last() else {
                for (a, _) in &rows {
                    self.reached[*a] = true;
                    if !self.guard[*a] {
                        return Ok(());
                    }
                }
                self.missing += 1;
                return Ok(());
            };
            if rows.is_empty() {
                self.missing += 1;
                return Ok(());
            }
            // the first arm takes everything: nothing after it is reached here
            if !self.guard[rows[0].0] && rows[0].1.iter().all(|p| matches!(p, P::Any)) {
                self.reached[rows[0].0] = true;
                return Ok(());
            }
            if rows.iter().all(|r| matches!(r.1.last(), Some(P::Any))) {
                tys.pop();
                for r in &mut rows {
                    r.1.pop();
                }
                continue;
            }
            tys.pop();
            match &self.tys[t] {
                Ty::Enum(cases) => {
                    let mut by: Vec<Vec<(usize, Vec<&'a P>)>> = vec![vec![]; cases.len()];
                    let mut named = vec![false; cases.len()];
                    for (_, c) in &rows {
                        if let Some(P::Case(k, _)) = c.last() {
                            named[*k] = true
                        }
                    }
                    let mut rest = vec![];
                    for (a, mut c) in rows {
                        match c.pop().unwrap() {
                            P::Case(k, ps) => {
                                self.steps += 1;
                                c.extend(ps.iter().rev());
                                by[*k].push((a, c))
                            }
                            _ => {
                                for k in 0..cases.len() {
                                    if named[k] {
                                        self.steps += 1;
                                        let mut d = c.clone();
                                        d.extend(std::iter::repeat(&ANY).take(cases[k].len()));
                                        by[k].push((a, d))
                                    }
                                }
                                rest.push((a, c))
                            }
                        }
                    }
                    if self.steps > self.limit {
                        return Err(());
                    }
                    let all = named.iter().all(|x| *x);
                    for (k, r) in by.into_iter().enumerate() {
                        if named[k] {
                            let mut t2 = tys.clone();
                            t2.extend(cases[k].iter().rev());
                            self.walk(r, t2)?;
                        }
                    }
                    if !all {
                        self.walk(rest, tys)?;
                    }
                    return Ok(());
                }
                &Ty::Num(lo, hi) => {
                    let mut cuts = vec![lo];
                    for (_, c) in &rows {
                        if let Some(&&P::Num(a, b)) = c.last() {
                            cuts.push(a);
                            if b < hi {
                                cuts.push(b + 1)
                            }
                        }
                    }
                    cuts.sort_unstable();
                    cuts.dedup();
                    // rows are found per piece; literals only meet their own piece
                    let mut by: Vec<Vec<(usize, Vec<&'a P>)>> = vec![vec![]; cuts.len()];
                    for (a, mut c) in rows {
                        let (l, h) = match c.pop().unwrap() {
                            &P::Num(l, h) => (l, h),
                            _ => (lo, hi),
                        };
                        let mut i = cuts.partition_point(|x| *x < l);
                        while i < cuts.len() && cuts[i] <= h {
                            self.steps += 1;
                            by[i].push((a, c.clone()));
                            i += 1
                        }
                        if self.steps > self.limit {
                            return Err(());
                        }
                    }
                    for r in by {
                        self.walk(r, tys.clone())?;
                    }
                    return Ok(());
                }
            }
        }
    }
}
fn check<'a>(tys: &'a [Ty], t: usize, arms: &'a [P], guard: &'a [bool], limit: u64) -> (Result<(), ()>, Vec<bool>, usize, u64) {
    let mut c = Cx { tys, guard, reached: vec![false; arms.len()], missing: 0, steps: 0, limit };
    let r = c.walk(arms.iter().enumerate().map(|(i, p)| (i, vec![p])).collect(), vec![t]);
    (r, c.reached, c.missing, c.steps)
}
fn vals(tys: &[Ty], t: usize) -> Vec<V> {
    match &tys[t] {
        &Ty::Num(a, b) => (a..=b).map(V::Num).collect(),
        Ty::Enum(cs) => {
            let mut o = vec![];
            for (k, ps) in cs.iter().enumerate() {
                let mut acc = vec![vec![]];
                for &p in ps {
                    let vs = vals(tys, p);
                    acc = acc
                        .into_iter()
                        .flat_map(|a: Vec<V>| {
                            vs.iter().map(move |v| {
                                let mut b = a.clone();
                                b.push(v.clone());
                                b
                            })
                        })
                        .collect();
                }
                o.extend(acc.into_iter().map(|a| V::Case(k, a)));
            }
            o
        }
    }
}
fn hit(p: &P, v: &V) -> bool {
    match (p, v) {
        (P::Any, _) => true,
        (P::Case(k, a), V::Case(j, b)) => k == j && a.iter().zip(b).all(|(p, v)| hit(p, v)),
        (&P::Num(a, b), &V::Num(x)) => a <= x && x <= b,
        _ => unreachable!(),
    }
}
struct R(u64);
impl R {
    fn n(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}
fn rp(tys: &[Ty], t: usize, r: &mut R) -> P {
    if r.n(3) == 0 {
        return P::Any;
    }
    match &tys[t] {
        &Ty::Num(a, b) => {
            let l = a + r.n((b - a + 1) as u64) as i64;
            P::Num(l, l + r.n((b - l + 1) as u64) as i64)
        }
        Ty::Enum(c) => {
            let k = r.n(c.len() as u64) as usize;
            P::Case(k, c[k].iter().map(|&t| rp(tys, t, r)).collect())
        }
    }
}
fn time(n: &str, tys: &[Ty], t: usize, arms: &[P], guard: &[bool]) {
    let mut b = f64::MAX;
    let mut o = None;
    for _ in 0..50 {
        let s = Instant::now();
        let x = check(tys, t, arms, guard, 1_000_000);
        b = b.min(s.elapsed().as_secs_f64());
        o = Some(x)
    }
    let o = o.unwrap();
    println!(
        "{n:44} {:9.1} us  {:8} steps  missing {} unreached {} {}",
        b * 1e6,
        o.3,
        o.2,
        o.1.iter().filter(|x| !**x).count(),
        if o.0.is_err() { "LIMIT" } else { "" }
    );
}
fn main() {
    let tys = vec![
        Ty::Enum(vec![vec![], vec![]]),
        Ty::Num(0, 6),
        Ty::Enum(vec![vec![0], vec![], vec![1, 0]]),
        Ty::Enum(vec![vec![2, 0], vec![2], vec![]]),
        Ty::Enum(vec![vec![0, 2, 1]]),
    ];
    let mut r = R(0x9E3779B97F4A7C15);
    let (mut miss, mut un) = (0, 0);
    for i in 0..300_000 {
        let t = [2, 3, 4][i % 3];
        let n = 1 + r.n(7) as usize;
        let arms: Vec<P> = (0..n).map(|_| rp(&tys, t, &mut r)).collect();
        let g: Vec<bool> = (0..n).map(|_| r.n(4) == 0).collect();
        let mut reach = vec![false; n];
        let mut m = false;
        for v in vals(&tys, t) {
            let mut done = false;
            for a in 0..n {
                if hit(&arms[a], &v) {
                    reach[a] = true;
                    if !g[a] {
                        done = true;
                        break;
                    }
                }
            }
            m |= !done
        }
        let o = check(&tys, t, &arms, &g, 1 << 40);
        assert!(o.0.is_ok() && o.1 == reach && (o.2 > 0) == m, "{arms:?} {g:?}");
        miss += m as u32;
        un += reach.iter().any(|x| !x) as u32;
    }
    println!("300000 random whens agree with trying every value: {miss} miss a case, {un} have an arm never reached");
    for n in [10usize, 100, 1000] {
        let tys = vec![Ty::Enum(vec![vec![]; n])];
        let a: Vec<P> = (0..n).map(|k| P::Case(k, vec![])).collect();
        time(&format!("{n} cases, one arm each"), &tys, 0, &a, &vec![false; n]);
    }
    {
        let tys = vec![Ty::Enum(vec![vec![1, 1]; 100]), Ty::Num(i64::MIN, i64::MAX)];
        let mut a = vec![];
        let mut g = vec![];
        for k in 0..100 {
            a.push(P::Case(k, vec![P::Any, P::Any]));
            g.push(true);
            a.push(P::Case(k, vec![P::Any, P::Any]));
            g.push(false)
        }
        time("100 cases with 2 parts, each with a guard too", &tys, 0, &a, &g);
    }
    {
        let n = 100;
        let tys = vec![Ty::Enum(vec![vec![]; n]), Ty::Enum(vec![vec![0, 0]])];
        let mut a: Vec<P> = (0..n).map(|k| P::Case(0, vec![P::Case(k, vec![]), P::Case(k, vec![])])).collect();
        a.push(P::Any);
        time("a pair of 100-case values, the equal ones", &tys, 1, &a, &vec![false; n + 1]);
    }
    {
        let tys = vec![Ty::Num(i64::MIN, i64::MAX)];
        let mut a: Vec<P> = (0..1000).map(|k| P::Num(k * 3, k * 3)).collect();
        a.push(P::Any);
        time("1000 numbers and else", &tys, 0, &a, &vec![false; 1001]);
    }
    for n in [8usize, 12, 16, 20] {
        let tys = vec![Ty::Enum(vec![vec![], vec![]]), Ty::Enum(vec![vec![0; 2 * n]])];
        let mut a = vec![];
        for i in 0..n {
            for v in 0..2 {
                let mut p = vec![P::Any; 2 * n];
                p[i] = P::Case(v, vec![]);
                p[n + i] = P::Case(v, vec![]);
                a.push(P::Case(0, p))
            }
        }
        a.push(P::Any);
        let l = a.len();
        time(&format!("worst: {} bools compared in pairs", 2 * n), &tys, 1, &a, &vec![false; l]);
    }
}
