//! The prototype's promises: scopes wait, cancelling drops, stacks can be walked, sockets work.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};

use rok_task_spike::net::{Error, Listener, Stream};
use rok_task_spike::sched::parked_backtraces;
use rok_task_spike::stack::Shape;
use rok_task_spike::{Config, checkpoint, run, scope, yield_now};

fn config(schedulers: usize) -> Config {
    Config { schedulers, stack: Shape { bytes: 65536, guard: true }, color: true, paint: false }
}

#[test]
fn a_scope_waits_for_tasks_that_borrow_from_it() {
    let (sum, _) = run(config(1), || {
        let sum = AtomicUsize::new(0);
        scope(|s| {
            for i in 1..=100 {
                let sum = &sum;
                s.spawn(move || {
                    yield_now();
                    sum.fetch_add(i, Ordering::Relaxed);
                });
            }
        });
        sum.into_inner()
    });
    assert_eq!(sum, 5050);
}

#[test]
fn tasks_on_every_scheduler_end_before_nested_scopes_return() {
    let count = AtomicUsize::new(0);
    run(config(4), || {
        for _ in 0..50 {
            scope(|s| {
                for _ in 0..16 {
                    s.spawn_anywhere(|| {
                        scope(|inner| {
                            for _ in 0..4 {
                                inner.spawn_anywhere(|| _ = count.fetch_add(1, Ordering::Relaxed));
                            }
                        });
                    });
                }
            });
            assert_eq!(count.swap(0, Ordering::Relaxed), 64);
        }
    });
}

struct Counted<'a>(&'a AtomicUsize);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn cancelling_ends_waits_through_ordinary_returns_and_reaches_inner_scopes() {
    let (dropped, cancelled, ready) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    run(config(3), || {
        scope(|s| {
            for _ in 0..12 {
                s.spawn_anywhere(|| {
                    let _outer = Counted(&dropped);
                    scope(|inner| {
                        inner.spawn(|| {
                            let _inner = Counted(&dropped);
                            let listener = Listener::bind("127.0.0.1:0").expect("a port");
                            ready.fetch_add(1, Ordering::Relaxed);
                            // Nobody connects.
                            if matches!(listener.accept(), Err(Error::Cancelled)) {
                                cancelled.fetch_add(1, Ordering::Relaxed);
                            }
                        });
                    });
                });
            }
            while ready.load(Ordering::Relaxed) < 12 {
                yield_now();
            }
            s.cancel();
        });
    });
    assert_eq!((dropped.into_inner(), cancelled.into_inner()), (24, 12));
}

#[test]
fn a_task_that_never_waits_sees_the_cancel_at_a_checkpoint() {
    let (turns, _) = run(config(2), || {
        let turns = AtomicUsize::new(0);
        scope(|s| {
            // One on each scheduler: this one gives way, so the main task runs too.
            for _ in 0..2 {
                s.spawn_anywhere(|| {
                    while checkpoint().is_ok() {
                        turns.fetch_add(1, Ordering::Relaxed);
                        yield_now();
                    }
                });
            }
            while turns.load(Ordering::Relaxed) < 100 {
                yield_now();
            }
            s.cancel();
        });
        turns.into_inner()
    });
    assert!(turns >= 100);
}

#[test]
fn registers_survive_a_switch() {
    // More live integers and floats than the registers a call may lose can hold.
    #[inline(never)]
    fn work(seed: u32) -> (u32, f64) {
        let mut ints: [u32; 12] = std::array::from_fn(|i| seed + u32::try_from(i).unwrap());
        let mut floats: [f64; 10] = std::array::from_fn(|i| f64::from(seed + u32::try_from(i).unwrap()));
        for _ in 0..50 {
            yield_now();
            ints.iter_mut().for_each(|x| *x = std::hint::black_box(*x) + 1);
            floats.iter_mut().for_each(|x| *x = std::hint::black_box(*x) + 0.5);
        }
        (ints.iter().sum(), floats.iter().sum())
    }
    run(config(1), || {
        scope(|s| {
            for seed in 0..20 {
                s.spawn(move || {
                    let (ints, floats) = work(seed);
                    assert_eq!(ints, seed * 12 + 66 + 600);
                    assert!((floats - (f64::from(seed) * 10.0 + 45.0 + 250.0)).abs() < 1e-9);
                });
            }
        });
    });
}

#[test]
fn a_parked_tasks_frames_can_be_walked_to_its_first() {
    #[inline(never)]
    fn deep(n: usize, listener: &Listener) -> usize {
        if n == 0 {
            assert!(matches!(listener.accept(), Err(Error::Cancelled)));
            return 0;
        }
        std::hint::black_box(deep(n - 1, listener) + 1)
    }
    let (frames, _) = run(config(1), || {
        let mut frames = Vec::new();
        scope(|s| {
            s.spawn(|| _ = deep(20, &Listener::bind("127.0.0.1:0").expect("a port")));
            yield_now();
            frames = parked_backtraces();
            s.cancel();
        });
        frames
    });
    assert_eq!(frames.len(), 1, "the main task is running, not parked");
    // Each level of `deep` returns to the same place, and the chain ended by itself.
    let same = |a: usize| frames[0].iter().filter(|&&b| a == b).count();
    assert!(frames[0].iter().any(|&a| same(a) >= 19) && frames[0].len() < 60, "{:x?}", frames[0]);
}

#[test]
fn bytes_come_back_and_a_closed_connection_ends_its_task() {
    let (send, receive) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(receive.recv().expect("an address")).expect("connect");
        let sent: Vec<u8> = (0..=250).cycle().take(1_000_000).collect();
        let mut writer = stream.try_clone().expect("clone");
        let bytes = sent.clone();
        let write = std::thread::spawn(move || {
            writer.write_all(&bytes).expect("write");
            writer.shutdown(std::net::Shutdown::Write).expect("shutdown");
        });
        let mut back = Vec::new();
        stream.read_to_end(&mut back).expect("read");
        write.join().expect("the writer");
        assert!(back == sent);
    });
    run(config(2), || {
        let listener = Listener::bind("127.0.0.1:0").expect("a port");
        send.send(listener.local_addr().expect("an address")).expect("the client waits");
        let connection = listener.accept().expect("a connection");
        scope(|s| {
            s.spawn_anywhere(|| {
                let stream = Stream::new(connection).expect("register");
                let mut buffer = [0; 1024];
                loop {
                    match stream.read(&mut buffer).expect("read") {
                        0 => break,
                        n => stream.write_all(&buffer[..n]).expect("write"),
                    }
                }
            });
        });
    });
    client.join().expect("the client");
}

#[test]
fn an_overflow_stops_at_the_guard_page() {
    use std::os::unix::process::ExitStatusExt;
    let child = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", "overflows", "--ignored"])
        .output()
        .expect("start it");
    assert!(matches!(child.status.signal(), Some(libc::SIGSEGV | libc::SIGBUS)), "{child:?}");
}

#[test]
#[ignore = "ends its process: an_overflow_stops_at_the_guard_page runs it"]
fn overflows() {
    #[inline(never)]
    #[expect(unconditional_recursion, reason = "the point")]
    fn forever(n: usize) -> usize {
        std::hint::black_box(forever(std::hint::black_box(n + 1)) + 1)
    }
    run(config(1), || scope(|s| s.spawn(|| _ = forever(0))));
}
