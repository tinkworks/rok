//! A model of how threads share queries (engine.rs: `State`, `Cx::fresh`, `release`, `wait` and
//! `find_cycle`), and a checker that tries every order of its steps. Tests with real threads see a few
//! orders; this sees all of them for a few threads and queries, so a wake-up that can get lost or a cycle that
//! nobody finds is found here. A step is what one thread does between two looks at what others write.

use std::collections::HashSet;

/// Bits of queries, as a cycle's members.
type Set = u8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum State {
    Stale,
    Claimed { by: usize, waited: bool },
    Checked,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Frame {
    query: usize,
    /// How many of its reads are done.
    read: usize,
    cycle: Option<Set>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Step {
    /// Between queries: go on with the innermost one, or with the next thing to ask for.
    Go,
    /// `State::checked_at`.
    Look(usize),
    /// `State::claim`, having seen it stale.
    Claim(usize),
    /// Put the result in the memo.
    Publish,
    /// `State::release`.
    Release,
    /// `release`, when someone waits: take the lock and let it go, then wake everyone.
    LockToWake,
    Wake,
    /// `wait`: take the lock, `State::wait_for`, `find_cycle` a query at a time, then sleep until told.
    Lock(usize),
    Mark(usize),
    Follow {
        on: usize,
        next: usize,
        path: Set,
    },
    Check(usize),
    Sleep(usize),
    Asleep(usize),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Thread {
    step: Step,
    stack: Vec<Frame>,
    asked: usize,
    woken: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Waiter {
    thread: usize,
    on: usize,
    cycle: Option<Set>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct World {
    states: Vec<State>,
    /// Each query's result, once it has one: the cycle it is part of, or 0.
    memos: Vec<Option<Set>>,
    lock: Option<usize>,
    waiters: Vec<Waiter>,
    threads: Vec<Thread>,
}

/// Mistakes the engine could make; the checker must find each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bug {
    None,
    /// Claim a query without comparing it with what was seen.
    ClaimBlindly,
    /// Don't say that someone waits.
    NoMark,
    /// Wake the waiters without taking the lock first.
    WakeWithoutLock,
    /// Find a cycle only when this thread has all of it.
    OwnCyclesOnly,
    /// Don't tell the other threads in a cycle.
    TellNobody,
}

struct Program {
    /// What each query reads, in order.
    reads: &'static [&'static [usize]],
    /// What each thread asks for, in order.
    asks: &'static [&'static [usize]],
}

impl Program {
    fn start(&self) -> World {
        let thread = Thread { step: Step::Go, stack: Vec::new(), asked: 0, woken: false };
        World {
            states: vec![State::Stale; self.reads.len()],
            memos: vec![None; self.reads.len()],
            lock: None,
            waiters: Vec::new(),
            threads: vec![thread; self.asks.len()],
        }
    }

    /// One step of thread `t`; `None` when it can't take one, because it is done, asleep or needs the lock.
    fn step(&self, bug: Bug, world: &World, t: usize) -> Option<Result<World, String>> {
        let mut w = world.clone();
        let me = &mut w.threads[t];
        let next = match me.step.clone() {
            Step::Go => match me.stack.last_mut() {
                None => {
                    let ask = *self.asks[t].get(me.asked)?;
                    me.asked += 1;
                    Step::Look(ask)
                }
                Some(f) if f.cycle.is_some() => Step::Publish,
                Some(f) => match self.reads[f.query].get(f.read) {
                    None => Step::Publish,
                    Some(&q) => {
                        f.read += 1;
                        Step::Look(q)
                    }
                },
            },
            Step::Look(q) => match w.states[q] {
                State::Checked if w.memos[q].is_none() => return Some(Err(format!("query {q} has no memo"))),
                State::Checked => Step::Go,
                State::Stale => Step::Claim(q),
                State::Claimed { .. } => Step::Lock(q),
            },
            Step::Claim(q) if w.states[q] == State::Stale || bug == Bug::ClaimBlindly => {
                w.states[q] = State::Claimed { by: t, waited: false };
                me.stack.push(Frame { query: q, read: 0, cycle: None });
                Step::Go
            }
            Step::Claim(q) => Step::Look(q),
            Step::Publish => {
                let f = me.stack.last()?;
                if w.memos[f.query].replace(f.cycle.unwrap_or(0)).is_some() {
                    return Some(Err(format!("query {} ran twice", f.query)));
                }
                Step::Release
            }
            Step::Release => {
                let q = me.stack.pop()?.query;
                let waited = matches!(w.states[q], State::Claimed { waited: true, .. });
                w.states[q] = State::Checked;
                match (waited, bug) {
                    (false, _) => Step::Go,
                    (true, Bug::WakeWithoutLock) => Step::Wake,
                    (true, _) => Step::LockToWake,
                }
            }
            Step::LockToWake if w.lock.is_none() => Step::Wake,
            Step::Wake => {
                w.threads.iter_mut().for_each(|t| t.woken = true);
                Step::Go
            }
            Step::Lock(q) if w.lock.is_none() => {
                w.lock = Some(t);
                Step::Mark(q)
            }
            Step::Mark(q) => {
                if let State::Claimed { waited, .. } = &mut w.states[q] {
                    *waited = bug != Bug::NoMark;
                    Step::Follow { on: q, next: q, path: 0 }
                } else {
                    w.lock = None;
                    Step::Look(q)
                }
            }
            Step::Follow { on, next, path } => Self::follow(bug, &mut w, t, on, next, path),
            Step::Check(q) => {
                let i = w.waiters.iter().position(|x| x.thread == t)?;
                let claimed = matches!(w.states[q], State::Claimed { .. });
                if let Some(cycle) = w.waiters[i].cycle {
                    w.waiters.remove(i);
                    w.lock = None;
                    join(me, cycle);
                    Step::Go
                } else if claimed {
                    Step::Sleep(q)
                } else {
                    w.waiters.remove(i);
                    w.lock = None;
                    Step::Look(q)
                }
            }
            Step::Sleep(q) => {
                w.lock = None;
                // Only a wake-up after this counts.
                me.woken = false;
                Step::Asleep(q)
            }
            Step::Asleep(q) if me.woken && w.lock.is_none() => {
                w.lock = Some(t);
                Step::Check(q)
            }
            Step::LockToWake | Step::Lock(_) | Step::Asleep(_) => return None,
        };
        w.threads[t].step = next;
        Some(Ok(w))
    }

    fn follow(bug: Bug, w: &mut World, t: usize, on: usize, next: usize, path: Set) -> Step {
        let sleep = |w: &mut World| {
            w.waiters.push(Waiter { thread: t, on, cycle: None });
            Step::Check(on)
        };
        let State::Claimed { by, .. } = w.states[next] else { return sleep(w) };
        let theirs = &w.threads[by].stack;
        let from = theirs.iter().position(|f| f.query == next).unwrap_or(theirs.len());
        let path = theirs[from..].iter().fold(path, |p, f| p | 1 << f.query);
        if by != t {
            return match w.waiters.iter().find(|x| x.thread == by && x.cycle.is_none()) {
                Some(x) if bug != Bug::OwnCyclesOnly => Step::Follow { on, next: x.on, path },
                _ => sleep(w),
            };
        }
        if bug != Bug::TellNobody {
            for x in &mut w.waiters {
                if w.threads[x.thread].stack.last().is_some_and(|f| path & 1 << f.query != 0) {
                    x.cycle = Some(path);
                }
            }
        }
        join(&mut w.threads[t], path);
        w.lock = None;
        Step::Wake
    }

    /// Tries every order. The results, which must be the same at every end, and how many states there are.
    fn explore(&self, bug: Bug) -> Result<(Vec<Set>, usize), String> {
        let start = self.start();
        let mut seen = HashSet::from([start.clone()]);
        let mut todo = vec![start];
        let mut end: Option<Vec<_>> = None;
        while let Some(world) = todo.pop() {
            let mut moved = false;
            for t in 0..world.threads.len() {
                if let Some(next) = self.step(bug, &world, t) {
                    moved = true;
                    let next = next?;
                    if seen.insert(next.clone()) {
                        todo.push(next);
                    }
                }
            }
            if moved {
                continue;
            }
            let done = |(t, asks): (&Thread, &&[usize])| t.step == Step::Go && t.stack.is_empty() && t.asked == asks.len();
            if !world.threads.iter().zip(self.asks).all(done) || !world.waiters.is_empty() {
                return Err(format!("nobody can go on: {world:?}"));
            }
            let memos: Vec<_> = world.memos.iter().map(|m| m.ok_or("a query was never run")).collect::<Result<_, _>>()?;
            if end.get_or_insert_with(|| memos.clone()) != &memos {
                return Err(format!("two results: {end:?} and {memos:?}"));
            }
        }
        Ok((end.ok_or("no end")?, seen.len()))
    }
}

/// `Cx::join`: tells a thread's queries in the cycle.
fn join(thread: &mut Thread, cycle: Set) {
    for f in thread.stack.iter_mut().filter(|f| cycle & 1 << f.query != 0) {
        f.cycle = Some(cycle);
    }
}

/// Each with its results, which the order of the threads can't change.
const PROGRAMS: &[(Program, &[Set])] = &[
    // Two and three threads that want one query, which reads another.
    (Program { reads: &[&[1], &[]], asks: &[&[0], &[1, 0]] }, &[0, 0]),
    (Program { reads: &[&[1], &[]], asks: &[&[0], &[1], &[0]] }, &[0, 0]),
    // Rings, entered everywhere at once.
    (Program { reads: &[&[1], &[0]], asks: &[&[0], &[1]] }, &[0b11, 0b11]),
    (Program { reads: &[&[1], &[2], &[0]], asks: &[&[0], &[1], &[2]] }, &[0b111, 0b111, 0b111]),
    // A query that reads itself, and one that reads that.
    (Program { reads: &[&[0], &[0]], asks: &[&[0], &[1], &[1]] }, &[0b1, 0]),
    // A ring read from outside, by a query that goes on and one that a member would have read next.
    (Program { reads: &[&[1, 2], &[0], &[0]], asks: &[&[2], &[1], &[0]] }, &[0b11, 0b11, 0]),
    // Two rings through one query: it stops at the first.
    (Program { reads: &[&[1, 2], &[0], &[0], &[2]], asks: &[&[1], &[3], &[2]] }, &[0b11, 0b11, 0, 0]),
];

#[test]
fn every_order_of_steps_ends_with_the_same_results() {
    for (i, (program, want)) in PROGRAMS.iter().enumerate() {
        let (results, states) = program.explore(Bug::None).unwrap_or_else(|e| panic!("program {i}: {e}"));
        assert_eq!(results, *want, "program {i}");
        assert!(states > 50, "program {i} has only {states} states");
    }
}

#[test]
fn the_checker_finds_each_mistake() {
    for bug in [Bug::ClaimBlindly, Bug::NoMark, Bug::WakeWithoutLock, Bug::OwnCyclesOnly, Bug::TellNobody] {
        assert!(PROGRAMS.iter().any(|(p, _)| p.explore(bug).is_err()), "{bug:?}");
    }
}
