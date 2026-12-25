//! What the debugger adds to a step, without the system calls under it (#14): `cargo bench --bench debug`. See
//! bench/README.md. It steps through a program of `program.rs`'s size in a fake process, takes the time spent in that
//! process away, and counts what a real one would be asked.

use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../tests/debugger/process.rs"]
#[expect(dead_code, clippy::unwrap_used, reason = "written for the debugger's tests, which use the rest")]
mod process;
#[path = "../tests/debugger/source.rs"]
#[expect(dead_code, clippy::unwrap_used, reason = "written for the debugger's tests, which use the rest")]
mod source;

#[path = "../tests/emulator/mod.rs"]
#[expect(dead_code, clippy::unwrap_used, reason = "written for the linker's tests, which use the rest")]
mod emulator;
#[path = "../tests/program/mod.rs"]
#[expect(dead_code, clippy::unwrap_used, reason = "written for the linker's tests, which use the rest")]
mod program;

use process::{FIRST, Fake};
use program::{Program, Rng, Step};
use rok::debug::{Action, Controller, Event, Pause, Process, ProcessError, Reason, Registers, Space, Stop, ThreadId};
use source::Linked;

/// As in bench/link.rs: `program.rs`'s functions, at about the size a quick back end should give them.
const FUNCTIONS: usize = 9211;
const STEPS: usize = 20_000;

fn large() -> Program {
    let mut rng = Rng(7);
    let function = |i: usize| {
        let mut steps = vec![Step::Check, Step::Load(i % 5), Step::Check];
        steps.extend((0..19 + rng.below(13)).map(|k| if k % 2 == 0 { Step::Add(5) } else { Step::Xor(9) }));
        steps.push(Step::Check);
        steps.extend(i.checked_sub(1).map(Step::Call));
        steps
    };
    let functions = (0..FUNCTIONS).map(function).collect();
    Program { functions, data: vec![3, 1, 4, 1, 5], message: "large\n".to_string() }
}

/// What was asked of the process.
#[derive(Clone, Copy, Default)]
struct Asked {
    stops: usize,
    reads: usize,
    breakpoints: usize,
    /// Time in the process, the fake's own work.
    inside: Duration,
}

struct Timed {
    fake: Fake,
    asked: Asked,
}

impl Timed {
    fn time<T>(&mut self, f: impl FnOnce(&mut Fake) -> T) -> T {
        let start = Instant::now();
        let out = f(&mut self.fake);
        self.asked.inside += start.elapsed();
        out
    }
}

impl Process for Timed {
    fn slide(&self) -> u64 {
        self.fake.slide()
    }
    fn threads(&mut self) -> Result<Vec<ThreadId>, ProcessError> {
        self.time(Fake::threads)
    }
    fn registers(&mut self, thread: ThreadId) -> Result<Registers, ProcessError> {
        self.time(|f| f.registers(thread))
    }
    fn read(&mut self, space: Space, at: u64, to: &mut [u8]) -> Result<(), ProcessError> {
        self.asked.reads += 1;
        self.time(|f| f.read(space, at, to))
    }
    fn write_code(&mut self, at: u64, code: &[u8]) -> Result<(), ProcessError> {
        self.time(|f| f.write_code(at, code))
    }
    fn set_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.asked.breakpoints += 1;
        self.time(|f| f.set_breakpoint(at))
    }
    fn clear_breakpoint(&mut self, at: u64) -> Result<(), ProcessError> {
        self.time(|f| f.clear_breakpoint(at))
    }
    fn run(&mut self, pass: Option<ThreadId>) -> Result<(), ProcessError> {
        self.asked.stops += 1;
        self.time(|f| f.run(pass))
    }
    fn step(&mut self, thread: ThreadId) -> Result<(), ProcessError> {
        self.asked.stops += 1;
        self.time(|f| f.step(thread))
    }
    fn wait(&mut self) -> Result<Stop, ProcessError> {
        self.time(Fake::wait)
    }
    fn pauser(&self) -> Arc<dyn Pause> {
        self.fake.pauser()
    }
    fn detach(&mut self) -> Result<(), ProcessError> {
        self.fake.detach()
    }
    fn kill(&mut self) -> Result<(), ProcessError> {
        self.fake.kill()
    }
}

/// `f`'s time outside the process, and what it asked.
fn outside<T>(c: &mut Controller<Timed>, f: impl FnOnce(&mut Controller<Timed>) -> T) -> (Duration, Asked, T) {
    c.process().asked = Asked::default();
    let start = Instant::now();
    let out = f(c);
    let all = start.elapsed();
    let asked = c.process().asked;
    (all.saturating_sub(asked.inside), asked, out)
}

fn print(what: &str, samples: &mut [(Duration, Asked)]) {
    samples.sort_by_key(|(time, _)| *time);
    let n = samples.len();
    let at = |part: usize| samples[(n * part / 1000).min(n - 1)].0;
    let mean = |f: fn(&Asked) -> usize| {
        let hundredths = samples.iter().map(|(_, a)| f(a)).sum::<usize>() * 100 / n;
        format!("{}.{:02}", hundredths / 100, hundredths % 100)
    };
    let most = samples.iter().map(|(_, a)| a.stops).max().unwrap_or(0);
    println!(
        "  {what:<24} {n:>6} times  median {:>8.1?}  p99 {:>8.1?}  max {:>8.1?}  stops {} (most {most})  breakpoints {}  reads {}",
        at(500),
        at(990),
        at(1000),
        mean(|a| a.stops),
        mean(|a| a.breakpoints),
        mean(|a| a.reads)
    );
}

fn main() {
    let linked = Linked::plain(&large(), |_| {});
    let lines = linked.files[0].text.lines().count();
    println!("{} functions, {lines} lines", linked.functions.len());

    let fresh = |linked: &Linked| {
        let fake = Fake::new(&linked.image, 0, 1, |_| {});
        let map = linked.map();
        let start = Instant::now();
        let c = Controller::new(Timed { fake, asked: Asked::default() }, map);
        (start.elapsed(), c)
    };
    let (_, mut c) = fresh(&linked);
    let (first, _, ()) = outside(&mut c, |c| {
        c.set_breakpoints(0, &[u32::try_from(lines / 2).unwrap_or(1)]).expect("it can be set");
    });
    let mut again = Vec::new();
    for i in 0..200 {
        let line = u32::try_from(lines / 200 * i + 3).unwrap_or(1);
        let (time, asked, _) = outside(&mut c, |c| c.set_breakpoints(0, &[line]).expect("it can be set"));
        again.push((time, asked));
    }
    println!("the first breakpoint, which reads the source and every mark: {first:.1?}");
    print("a breakpoint after it", &mut again);

    let mut rng = Rng(3);
    for (name, action) in [("step over", Action::Over), ("step in", Action::In), ("step out", Action::Out)] {
        let mut samples = Vec::new();
        while samples.len() < STEPS / if action == Action::Out { 10 } else { 1 } {
            let (_, mut c) = fresh(&linked);
            // Down the calls first, so that there is something to step out of.
            let depth = if action == Action::Out { 2000 } else { rng.below(20) };
            let mut warm = depth;
            while warm > 0 && step(&mut c, Action::In).2 {
                warm -= 1;
            }
            c.process().asked = Asked::default();
            for _ in 0..2000 {
                let (time, asked, more) = step(&mut c, action);
                samples.push((time, asked));
                if !more {
                    break;
                }
            }
        }
        print(name, &mut samples);
    }

    let (_, mut c) = fresh(&linked);
    while c.stack(FIRST, 200).map_or(0, |s| s.frames.len()) < 100 {
        assert!(step(&mut c, Action::In).2, "it ends too soon");
    }
    let mut samples: Vec<_> =
        (0..2000).map(|_| outside(&mut c, |c| c.stack(FIRST, 20).expect("it can be read"))).map(|(t, a, _)| (t, a)).collect();
    print("20 frames of the stack", &mut samples);
}

/// One step: its time, what it asked, and whether the program is still there.
fn step(c: &mut Controller<Timed>, action: Action) -> (Duration, Asked, bool) {
    outside(c, |c| {
        c.start(FIRST, action).expect("it can start");
        match c.wait().expect("it can wait") {
            Event::Stopped(_, Reason::Step) => true,
            Event::Exited(_) => false,
            other => panic!("{other:?}"),
        }
    })
}
