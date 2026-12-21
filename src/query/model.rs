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
    /// A query of its own panicked: it lets go of its claims, outermost first, and is no more.
    panicking: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Waiter {
    thread: usize,
    on: usize,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct World {
    states: Vec<State>,
    /// Each query's result, once it has one: the cycle it is part of, or 0.
    memos: Vec<Option<Set>>,
    lock: Option<usize>,
    waiters: Vec<Waiter>,
    threads: Vec<Thread>,
    /// How many queries may still panic.
    panics: usize,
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
    /// Say that someone waits only before the first sleep, not again after a wake-up.
    MarkOnce,
    /// Don't look whether a memo that is a cycle names this thread's queries.
    NotToldByMemo,
}

struct Program {
    /// What each query reads, in order.
    reads: &'static [&'static [usize]],
    /// What each thread asks for, in order.
    asks: &'static [&'static [usize]],
}

impl Program {
    fn start(&self, panics: usize) -> World {
        let thread = Thread { step: Step::Go, stack: Vec::new(), asked: 0, woken: false, panicking: false };
        World {
            states: vec![State::Stale; self.reads.len()],
            memos: vec![None; self.reads.len()],
            lock: None,
            waiters: Vec::new(),
            threads: vec![thread; self.asks.len()],
            panics,
        }
    }

    /// One step of thread `t`; `None` when it can't take one, because it is done, asleep or needs the lock.
    fn step(&self, bug: Bug, world: &World, t: usize) -> Option<Result<World, String>> {
        let mut w = world.clone();
        let me = &mut w.threads[t];
        let next = match me.step.clone() {
            Step::Go if me.panicking => {
                if me.stack.is_empty() {
                    return None;
                }
                let q = me.stack.remove(0).query;
                release(bug, &mut w.states[q], State::Stale)
            }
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
                State::Checked => match w.memos[q] {
                    None => return Some(Err(format!("query {q} has no memo"))),
                    Some(cycle) => {
                        if cycle != 0 && bug != Bug::NotToldByMemo {
                            join(me, cycle);
                        }
                        Step::Go
                    }
                },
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
                release(bug, &mut w.states[q], State::Checked)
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
                if let State::Claimed { waited, .. } = &mut w.states[q] {
                    *waited |= !matches!(bug, Bug::NoMark | Bug::MarkOnce);
                    Step::Sleep(q)
                } else {
                    w.waiters.retain(|x| x.thread != t);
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
            w.waiters.push(Waiter { thread: t, on });
            Step::Check(on)
        };
        let State::Claimed { by, .. } = w.states[next] else { return sleep(w) };
        let theirs = &w.threads[by].stack;
        let from = theirs.iter().position(|f| f.query == next).unwrap_or(theirs.len());
        let path = theirs[from..].iter().fold(path, |p, f| p | 1 << f.query);
        if by != t {
            return match w.waiters.iter().find(|x| x.thread == by) {
                Some(x) if bug != Bug::OwnCyclesOnly => Step::Follow { on, next: x.on, path },
                _ => sleep(w),
            };
        }
        join(&mut w.threads[t], path);
        w.lock = None;
        Step::Go
    }

    /// `world` with thread `t`'s innermost query panicking, if it runs one.
    fn panic(world: &World, t: usize) -> Option<World> {
        let me = &world.threads[t];
        let running = me.step == Step::Go && !me.panicking && !me.stack.is_empty();
        let panics = world.panics.checked_sub(1).filter(|_| running)?;
        let mut w = World { panics, ..world.clone() };
        w.threads[t].panicking = true;
        Some(w)
    }

    /// Tries every order, with up to `panics` queries panicking at any point. At every end the results must be
    /// `want`, but a query whose asker panicked may have none. How many states there are.
    fn explore(&self, bug: Bug, want: &[Set], panics: usize) -> Result<usize, String> {
        let start = self.start(panics);
        let mut seen = HashSet::from([start.clone()]);
        let mut todo = vec![start];
        while let Some(world) = todo.pop() {
            let mut moved = false;
            for t in 0..world.threads.len() {
                let step = self.step(bug, &world, t);
                moved |= step.is_some();
                for next in step.into_iter().chain(Self::panic(&world, t).map(Ok)) {
                    let next = next?;
                    if seen.insert(next.clone()) {
                        todo.push(next);
                    }
                }
            }
            if moved {
                continue;
            }
            let done = |(t, asks): (&Thread, &&[usize])| t.step == Step::Go && t.stack.is_empty() && (t.panicking || t.asked == asks.len());
            if !world.threads.iter().zip(self.asks).all(done) || !world.waiters.is_empty() {
                return Err(format!("nobody can go on: {world:?}"));
            }
            let nobody_panicked = world.panics == panics;
            let right = |(memo, want): (&Option<Set>, &Set)| memo.map_or(!nobody_panicked, |m| m == *want);
            if !world.memos.iter().zip(want).all(right) {
                return Err(format!("the results are not {want:?}: {world:?}"));
            }
        }
        Ok(seen.len())
    }
}

/// `Cx::release`: what a thread does next.
fn release(bug: Bug, state: &mut State, to: State) -> Step {
    let waited = matches!(state, State::Claimed { waited: true, .. });
    *state = to;
    match bug {
        _ if !waited => Step::Go,
        Bug::WakeWithoutLock => Step::Wake,
        _ => Step::LockToWake,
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
        for panics in [0, 1] {
            let states = program.explore(Bug::None, want, panics).unwrap_or_else(|e| panic!("program {i}, {panics} panics: {e}"));
            assert!(states > 50, "program {i} has only {states} states");
        }
    }
}

#[test]
fn the_checker_finds_each_mistake() {
    let found = |bug, panics| PROGRAMS.iter().any(|(p, want)| p.explore(bug, want, panics).is_err());
    for bug in [Bug::ClaimBlindly, Bug::NoMark, Bug::WakeWithoutLock, Bug::OwnCyclesOnly, Bug::NotToldByMemo] {
        assert!(found(bug, 0), "{bug:?}");
    }
    // This one needs a panic.
    assert!(!found(Bug::MarkOnce, 0) && found(Bug::MarkOnce, 1));
}
