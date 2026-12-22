//! The debugger through its public functions, on real machine code in a fake process (docs/debug.md).

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, PipeReader, PipeWriter, Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

mod debugger;
#[expect(dead_code, reason = "written for the linker's tests, which run programs with it")]
mod emulator;
#[expect(dead_code, reason = "written for the linker's tests, which use the rest")]
mod program;

use debugger::process::{FIRST, Fake};
use debugger::reference::{Found, Reference, Shown};
use debugger::schema::Schema;
use debugger::source::{FAIL, Function, Linked};
use program::{Program, Rng, function_name};
use rok::artifact::{ArtifactId, Artifacts, Origin};
use rok::cli::json::{self, Json};
use rok::codegen::arm64::runtime;
use rok::codegen::quick::Quick;
use rok::debug::{
    Action, Connect, Controller, Definition, Event, Exit, File, Launch, Output, Process as _, Program as Map, Reason, ServeError, Started,
    ThreadId, run,
};
use rok::link::{Image, Options};
use rok::mir::Code as _;
use rok::query::{Db, DefId};
use rok::target::Target;

const SLIDE: u64 = 0x2_c000;

/// Runs a program to its end: how, and in how many instructions. `None` if it takes longer than a test should.
fn length(linked: &Linked) -> Option<(Exit, u64)> {
    let mut r = Reference::new(linked, 0);
    r.start(Action::Continue);
    loop {
        match r.finish(Some(20_000)) {
            Found::Exited(exit) => return Some((exit, r.fake.executed(0))),
            Found::Limit => return None,
            _ => {}
        }
    }
}

/// A random program that ends soon, but not at once.
fn random(rng: &mut Rng) -> (Linked, Exit, u64) {
    loop {
        let (count, rich) = (2 + rng.below(25), rng.below(11));
        let linked = Linked::random(rng, count, rich);
        if let Some((exit, length)) = length(&linked).filter(|(_, length)| *length > 150) {
            return (linked, exit, length);
        }
    }
}

/// The controller's stack as the reference has it. What the controller can't know, it takes from `expected`.
fn shown(c: &mut Controller<Fake>, linked: &Linked, expected: &[Shown]) -> Vec<Shown> {
    let stack = c.stack(FIRST, 10_000).unwrap();
    assert!(stack.complete);
    let mut lost = false;
    let frames = stack.frames.iter().zip(expected).map(|(f, e)| {
        let name = f.function.as_deref();
        // Below code nobody knows, what it saved isn't known either.
        let known = |now: Option<u64>, e: u64| now.unwrap_or_else(|| if lost { e } else { panic!("a register is missing: {f:x?}") });
        let mut kept = e.kept;
        for (kept, now) in kept.iter_mut().zip(&f.registers.x[19..]) {
            *kept = known(*now, *kept);
        }
        let sp = f.registers.sp.unwrap_or(e.sp);
        lost |= name.is_none();
        Shown {
            function: name.map(|name| linked.functions.iter().position(|f| f.name == name).unwrap()),
            line: f.place.map(|p| (p.line.file, p.line.line)),
            kept,
            sp,
        }
    });
    let frames: Vec<Shown> = frames.collect();
    assert_eq!(stack.frames.len(), expected.len());
    frames
}

/// Random breakpoints on random lines, checked against every instruction's line.
fn set_breakpoints(rng: &mut Rng, linked: &Linked, c: &mut Controller<Fake>, r: &mut [Reference<'_>], all: &mut BTreeMap<usize, Vec<u64>>) {
    let file = rng.below(2);
    let count = u32::try_from(linked.files[file].text.matches('\n').count()).unwrap() + 3;
    let lines: Vec<u32> = (0..rng.below(7)).map(|_| u32::try_from(rng.below(count as usize)).unwrap()).collect();
    let resolved = c.set_breakpoints(file, &lines).unwrap();
    let mut addresses = Vec::new();
    for (line, resolved) in lines.iter().zip(&resolved) {
        let expected = linked.addresses((file, *line));
        let at = resolved.line.map(|l| (l.file, l.line));
        assert_eq!(at, expected.as_ref().map(|(at, _)| *at), "line {line} of file {file}");
        addresses.extend(expected.into_iter().flat_map(|(_, all)| all));
    }
    all.insert(file, addresses);
    for r in r {
        r.breakpoints = all.values().flatten().copied().collect();
    }
}

fn found(event: &Event) -> Found {
    match event {
        Event::Stopped(_, Reason::Step) => Found::Step,
        Event::Stopped(_, Reason::Breakpoint(_)) => Found::Breakpoint,
        Event::Stopped(_, Reason::Trap) => Found::Trap,
        Event::Stopped(_, Reason::Fault(why)) => panic!("{why}"),
        Event::Paused => Found::Limit,
        Event::Exited(exit) => Found::Exited(*exit),
    }
}

/// How many seeds the model tests take. `ROK_DEBUG_SEEDS=200 cargo t --test debug model` looks further.
fn seeds() -> u64 {
    std::env::var("ROK_DEBUG_SEEDS").map_or(4, |n| n.parse().unwrap())
}

#[test]
fn model_every_action_stops_where_a_plain_single_step_run_says() {
    let mut seen = BTreeMap::new();
    let seeds: Vec<u64> = (1..=seeds()).collect();
    let found = std::thread::scope(|s| {
        let each = |seeds: Vec<u64>| s.spawn(move || seeds.into_iter().map(stops_as_the_reference_says).collect::<Vec<_>>());
        let threads: Vec<_> = (0..4).map(|i| each(seeds.iter().copied().skip(i).step_by(4).collect())).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    for (name, n) in found.into_iter().flatten() {
        *seen.entry(name).or_insert(0) += n;
    }
    println!("{seen:?}");
    for action in ["Over", "In", "Out", "Continue"] {
        for end in ["Breakpoint", "Trap", "Exited", "Limit", "Step"] {
            let name = format!("{action} {end}");
            assert!(name == "Continue Step" || seen.get(&name).is_some_and(|n| *n > 0), "{name}: {seen:?}");
        }
    }
}

/// Counts how each action ended.
fn stops_as_the_reference_says(seed: u64) -> BTreeMap<String, usize> {
    let mut rng = Rng(seed);
    let mut ends: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..250 {
        let (linked, _, length) = random(&mut rng);
        let slide = if rng.below(2) == 0 { 0 } else { SLIDE };
        let mut c = Controller::new(Fake::new(&linked.image, slide, 1, |_| {}), linked.map());
        let mut r = Reference::new(&linked, slide);
        let mut breakpoints = BTreeMap::new();
        let breaks = rng.below(3) > 0;
        'run: for _ in 0..60 {
            if breaks && rng.below(6) == 0 {
                set_breakpoints(&mut rng, &linked, &mut c, std::slice::from_mut(&mut r), &mut breakpoints);
            }
            let action = match rng.below(12) {
                0 => Action::Continue,
                1 => Action::Out,
                2..=6 => Action::Over,
                _ => Action::In,
            };
            let pauses = rng.below(3) == 0;
            if pauses {
                let after = if rng.below(2) == 0 { rng.below(20) } else { rng.below(usize::try_from(length).unwrap()) };
                c.process().pause_at = Some(r.fake.executed(0) + after as u64);
            }
            c.start(FIRST, action).unwrap();
            r.start(action);
            loop {
                let event = c.wait().unwrap();
                let limit = (event == Event::Paused).then_some(c.process().executed(0));
                let expected = r.finish(limit);
                if event == Event::Paused {
                    r.ran();
                }
                assert_eq!(found(&event), expected, "{action:?} with seed {seed}");
                *ends.entry(format!("{action:?} {expected:?}").split('(').next().unwrap().to_string()).or_default() += 1;
                match event {
                    Event::Exited(_) => break 'run,
                    // A message came, and the program goes on.
                    Event::Paused if rng.below(2) == 0 => {
                        assert_eq!(c.process().registers(FIRST).unwrap(), r.fake.registers(FIRST).unwrap());
                        if breaks {
                            set_breakpoints(&mut rng, &linked, &mut c, std::slice::from_mut(&mut r), &mut breakpoints);
                        }
                        c.go_on().unwrap();
                    }
                    Event::Paused => {
                        assert_eq!(c.stay().unwrap(), Some(FIRST));
                        break;
                    }
                    Event::Stopped(thread, _) => {
                        assert_eq!(thread, FIRST);
                        break;
                    }
                }
            }
            c.process().pause_at = None;
            assert_eq!(c.process().registers(FIRST).unwrap(), r.fake.registers(FIRST).unwrap());
            let expected = r.stack();
            assert_eq!(shown(&mut c, &linked, &expected), expected);
            let mut set = r.breakpoints.clone();
            set.sort_unstable();
            set.dedup();
            assert_eq!(c.process().planted(), set.len(), "a step leaves nothing behind");
        }
    }
    ends
}

/// Every thread runs the same code, so all of them get to a step's breakpoints, and to the user's. Any may be stepped. Each has
/// a reference of its own, which goes as far as the thread went and must find no stop on the way that nobody told of.
#[test]
fn model_threads_stop_each_for_itself() {
    let (mut steps, mut others) = (0, 0);
    for seed in 1..=seeds() {
        let mut rng = Rng(seed);
        for _ in 0..60 {
            let (linked, exit, _) = random(&mut rng);
            // A panic would end all of them.
            if exit != Exit::Signal(5) {
                let (stepped, other) = threads_stop(&mut rng, &linked);
                steps += stepped;
                others += other;
            }
        }
    }
    assert!(steps > 500 && others > 100, "{steps} steps, {others} ended by another thread");
}

fn threads_stop(rng: &mut Rng, linked: &Linked) -> (usize, usize) {
    let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 3, |_| {}), linked.map());
    let mut refs: Vec<Reference<'_>> = (0..3).map(|_| Reference::new(linked, SLIDE)).collect();
    for r in &mut refs {
        r.start(Action::Continue);
    }
    let mut breakpoints = BTreeMap::new();
    let breaks = rng.below(2) == 0;
    let (mut steps, mut others) = (0, 0);
    let mut shown: Option<usize> = None;
    for _ in 0..60 {
        if breaks && rng.below(6) == 0 {
            set_breakpoints(rng, linked, &mut c, &mut refs, &mut breakpoints);
        }
        let there = c.threads().unwrap();
        let acting = there[rng.below(there.len())];
        let index = |t: ThreadId| usize::try_from(t.0 - FIRST.0).unwrap();
        let action = match rng.below(30) {
            0 => Action::Out,
            1 => Action::Continue,
            2..=15 => Action::Over,
            _ => Action::In,
        };
        if let Some(t) = shown {
            refs[t].start(Action::Continue);
        }
        refs[index(acting)].start(action);
        let runs = c.process().runs;
        c.start(acting, action).unwrap();
        let (stopped, reason) = match c.wait().unwrap() {
            Event::Stopped(t, reason) => (index(t), reason),
            event => {
                assert_eq!(found(&event), refs[0].finish(None));
                break;
            }
        };
        assert_eq!(refs[stopped].finish(None), found(&Event::Stopped(acting, reason)), "{action:?} of {acting:?}, {stopped} stopped");
        for (t, r) in refs.iter_mut().enumerate() {
            let executed = c.process().executed(t);
            if t == stopped {
                assert_eq!(r.fake.executed(0), executed);
            } else {
                assert_eq!(r.finish(Some(executed)), Found::Limit, "thread {t} went past a stop");
                r.forget();
                if c.process().runs > runs {
                    r.ran();
                }
            }
            if let Ok(now) = c.process().registers(ThreadId(FIRST.0 + t as u64)) {
                assert_eq!((now.pc, &now.x[19..29]), (r.pc(), &r.fake.registers(FIRST).unwrap().x[19..29]));
            }
        }
        shown = Some(stopped);
        steps += 1;
        others += usize::from(stopped != index(acting));
    }
    (steps, others)
}

/// `last` calls `f`, which has the lines given, and `main` calls `last`.
fn with(change: impl FnOnce(&mut Function)) -> Linked {
    let mut p = Program::random(&mut Rng(1), 2, 0);
    p.message = "héllo\n".to_string();
    Linked::plain(&p, |functions| {
        let mut f = Function::begin(&functions[0].name);
        change(&mut f);
        functions[0] = f;
        let mut last = Function::begin(&functions[1].name);
        last.call_line("    v = f(v);", &[0xaa13_03e0], &function_name(0), &[0xaa00_03f3]);
        last.end();
        functions[1] = last;
    })
}

fn line(linked: &Linked, text: &str) -> u32 {
    let found = linked.files[0].text.lines().position(|l| l.contains(text)).unwrap();
    u32::try_from(found + 1).unwrap()
}

fn at(c: &mut Controller<Fake>) -> u32 {
    c.stack(FIRST, 1).unwrap().frames[0].place.unwrap().line.line
}

/// `movz x21, #1000`, then `sub x21, x21, #1; cbnz x21` back to it.
const LONG_LOOP: [u32; 3] = [0xd280_7d15, 0xd100_06b5, 0xb5ff_fff5];

#[test]
fn a_step_over_takes_one_stop_however_long_the_line_runs() {
    let linked = with(|f| {
        f.line_of("    for _ in 0..1000 {}", &LONG_LOOP);
        f.end();
    });
    let mut c = Controller::new(Fake::new(&linked.image, 0, 1, |_| {}), linked.map());
    c.set_breakpoints(0, &[line(&linked, "0..1000")]).unwrap();
    c.start(FIRST, Action::Continue).unwrap();
    assert!(matches!(c.wait().unwrap(), Event::Stopped(_, Reason::Breakpoint(_))));
    let (resumed, executed) = (c.process().resumed, c.process().executed(0));
    c.start(FIRST, Action::Over).unwrap();
    assert_eq!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Step));
    assert_eq!(at(&mut c), line(&linked, "0..1000") + 1);
    assert_eq!((c.process().resumed - resumed, c.process().executed(0) - executed), (1, 2001));
}

#[test]
fn a_broken_frame_pointer_cuts_the_stack_short_and_is_an_error_for_a_step_out() {
    let linked = with(Function::end);
    let mut c = Controller::new(Fake::new(&linked.image, 0, 1, |_| {}), linked.map());
    c.start(FIRST, Action::In).unwrap();
    c.wait().unwrap();
    c.process().lose_frame();
    let stack = c.stack(FIRST, 10).unwrap();
    assert_eq!((stack.frames.len(), stack.complete), (1, false));
    assert!(c.start(FIRST, Action::Out).is_err());
}

/// Continues to a breakpoint on the line with this text.
fn stopped_at(linked: &Linked, text: &str) -> Controller<Fake> {
    let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 1, |_| {}), linked.map());
    c.set_breakpoints(0, &[line(linked, text)]).unwrap();
    c.start(FIRST, Action::Continue).unwrap();
    assert!(matches!(c.wait().unwrap(), Event::Stopped(_, Reason::Breakpoint(_))));
    c
}

/// The line that a step stops at.
fn step(c: &mut Controller<Fake>, action: Action) -> u32 {
    c.start(FIRST, action).unwrap();
    assert_eq!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Step));
    at(c)
}

const TIMES_3: [u32; 2] = [0xd280_0069, 0x9b09_7e73];

#[test]
fn regression_a_step_does_not_end_in_a_later_call_from_a_caller_without_source() {
    let mut linked = with(|f| {
        f.return_early();
        f.line_of("    v *= 3;", &TIMES_3);
        f.end();
    });
    linked = linked.changed(|functions| {
        // Calls f(4), whose n is 0, and then f(5).
        let mut last = Function::begin(&function_name(1));
        last.call_line("", &[0xd280_0080], &function_name(0), &[]);
        last.call_line("", &[0xd280_00a0], &function_name(0), &[0xaa00_03f3]);
        last.end();
        last.hidden = true;
        functions[1] = last;
    });
    let mut c = stopped_at(&linked, "if n == 0");
    c.set_breakpoints(0, &[]).unwrap();
    // The call was the last instruction of its line, so it returns to the next one.
    assert_eq!(step(&mut c, Action::Over), line(&linked, "out(r)"));
}

#[test]
fn regression_a_body_that_starts_with_inlined_code_without_source_is_stepped_through() {
    let linked = with(|f| {
        f.marks[1].1 = FAIL.into();
        f.line_of("    v *= 3;", &TIMES_3);
        f.line_of("    v *= 9;", &TIMES_3);
        f.end();
    });
    let mut c = stopped_at(&linked, "v = f(v)");
    assert_eq!(step(&mut c, Action::In), line(&linked, "v *= 3"));
    assert_eq!(step(&mut c, Action::Over), line(&linked, "v *= 9"));
}

#[test]
fn regression_a_step_over_a_failing_check_ends_in_the_panic() {
    for failing in 0..3 {
        let linked = with(|f| {
            let checks: Vec<_> = (0..3)
                .map(|i| {
                    f.line_of("    n = next;", &[0xd280_0014 | u32::from(i != failing) << 5]); // movz x20
                    f.check(&format!("    check{i}(n);"))
                })
                .collect();
            f.end();
            f.failures(&checks);
        });
        let mut c = stopped_at(&linked, &format!("check{failing}"));
        c.start(FIRST, Action::Over).unwrap();
        assert_eq!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Trap));
        // The user's and the next line's: none in the failures' code, where names may stand between the instructions.
        assert_eq!(c.process().most, 2);
        assert_eq!(c.stack(FIRST, 2).unwrap().frames[1].function, Some(function_name(0)));
    }
}

/// A line calls a function without source, which goes to `g` by a tail call, and then `g` itself.
#[test]
fn a_step_in_enters_only_what_the_line_calls() {
    let p = Program { functions: vec![Vec::new(); 3], data: Vec::new(), message: String::new() };
    let linked = Linked::plain(&p, |functions| {
        let name = |i| function_name(i);
        let (mut g, mut h, mut last) = (Function::begin(&name(0)), Function::begin(&name(1)), Function::begin(&name(2)));
        g.line_of("    v *= 3;", &TIMES_3);
        g.end();
        h.end_with(&name(0));
        h.hidden = true;
        last.call_line("    v = g(h(v));", &[0xaa13_03e0], &name(1), &[]);
        last.call_on(&name(0));
        last.end();
        functions.splice(0..3, [g, h, last]);
    });
    let mut c = stopped_at(&linked, "v = g(h(v))");
    c.set_breakpoints(0, &[]).unwrap();
    step(&mut c, Action::In);
    // From the line's last call it goes on to the next line.
    let after = line(&linked, "v = g(h(v))") + 1;
    assert_eq!(step(&mut c, Action::Out), after);
}

/// Everywhere in the program, the branch at the function's old address included.
#[test]
fn the_stack_of_a_moved_function_that_calls_itself_is_whole_at_every_instruction() {
    let mut linked = with(|f| {
        f.return_early();
        let name = f.name.clone();
        f.call_line("    v += f(n - 1);", &[0xd100_0680], &name, &[0x8b00_0273]);
        f.end();
    });
    linked = linked.changed(|functions| {
        functions[0].moved = true;
        functions[1].code[6] = 0x9100_0a60; // add x0, x19, #2, for an n of 3
    });
    let (_, length) = length(&linked).unwrap();
    let mut deepest = 0;
    for n in 0..length {
        let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 1, |_| {}), linked.map());
        let mut r = Reference::new(&linked, SLIDE);
        c.process().pause_at = Some(n.max(1));
        c.start(FIRST, Action::Continue).unwrap();
        r.start(Action::Continue);
        assert_eq!(c.wait().unwrap(), Event::Paused);
        assert_eq!(r.finish(Some(n.max(1))), Found::Limit);
        let expected = r.stack();
        assert_eq!(shown(&mut c, &linked, &expected), expected, "after {n}");
        deepest = deepest.max(expected.len());
    }
    assert!(deepest >= 6, "{deepest}");
}

#[test]
fn a_fault_is_shown_and_then_ends_the_program() {
    let linked = with(|f| {
        f.line_of("    fault();", &[0]);
        f.end();
    });
    let mut c = Controller::new(Fake::new(&linked.image, 0, 1, |_| {}), linked.map());
    c.start(FIRST, Action::Continue).unwrap();
    assert_eq!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Fault("undefined instruction".into())));
    assert_eq!(at(&mut c), line(&linked, "fault"));
    c.start(FIRST, Action::Continue).unwrap();
    assert_eq!(c.wait().unwrap(), Event::Exited(Exit::Signal(4)));
}

#[test]
fn a_pause_shows_the_thread_that_was_stepping_out() {
    let linked = with(|f| {
        f.line_of("    loop { v += 1; }", &[0xd280_0029, 0x8b09_0273, 0x17ff_fffe]);
        f.end();
    });
    let mut c = Controller::new(Fake::new(&linked.image, 0, 2, |_| {}), linked.map());
    let second = ThreadId(FIRST.0 + 1);
    c.start(second, Action::Out).unwrap();
    c.pauser().pause();
    assert_eq!(c.wait().unwrap(), Event::Paused);
    assert_eq!(c.stay().unwrap(), Some(second));
}

/// Threads that wait for a lock or for input can't run an instruction, whatever is asked (docs/debug.md).
#[test]
fn regression_threads_that_wait_in_the_system_do_not_hold_up_the_rest() {
    let linked = with(|f| {
        f.line_of("    v *= 3;", &TIMES_3);
        f.end();
    });
    let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 2, |_| {}), linked.map());
    c.set_breakpoints(0, &[line(&linked, "v *= 3")]).unwrap();
    c.process().blocked = vec![0, 1];
    for _ in 0..3 {
        c.start(FIRST, Action::Continue).unwrap();
        c.pauser().pause();
        assert_eq!(c.wait().unwrap(), Event::Paused);
        assert_eq!(c.stay().unwrap(), Some(FIRST));
    }
    // The other one still waits, and was shown.
    c.start(ThreadId(FIRST.0 + 1), Action::Continue).unwrap();
    c.pauser().pause();
    c.wait().unwrap();
    c.stay().unwrap();
    c.process().blocked = vec![1];
    c.start(FIRST, Action::Continue).unwrap();
    assert!(matches!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Breakpoint(_))));
    assert_eq!(step(&mut c, Action::Over), line(&linked, "v *= 3") + 1);
}

#[test]
fn regression_a_panic_that_was_not_shown_yet_is_not_lost() {
    // The second thread panics after the line where the first one stops.
    let linked = with(|f| {
        f.line_of("    v *= 3;", &TIMES_3);
        f.call_line("    panic();", &[], FAIL, &[]);
    });
    let second = ThreadId(FIRST.0 + 1);
    for (thread, action) in [(second, Action::Continue), (second, Action::Over), (FIRST, Action::Over), (FIRST, Action::Continue)] {
        let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 2, |_| {}), linked.map());
        c.set_breakpoints(0, &[line(&linked, "v *= 3")]).unwrap();
        c.process().blocked = vec![1];
        c.start(FIRST, Action::Continue).unwrap();
        assert!(matches!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Breakpoint(_))));
        c.set_breakpoints(0, &[]).unwrap();
        c.process().blocked.clear();
        c.process().stops_too(1);
        c.start(thread, action).unwrap();
        assert_eq!(c.wait().unwrap(), Event::Stopped(second, Reason::Trap), "{action:?} of {thread:?}");
        // Now that it was shown, it is passed on.
        c.start(second, Action::Continue).unwrap();
        assert!(matches!(c.wait().unwrap(), Event::Exited(Exit::Signal(5)) | Event::Stopped(FIRST, Reason::Trap)));
    }
}

/// Such a step ends without letting the program run, so there is nothing to wait for if the editor dies then.
#[test]
fn regression_a_halt_after_a_step_that_is_over_does_not_wait() {
    let linked = with(Function::end);
    let mut tried = 0;
    for n in 1..length(&linked).unwrap().1 {
        let mut c = Controller::new(Fake::new(&linked.image, SLIDE, 1, |_| {}), linked.map());
        c.process().pause_at = Some(n);
        c.start(FIRST, Action::Continue).unwrap();
        c.wait().unwrap();
        c.stay().unwrap();
        let runs = c.process().runs;
        c.start(FIRST, Action::Over).unwrap();
        tried += usize::from(c.process().runs == runs);
        assert!(c.halt().unwrap(), "after {n}");
        c.detach().unwrap();
    }
    assert!(tried >= 6, "{tried}");
}

#[test]
fn regression_a_refused_list_of_breakpoints_changes_nothing() {
    let linked = with(Function::end);
    let mut c = stopped_at(&linked, "v = f(v)");
    c.process().room = 2;
    let lines = [line(&linked, "let r"), line(&linked, "out(r)"), line(&linked, "exit(r")];
    assert!(c.set_breakpoints(0, &lines).is_err());
    assert_eq!(c.process().planted(), 1);
    c.process().room = 1;
    assert!(c.start(FIRST, Action::Over).is_err(), "there is no room for a step's");
    assert_eq!(c.process().planted(), 1);
    c.set_breakpoints(0, &[]).unwrap();
    assert_eq!(c.process().planted(), 0);
    assert_eq!(step(&mut c, Action::Over), line(&linked, "v = f(v)") + 1);
}

#[test]
fn regression_a_detach_that_fails_can_be_tried_again() {
    let linked = with(Function::end);
    let mut c = stopped_at(&linked, "v = f(v)");
    c.set_breakpoints(0, &[line(&linked, "let r"), line(&linked, "out(r)"), line(&linked, "exit(r")]).unwrap();
    c.process().stuck = 1;
    assert!(c.detach().is_err());
    assert_eq!(c.process().planted(), 1);
    assert!(!c.process().let_go.load(Ordering::SeqCst));
    c.detach().unwrap();
    assert!(c.process().let_go.load(Ordering::SeqCst));
}

/// A program as rok compiles it: its text, the marks and the failures' code of the back end, and the parser's nodes.
#[test]
fn a_compiled_program_is_stepped_through_by_its_text() {
    let text = "// Compiled by the test.

fn sums(a: i64, b: i64) -> i64 {
    let c = a + 1;
    let d = b
        + 1;
    c + d
}

fn main() {
    let x = sums(1, 2);
    print_i64(sums(x, 9223372036854775807));
}
";
    let mut db = Db::new();
    let file = db.set_source("main.rok", text.to_string()).unwrap();
    let view = db.sync();
    let mut store = Artifacts::new(Target::AARCH64_MACOS);
    let mut quick = Quick::new(&mut store).unwrap();
    let symbols = &mut |store: &mut Artifacts, def: DefId| store.intern(view.def_key(def).name, Origin::Rok);
    for def in view.items(file).defs.iter() {
        quick.function(&mut store, symbols, *def, view.body(*def).unwrap()).unwrap();
    }
    let main = store.intern("main", Origin::Rok).unwrap();
    runtime::add_to(&mut store, main, quick.used()).unwrap();
    let entry = store.intern(runtime::Rt::Start.name(), Origin::Rok).unwrap();
    let ids: Vec<ArtifactId> = store.ids().collect();
    let (image, _) = Image::link(&[&store], &ids, &Options { entry, identifier: "test", spare: 0, threads: 1 }).unwrap();
    let places: BTreeMap<String, u64> =
        emulator::symbols(image.bytes()).into_iter().filter_map(|s| Some((s.name, emulator::BASE + s.at? as u64))).collect();
    let part = |name: &str| {
        let start = text.find(&format!("fn {name}")).unwrap();
        let end = start + text[start..].find("\n}\n").unwrap() + 2;
        (name.to_string(), Definition { file: 0, start: u32::try_from(start).unwrap(), end: u32::try_from(end).unwrap() })
    };
    let files = vec![File { path: "/w/main.rok".into(), text: text.into() }];
    let map = Map::new(vec![Arc::new(store)], &ids, files, [part("sums"), part("main")], |name| places.get(name).copied()).unwrap();

    let mut c = Controller::new(Fake::new(image.bytes(), SLIDE, 1, |_| {}), map);
    assert_eq!(c.set_breakpoints(0, &[10]).unwrap()[0].line.unwrap().line, 10);
    c.start(FIRST, Action::Continue).unwrap();
    assert!(matches!(c.wait().unwrap(), Event::Stopped(_, Reason::Breakpoint(_))));
    let mut lines = vec![at(&mut c)];
    for action in [Action::In, Action::Over, Action::Over, Action::Out, Action::Over, Action::In, Action::Over] {
        lines.push(step(&mut c, action));
    }
    assert_eq!(lines, [11, 4, 5, 7, 11, 12, 4, 5]);
    // The addition on lines 5 and 6 fails, and its call of the runtime is one that the function's checks share.
    c.start(FIRST, Action::Over).unwrap();
    assert_eq!(c.wait().unwrap(), Event::Stopped(FIRST, Reason::Trap));
    let stack = c.stack(FIRST, 10).unwrap();
    let names: Vec<&str> = stack.frames.iter().filter_map(|f| f.function.as_deref()).collect();
    assert_eq!(names, ["rok.rt.panic", "rok.rt.panic.overflow", "sums", "main", "rok.rt.start"]);
}

/// Makes fake processes of one program.
struct Fakes {
    linked: Linked,
    /// How many times one that was attached to won't let a breakpoint be taken out.
    stuck: usize,
    let_go: Arc<AtomicBool>,
    /// The first program isn't there before this gets something, or can't any more.
    wait: Option<Receiver<()>>,
    /// Makes pauses late, each by a number of instructions that this gives.
    late: Option<Rng>,
}

impl From<Linked> for Fakes {
    fn from(linked: Linked) -> Self {
        Self { linked, stuck: 0, let_go: Arc::default(), wait: None, late: None }
    }
}

impl Fakes {
    fn wait(&mut self) {
        if let Some(wait) = self.wait.take() {
            // An error says that the other end is gone, which is waited for too.
            let _ = wait.recv();
        }
    }
}

impl Connect for Fakes {
    type Process = Fake;

    fn launch(&mut self, request: &Launch, mut output: Output) -> Result<Started<Fake>, String> {
        if request.program != "/w/build/one" {
            return Err(format!("there is no {{program}} at {}", request.program));
        }
        self.wait();
        let mut process = Fake::new(&self.linked.image, SLIDE, 1, move |bytes| output.write(bytes).unwrap());
        process.late = self.late.take();
        Ok(Started { process, program: self.linked.map() })
    }

    fn attach(&mut self, process_id: u32) -> Result<Started<Fake>, String> {
        if process_id != 7 {
            return Err("there is no such process".into());
        }
        self.wait();
        let mut process = Fake::new(&self.linked.image, SLIDE, 1, |_| {});
        process.late = self.late.take();
        (process.stuck, process.let_go) = (self.stuck, Arc::clone(&self.let_go));
        Ok(Started { process, program: self.linked.map() })
    }
}

/// The server's output. The thread that reads has a copy, and waits for the editor: without `CloseAtEnd` a panic of the
/// server would leave the pipe open, and the editor waiting for ever.
#[derive(Clone)]
struct Closing(Arc<Mutex<Option<PipeWriter>>>);

impl std::io::Write for Closing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct CloseAtEnd(Closing);

impl Drop for CloseAtEnd {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().take();
    }
}

/// An editor on the other end. It checks every message, its own too, against the schema.
struct Editor {
    to: PipeWriter,
    from: BufReader<PipeReader>,
    schema: Schema,
    sent: usize,
    received: usize,
    events: Vec<Json>,
    server: JoinHandle<Result<(), ServeError>>,
}

fn object(text: &str) -> Json {
    json::parse(text).unwrap()
}

impl Editor {
    fn new(fakes: impl Into<Fakes>) -> Self {
        let mut fakes = fakes.into();
        let (theirs, to) = std::io::pipe().unwrap();
        let (from, out) = std::io::pipe().unwrap();
        let out = Closing(Arc::new(Mutex::new(Some(out))));
        let server = std::thread::spawn(move || {
            let _closes = CloseAtEnd(out.clone());
            run(BufReader::new(theirs), out, &mut fakes)
        });
        Self { to, from: BufReader::new(from), schema: Schema::new(), sent: 0, received: 0, events: Vec::new(), server }
    }

    fn raw(&mut self, body: &[u8]) {
        write!(self.to, "Content-Length: {}\r\n\r\n", body.len()).unwrap();
        self.to.write_all(body).unwrap();
    }

    fn send(&mut self, command: &str, arguments: &str) {
        self.sent += 1;
        let message = object(&format!(r#"{{"seq":{},"type":"request","command":"{command}","arguments":{arguments}}}"#, self.sent));
        self.schema.check(&message).unwrap();
        self.raw(message.to_string().as_bytes());
    }

    fn receive(&mut self) -> Json {
        let mut header = String::new();
        self.from.read_line(&mut header).unwrap();
        let length = header.strip_prefix("Content-Length: ").unwrap().trim().parse().unwrap();
        self.from.read_line(&mut header).unwrap();
        let mut body = vec![0; length];
        self.from.read_exact(&mut body).unwrap();
        let message = object(&String::from_utf8(body).unwrap());
        self.schema.check(&message).unwrap();
        self.received += 1;
        assert_eq!(message.get("seq"), Some(&Json::from(self.received)));
        message
    }

    /// The answer to a request. Events before it are kept.
    fn answer(&mut self) -> Json {
        loop {
            let message = self.receive();
            if message.get("type") == Some(&"response".into()) {
                assert_eq!(message.get("request_seq"), Some(&Json::from(self.sent)));
                return message;
            }
            self.events.push(message);
        }
    }

    fn ask(&mut self, command: &str, arguments: &str) -> Json {
        self.send(command, arguments);
        let answer = self.answer();
        assert_eq!(answer.get("success"), Some(&true.into()), "{answer}");
        answer.get("body").unwrap().clone()
    }

    /// The message of the error that a request gets.
    fn refused(&mut self, command: &str, arguments: &str) -> String {
        self.send(command, arguments);
        let answer = self.answer();
        assert_eq!(answer.get("success"), Some(&false.into()), "{answer}");
        answer.get("message").unwrap().as_str().unwrap().to_string()
    }

    /// The next event of this name. Others before it are dropped, except output, which is an error's sign or the
    /// program's.
    fn event(&mut self, name: &str) -> Json {
        loop {
            let message = if self.events.is_empty() { self.receive() } else { self.events.remove(0) };
            if message.get("event") == Some(&name.into()) {
                return message.get("body").unwrap().clone();
            }
            assert_eq!(message.get("event"), Some(&"output".into()), "{message} came before {name}");
        }
    }

    fn stopped(&mut self, reason: &str) -> Json {
        let body = self.event("stopped");
        assert_eq!(body.get("reason"), Some(&reason.into()), "{body}");
        body
    }

    /// The names and lines of the stack.
    fn stack(&mut self) -> Vec<(String, String)> {
        let body = self.ask("stackTrace", r#"{"threadId":1}"#);
        let Some(Json::Array(frames)) = body.get("stackFrames") else { panic!("{body}") };
        frames.iter().map(|f| (f.get("name").unwrap().as_str().unwrap().to_string(), f.get("line").unwrap().to_string())).collect()
    }

    fn end(mut self) -> Result<(), ServeError> {
        self.ask("disconnect", "{}");
        self.server.join().unwrap()
    }
}

const LAUNCH: &str = r#"{"program":"/w/build/one","args":["a"],"cwd":"/w"}"#;

fn names(frames: &[(String, String)]) -> Vec<&str> {
    frames.iter().map(|(name, _)| name.as_str()).collect()
}

#[test]
fn an_editor_can_launch_break_step_look_and_disconnect() {
    let linked = with(|f| {
        f.line_of("    v *= 3;", &[0xd280_0069, 0x9b09_7e73]);
        f.end();
    });
    let (in_f, in_last) = (line(&linked, "v *= 3"), line(&linked, "v = f(v)"));
    let mut e = Editor::new(linked);
    let can = e.ask("initialize", r#"{"adapterID":"rok","linesStartAt1":true,"columnsStartAt1":true,"pathFormat":"path"}"#);
    assert_eq!(can.get("supportsConfigurationDoneRequest"), Some(&true.into()));
    e.ask("launch", LAUNCH);
    e.event("initialized");
    let source = r#""source":{"path":"/w/one.rok"}"#;
    let set = e.ask("setBreakpoints", &format!(r#"{{{source},"breakpoints":[{{"line":{in_f}}},{{"line":9999}}]}}"#));
    assert_eq!(
        set.to_string(),
        format!(
            r#"{{"breakpoints":[{{"verified":true,"line":{in_f},"id":1}},{{"verified":false,"message":"There is no code here.","id":2}}]}}"#
        )
    );
    let other = e.ask("setBreakpoints", r#"{"source":{"path":"/w/other.rok"},"breakpoints":[{"line":1}]}"#);
    assert!(other.to_string().contains("isn't part of the program"));
    e.ask("setExceptionBreakpoints", r#"{"filters":[]}"#);
    e.ask("configurationDone", "{}");
    assert_eq!(e.stopped("breakpoint").get("hitBreakpointIds").unwrap().to_string(), "[1]");
    assert_eq!(e.ask("threads", "{}").to_string(), r#"{"threads":[{"id":1,"name":"thread 1"}]}"#);

    let stack = e.stack();
    assert_eq!(names(&stack), [&function_name(0), &function_name(1), "rok.main"]);
    assert_eq!((&stack[0].1, &stack[1].1), (&in_f.to_string(), &in_last.to_string()));
    // As an editor asks when it takes a few frames at a time.
    let top = e.ask("stackTrace", r#"{"threadId":1,"startFrame":0,"levels":1}"#);
    assert_eq!(top.get("totalFrames"), None);
    let scopes = e.ask("scopes", r#"{"frameId":1}"#).to_string();
    assert!(scopes.contains(r#""name":"Locals (not recorded yet)","variablesReference":0"#), "{scopes}");
    let registers = e.ask("variables", r#"{"variablesReference":1}"#).to_string();
    assert!(registers.contains(r#"{"name":"x19","value":"0x1","variablesReference":0}"#), "{registers}");
    // The caller's x19 is on the stack, and its x0 is gone.
    let registers = e.ask("variables", r#"{"variablesReference":2}"#).to_string();
    assert!(registers.contains(r#""x19""#) && !registers.contains(r#""x0""#), "{registers}");

    e.ask("next", r#"{"threadId":1}"#);
    e.stopped("step");
    assert_eq!(e.stack()[0].1, (in_f + 1).to_string());
    assert!(e.refused("scopes", r#"{"frameId":1}"#).contains("has run since"));
    e.ask("stepOut", r#"{"threadId":1}"#);
    e.stopped("step");
    assert_eq!(e.stack()[0], (function_name(1), in_last.to_string()));
    e.ask("setBreakpoints", &format!(r#"{{{source},"breakpoints":[]}}"#));
    assert_eq!(e.ask("continue", r#"{"threadId":1}"#).get("allThreadsContinued"), Some(&true.into()));
    let mut output = String::new();
    loop {
        let message = e.receive();
        let body = message.get("body").unwrap();
        if message.get("event") == Some(&"exited".into()) {
            assert_eq!(body.to_string(), r#"{"exitCode":3}"#);
            break;
        }
        assert_eq!(body.get("category"), Some(&"stdout".into()));
        output.push_str(body.get("output").unwrap().as_str().unwrap());
    }
    assert_eq!(output, "\u{3}\0\0\0\0\0\0\0héllo\n");
    e.event("terminated");
    assert_eq!(e.refused("next", r#"{"threadId":1}"#), "the program has ended");
    e.end().unwrap();
}

#[test]
fn a_running_program_takes_breakpoints_and_can_be_paused() {
    let linked = with(|f| {
        f.line_of("    loop { v += 1; }", &[0xd280_0029, 0x8b09_0273, 0x17ff_fffe]);
        f.end();
    });
    let looping = line(&linked, "loop");
    let mut e = Editor::new(linked);
    e.ask("initialize", r#"{"adapterID":"rok","linesStartAt1":false,"columnsStartAt1":false}"#);
    e.ask("attach", r#"{"pid":7,"stopOnEntry":true}"#);
    e.event("initialized");
    e.ask("configurationDone", "{}");
    e.stopped("entry");
    e.ask("stepIn", r#"{"threadId":1}"#);
    e.stopped("step");
    // Seen in the loop first: how far it gets before the pause is up to the machine.
    let in_the_loop = format!(r#"{{"source":{{"path":"/w/one.rok"}},"breakpoints":[{{"line":{}}}]}}"#, looping - 1);
    e.ask("setBreakpoints", &in_the_loop);
    e.ask("continue", r#"{"threadId":1}"#);
    e.stopped("breakpoint");
    e.ask("setBreakpoints", r#"{"source":{"path":"/w/one.rok"},"breakpoints":[]}"#);
    e.ask("continue", r#"{"threadId":1}"#);
    assert_eq!(e.refused("next", r#"{"threadId":1}"#), "the program is running");
    e.ask("threads", "{}");
    e.ask("pause", r#"{"threadId":1}"#);
    e.stopped("pause");
    // Lines count from 0 for this editor.
    assert_eq!(e.stack()[0], (function_name(0), (looping - 1).to_string()));
    // Nothing leaves the line, so this step runs until it is paused.
    e.ask("next", r#"{"threadId":1}"#);
    e.ask("setBreakpoints", &in_the_loop);
    // The loop goes back to the line's first instruction.
    e.stopped("breakpoint");
    e.ask("continue", r#"{"threadId":1}"#);
    e.stopped("breakpoint");
    e.ask("continue", r#"{"threadId":1}"#);
    // Attached, so it is let go: the fake checks that no breakpoint is left.
    e.end().unwrap();
}

#[test]
fn a_panic_stops_where_it_happened() {
    let linked = with(|f| {
        f.call_line("    panic();", &[], FAIL, &[]);
    });
    let panics = line(&linked, "panic()");
    let mut e = Editor::new(linked);
    e.ask("initialize", r#"{"adapterID":"rok"}"#);
    e.ask("launch", LAUNCH);
    e.event("initialized");
    e.ask("configurationDone", "{}");
    assert_eq!(e.stopped("exception").get("text"), Some(&"panic".into()));
    let stack = e.stack();
    assert_eq!(names(&stack), [FAIL, &function_name(0), &function_name(1), "rok.main"]);
    assert_eq!(stack[1].1, panics.to_string());
    e.ask("continue", r#"{"threadId":1}"#);
    assert_eq!(e.event("exited").to_string(), r#"{"exitCode":133}"#);
    e.end().unwrap();
}

#[test]
fn what_cannot_be_answered_is_an_error() {
    let mut e = Editor::new(with(Function::end));
    e.ask("initialize", r#"{"adapterID":"rok"}"#);
    assert!(e.refused("next", r#"{"threadId":1}"#).contains("no program yet"));
    assert!(e.refused("launch", "{}").contains("`program` is missing"));
    assert!(e.refused("launch", r#"{"program":"/none"}"#).contains("there is no {program} at /none"));
    assert!(e.refused("attach", r#"{"pid":8}"#).contains("no such process"));
    e.ask("launch", LAUNCH);
    assert!(e.refused("launch", LAUNCH).contains("already"));
    assert!(e.refused("next", r#"{"threadId":1}"#).contains("configurationDone"));
    assert!(
        e.refused("setBreakpoints", r#"{"source":{"path":"/w/one.rok"},"breakpoints":[{"line":1,"condition":"x"}]}"#)
            .contains("conditions")
    );
    for (sent, answer) in [
        (r#"{"seq":1,"type":"request","command":"evaluate"}"#, "doesn't know `evaluate`"),
        (r#"{"seq":1,"type":"request","command":"\u0000"}"#, r"doesn't know `\\0`"),
        (r#"{"seq":1,"type":"request","command":"next","arguments":[]}"#, "isn't an object"),
        (r#"{"seq":1,"type":"request","command":"attach","arguments":{"pid":-7}}"#, "`pid` is -7"),
        (
            r#"{"seq":1,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":"/w/one.rok"},"breakpoints":[{"line":4294967295}]}}"#,
            "too large",
        ),
        (r#"{"seq":1,"type":"request","command":"setBreakpoints","arguments":{"source":{"path":7}}}"#, "`path` isn't text"),
        (r#"{"seq":1,"type":"response","command":"next"}"#, "isn't a request"),
        (r#"{"seq":-1,"type":"request","command":"next"}"#, "isn't a request"),
        ("[]", "isn't a request"),
        ("{", "isn't JSON"),
        ("", "isn't JSON"),
        ("\u{1}", "isn't JSON"),
    ] {
        e.raw(sent.as_bytes());
        let mut message = e.receive();
        if message.get("event") == Some(&"initialized".into()) {
            message = e.receive();
        }
        assert!(message.to_string().contains(answer), "{sent}: {message}");
    }
    e.raw(&[0xff]);
    assert!(e.receive().to_string().contains("isn't JSON"));
    e.end().unwrap();
}

#[test]
fn a_broken_connection_ends_the_server_with_an_error() {
    let serve = |bytes: &[u8]| run(std::io::Cursor::new(bytes.to_vec()), std::io::sink(), &mut Fakes::from(with(Function::end)));
    assert!(matches!(serve(b""), Err(ServeError::Closed)));
    for bad in [
        &*"A: 1\r\n".repeat(100),
        "x\r\n\r\n",
        "Content-Length: 5\n\n",
        "Content-Length: -1\r\n\r\n",
        "Content-Length: 1048577\r\n\r\n",
        "Other: 1\r\n\r\n",
        "\r\n",
    ] {
        assert!(matches!(serve(bad.as_bytes()), Err(ServeError::Framing(_))), "{bad:?}");
    }
    assert!(matches!(serve(&[b'a'; 5000]), Err(ServeError::Framing(_))));
    assert!(matches!(serve(b"Content-Length: 9\r\n\r\n{}"), Err(ServeError::Io(_))));
}

#[test]
fn regression_a_disconnect_that_fails_can_be_tried_again() {
    let let_go = Arc::new(AtomicBool::new(false));
    let linked = with(Function::end);
    let set = format!(r#"{{"source":{{"path":"/w/one.rok"}},"breakpoints":[{{"line":{}}}]}}"#, line(&linked, "let r"));
    let mut e = Editor::new(Fakes { stuck: 1, let_go: Arc::clone(&let_go), ..linked.into() });
    e.ask("initialize", r#"{"adapterID":"rok"}"#);
    e.ask("attach", r#"{"pid":7}"#);
    e.ask("setBreakpoints", &set);
    e.raw(br#"{"seq":4,"type":"request","command":"disconnect","arguments":{"terminateDebuggee":7}}"#);
    assert!(e.receive().to_string().contains("isn't true or false"));
    e.sent += 1;
    assert_eq!(e.refused("disconnect", r#"{"terminateDebuggee":false}"#), "it is stuck");
    assert!(!let_go.load(Ordering::SeqCst));
    // `null` is as good as nothing.
    e.raw(br#"{"seq":6,"type":"request","command":"disconnect","arguments":{"terminateDebuggee":null}}"#);
    assert_eq!(e.receive().get("success"), Some(&true.into()));
    e.server.join().unwrap().unwrap();
    assert!(let_go.load(Ordering::SeqCst));
}

fn framed(messages: &[&str]) -> Vec<u8> {
    messages.iter().flat_map(|m| format!("Content-Length: {}\r\n\r\n{m}", m.len()).into_bytes()).collect()
}

/// Fails to write the answer to `continue`, as when the editor has gone.
struct Broken;

impl std::io::Write for Broken {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let continues = bytes.windows(8).any(|w| w == b"continue");
        if continues { Err(std::io::ErrorKind::BrokenPipe.into()) } else { Ok(bytes.len()) }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn regression_an_editor_that_dies_leaves_no_breakpoint_in_a_running_program() {
    let linked = with(|f| {
        f.line_of("    loop { v += 1; }", &[0xd280_0029, 0x8b09_0273, 0x17ff_fffe]);
        f.end();
    });
    let set = format!(
        r#"{{"seq":2,"type":"request","command":"setBreakpoints","arguments":{{"source":{{"path":"/w/one.rok"}},"breakpoints":[{{"line":{}}}]}}}}"#,
        line(&linked, "exit(r")
    );
    let input = framed(&[
        r#"{"seq":1,"type":"request","command":"attach","arguments":{"pid":7,"stopOnEntry":true}}"#,
        &set,
        r#"{"seq":3,"type":"request","command":"configurationDone"}"#,
        r#"{"seq":4,"type":"request","command":"continue","arguments":{"threadId":1}}"#,
    ]);
    for stuck in 0..3 {
        // The third time the breakpoint can't be taken out at all, and the fake says so when it is let go all the same.
        let mut fakes = Fakes { stuck, ..linked.clone().into() };
        let input = std::io::Cursor::new(input.clone());
        let let_go = Arc::clone(&fakes.let_go);
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(input, Broken, &mut fakes)));
        assert_eq!((ended.is_ok(), let_go.load(Ordering::SeqCst)), (stuck < 2, stuck < 2));
        assert!(stuck == 2 || matches!(ended, Ok(Err(ServeError::Io(_)))));
    }
}

/// Tells when everything has been read.
struct Told(std::io::Cursor<Vec<u8>>, Option<std::sync::mpsc::Sender<()>>);

impl std::io::Read for Told {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(to)?;
        if n == 0 {
            // Held back until the test has what it wants: the end of the input would pause the program too.
            if let Some(told) = self.1.take() {
                told.send(()).unwrap();
            }
            std::thread::park();
        }
        Ok(n)
    }
}

#[test]
fn a_message_that_came_before_the_program_ran_pauses_it() {
    let linked = with(|f| {
        f.line_of("    loop { v += 1; }", &[0xd280_0029, 0x8b09_0273, 0x17ff_fffe]);
        f.end();
    });
    let input = framed(&[
        r#"{"seq":1,"type":"request","command":"launch","arguments":{"program":"/w/build/one"}}"#,
        r#"{"seq":2,"type":"request","command":"configurationDone"}"#,
        r#"{"seq":3,"type":"request","command":"disconnect"}"#,
    ]);
    let (all_read, wait) = channel();
    let input = Told(std::io::Cursor::new(input), Some(all_read));
    run(BufReader::new(input), std::io::sink(), &mut Fakes { wait: Some(wait), ..linked.into() }).unwrap();
}

/// Remembers everything written, for the test to read afterwards.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Written {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An input that is all there. The thread that reads it drops it when it is done with it, and with that the sender.
struct Dropped(std::io::Cursor<Vec<u8>>, #[expect(dead_code, reason = "it is only dropped")] std::sync::mpsc::Sender<()>);

impl std::io::Read for Dropped {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(to)
    }
}

/// Every message in what a server wrote.
fn messages(schema: &Schema, written: &Written) -> Vec<Json> {
    let out = written.0.lock().unwrap();
    let mut rest = out.as_slice();
    let mut all = Vec::new();
    while !rest.is_empty() {
        let end = rest.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let length: usize = std::str::from_utf8(&rest[16..end]).unwrap().parse().unwrap();
        let message = object(std::str::from_utf8(&rest[end + 4..end + 4 + length]).unwrap());
        schema.check(&message).unwrap_or_else(|why| panic!("{why}: {message}"));
        all.push(message);
        rest = &rest[end + 4 + length..];
    }
    all
}

/// Each round twice. Once as fast as the machine reads, where how far the program gets between two messages is chance, so
/// nothing is counted. And once with every message there before the program is, and with pauses that come after so many
/// instructions as the seed says: nothing is left to chance, and the counts are the same on every machine.
#[test]
fn random_messages_never_panic_and_every_answer_fits_the_schema() {
    let mut rng = Rng(16);
    let schema = Schema::new();
    let commands =
        ["initialize", "launch", "attach", "configurationDone", "setBreakpoints", "setExceptionBreakpoints", "threads", "stackTrace"];
    let more = ["scopes", "variables", "continue", "next", "stepIn", "stepOut", "pause", "evaluate", "continue", "next", "stepIn"];
    let commands = [&commands[..], &more].concat();
    let values =
        ["0", "1", "2", "7", "-1", "1.5", "99999999999999999999", "null", "true", "\"x\"", "[]", "{}", "\"/w/build/one\"", "\"path\""];
    let more = [r#"{"path":"/w/one.rok"}"#, r#"[{"line":3},{"line":5}]"#, r#"[{"line":12}]"#];
    let values = [&values[..], &more].concat();
    let fields = [
        "threadId",
        "frameId",
        "variablesReference",
        "program",
        "pid",
        "source",
        "breakpoints",
        "startFrame",
        "levels",
        "stopOnEntry",
        "pathFormat",
    ];
    let (mut answers, mut good, mut stops) = (0, 0, 0);
    for round in 0..60 {
        let mut input = Vec::new();
        for seq in 1..=120 {
            let mut arguments = Vec::new();
            for field in fields {
                if rng.below(3) > 0 {
                    arguments.push(format!("\"{field}\":{}", values[rng.below(values.len())]));
                }
            }
            let command = commands[rng.below(commands.len())];
            let arguments = match (command, rng.below(3)) {
                ("launch", 0) => LAUNCH.to_string(),
                ("continue" | "next" | "stepIn" | "stepOut" | "stackTrace", 1..) => r#"{"threadId":1}"#.to_string(),
                _ => format!("{{{}}}", arguments.join(",")),
            };
            let mut body = format!(r#"{{"seq":{seq},"type":"request","command":"{command}","arguments":{arguments}}}"#).into_bytes();
            if rng.below(20) == 0 {
                let at = rng.below(body.len());
                body[at] = rng.next().to_le_bytes()[0];
            }
            input.extend(format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes());
            input.extend(body);
        }
        let (mut linked, ..) = random(&mut Rng(round));
        linked.files[0].path = "/w/one.rok".into();
        let out = Written::default();
        let ended = run(std::io::Cursor::new(input.clone()), out.clone(), &mut Fakes::from(linked.clone()));
        assert!(matches!(ended, Err(ServeError::Closed)));
        messages(&schema, &out);

        let out = Written::default();
        let (all_read, wait) = channel();
        let input = BufReader::new(Dropped(std::io::Cursor::new(input), all_read));
        let mut fakes = Fakes { wait: Some(wait), late: Some(Rng(round)), ..linked.into() };
        assert!(matches!(run(input, out.clone(), &mut fakes), Err(ServeError::Closed)));
        for message in messages(&schema, &out) {
            answers += usize::from(message.get("type") == Some(&"response".into()));
            good += usize::from(message.get("success") == Some(&true.into()));
            stops += usize::from(message.get("event") == Some(&"stopped".into()));
        }
    }
    // A change to the debugger, or to what is sent here, may change them. The machine must not.
    assert_eq!((answers, good, stops), (6901, 1071, 207));
}
