//! What a switch and a task cost, and how deep stacks go.

use std::ffi::c_char;
use std::hint::black_box;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use rok_task_spike::net::{Listener, Stream};
use rok_task_spike::poll::Poller;
use rok_task_spike::stack::{Pool, Shape, depth, page_size, paint};
use rok_task_spike::{Config, arch, echo, run, scope, stats, yield_now};
use tokio::runtime::Builder;
use tokio::task::JoinSet;

const REPEATS: usize = 9;

/// Runs `f`, which does `count` things, `REPEATS` times after one to warm up, and prints ns for each.
fn time(name: &str, count: usize, mut f: impl FnMut()) {
    f();
    let once = |_| {
        let start = Instant::now();
        f();
        start.elapsed().as_nanos() as f64 / count as f64
    };
    println!("| {name} | {} |", super::spread((0..REPEATS).map(once).collect(), 1));
}

fn switches(
    name: &str,
    prepare: unsafe fn(*mut u8, arch::Entry, *mut u8) -> *mut u8,
    entry: arch::Entry,
    go: impl Fn(*mut *mut u8, *mut u8),
) {
    const COUNT: usize = 5_000_000;
    let mut pool = Pool::new(Shape { bytes: 65536, guard: true });
    // [this context, the other]
    let mut pair: [*mut u8; 2] = [std::ptr::null_mut(); 2];
    let pair = &raw mut pair;
    // SAFETY: the other context only switches back, and is never resumed after its stack is gone.
    unsafe {
        (*pair)[1] = prepare(pool.take(), entry, pair.cast());
        time(name, COUNT * 2, || {
            for _ in 0..COUNT {
                go(pair.cast(), (*pair)[1]);
            }
        });
    }
}

unsafe extern "C" fn back(pair: *mut u8) -> ! {
    let pair = pair.cast::<[*mut u8; 2]>();
    loop {
        // SAFETY: `switches` waits in the other context.
        unsafe { arch::switch((&raw mut (*pair)[1]).cast(), (*pair)[0]) };
    }
}

unsafe extern "C" fn back_inlined(pair: *mut u8) -> ! {
    let pair = pair.cast::<[*mut u8; 2]>();
    loop {
        // SAFETY: as in `back`.
        unsafe { arch::switch_inlined((&raw mut (*pair)[1]).cast(), (*pair)[0]) };
    }
}

fn config(schedulers: usize, bytes: usize) -> Config {
    Config { schedulers, stack: Shape { bytes, guard: bytes >= page_size() }, color: true, paint: false }
}

pub fn costs() {
    println!("load average {:.1}\n| What | ns: median (least to most) |\n|---|---|", stats::load());
    switches("A switch, every register the convention keeps", arch::prepare, back, |a, b| {
        // SAFETY: `switches` passes parked contexts.
        unsafe { arch::switch(a, b) }
    });
    switches("A switch, only live registers", arch::prepare_inlined, back_inlined, |a, b| {
        // SAFETY: `switches` passes parked contexts.
        unsafe { arch::switch_inlined(a, b) }
    });

    let poller = Poller::new().expect("a poller");
    time("A look at the poller that finds nothing", 100_000, || {
        (0..100_000).for_each(|_| poller.wait(Some(Duration::ZERO), |_| ()).expect("the poller works"));
    });

    const YIELDS: usize = 1000;
    for tasks in [10, 1000] {
        run(config(1, 16384), || {
            time(&format!("Yield, {tasks} tasks: prototype"), YIELDS * tasks, || {
                scope(|s| (0..tasks).for_each(|_| s.spawn(|| (0..YIELDS).for_each(|_| yield_now()))));
            });
        });
        let runtime = Builder::new_current_thread().enable_io().build().expect("a runtime");
        time(&format!("Yield, {tasks} tasks: tokio"), YIELDS * tasks, || {
            runtime.block_on(async {
                let mut set = JoinSet::new();
                for _ in 0..tasks {
                    set.spawn(async {
                        for _ in 0..YIELDS {
                            tokio::task::yield_now().await;
                        }
                    });
                }
                while set.join_next().await.is_some() {}
            });
        });
    }

    for threads in [1, 4] {
        let runtime = {
            let mut b = if threads == 1 { Builder::new_current_thread() } else { Builder::new_multi_thread() };
            if threads > 1 { b.worker_threads(threads) } else { &mut b }.enable_io().build().expect("a runtime")
        };
        run(config(threads, 16384), || {
            time(&format!("Make and end, 1,000 at a time, {threads} threads: prototype"), 100_000, || {
                for _ in 0..100 {
                    scope(|s| {
                        for i in 0..1000 {
                            let f = move || _ = black_box(i);
                            if threads == 1 { s.spawn(f) } else { s.spawn_anywhere(f) }
                        }
                    });
                }
            });
        });
        time(&format!("Make and end, 1,000 at a time, {threads} threads: tokio"), 100_000, || {
            let batches = async {
                for _ in 0..100 {
                    let mut set = JoinSet::new();
                    for i in 0..1000 {
                        set.spawn(async move { _ = black_box(i) });
                    }
                    while set.join_next().await.is_some() {}
                }
            };
            // On a worker, as the prototype's main task is.
            runtime.block_on(async { tokio::spawn(batches).await.expect("no panic") });
        });
    }

    for bytes in [4096, 16384, 65536] {
        alive(&format!("prototype, {} KiB stacks", bytes / 1024), || {
            let round = |_| {
                let start = Instant::now();
                scope(|s| (0..ALIVE).for_each(|_| s.spawn(yield_now)));
                start.elapsed().as_nanos() as f64
            };
            run(config(1, bytes), || [0, 1].map(round)).0
        });
    }
    alive("tokio", || {
        let runtime = Builder::new_current_thread().enable_io().build().expect("a runtime");
        [0, 1].map(|_| {
            let start = Instant::now();
            runtime.block_on(async {
                let mut set = JoinSet::new();
                for _ in 0..ALIVE {
                    set.spawn(tokio::task::yield_now());
                }
                while set.join_next().await.is_some() {}
            });
            start.elapsed().as_nanos() as f64
        })
    });
}

const ALIVE: usize = 10_000;

/// Prints the time for each of `ALIVE` tasks that are there at once, in a new runtime and in one that did it before.
fn alive(name: &str, twice: impl Fn() -> [f64; 2]) {
    let runs: Vec<_> = (0..REPEATS).map(|_| twice()).collect();
    for (i, when) in ["in a new runtime", "again"].into_iter().enumerate() {
        let times = runs.iter().map(|r| r[i] / ALIVE as f64).collect();
        println!("| Make, yield once and end, 10,000 at once, {when}: {name} | {} |", super::spread(times, 0));
    }
}

const DEEP: usize = 1 << 20;

/// How deep `f` goes on a stack of its own.
fn depth_of(name: &str, f: fn()) {
    struct Call {
        f: fn(),
        home: *mut u8,
        parked: *mut u8,
    }
    unsafe extern "C" fn call(call: *mut u8) -> ! {
        let call = call.cast::<Call>();
        // SAFETY: `depth_of` waits until this switches back, and never resumes it.
        unsafe {
            ((*call).f)();
            arch::switch(&raw mut (*call).parked, (*call).home);
        }
        unreachable!("never resumed")
    }
    let mut pool = Pool::new(Shape { bytes: DEEP, guard: true });
    let top = pool.take();
    let mut data = Call { f, home: std::ptr::null_mut(), parked: std::ptr::null_mut() };
    let data = &raw mut data;
    // SAFETY: a new stack, used by this one context, and read when that is parked for good.
    let used = unsafe {
        paint(top, DEEP);
        arch::switch(&raw mut (*data).home, arch::prepare(top, call, data.cast()));
        depth(top, DEEP) - arch::SAVED
    };
    println!("| {name} | {used} |");
}

fn echo_depth() -> usize {
    let paint = Config { paint: true, color: false, ..config(1, 65536) };
    let (send, receive) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || {
        let mut stream = TcpStream::connect(receive.recv().expect("an address")).expect("connect");
        for _ in 0..1000 {
            stream.write_all(&[7; 64]).expect("send");
            stream.read_exact(&mut [0; 64]).expect("an answer");
        }
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    send.send(listener.local_addr().expect("an address")).expect("the client waits");
    let (connection, _) = listener.accept().expect("a connection");
    let ((), deepest) = run(paint, move || {
        scope(|s| s.spawn(move || Stream::new(connection).and_then(|s| echo::echo(&s)).expect("echo")));
    });
    client.join().expect("the client");
    deepest
}

pub fn depths() {
    println!("| What | Bytes of stack |\n|---|---|");
    println!("| An echo task: its {} byte buffer, its frames, `read` and `write` | {} |", echo::BUFFER, echo_depth());
    let ((), accept) = run(Config { paint: true, color: false, ..config(1, 65536) }, || {
        scope(|s| s.spawn(|| drop(Listener::bind("127.0.0.1:0"))));
    });
    println!("| Bind and register a listener, through Rust's `std` | {accept} |");
    depth_of("`write` to /dev/null, with `open` and `close`", || {
        // SAFETY: live buffers of the sizes that are given, and strings that end in 0.
        unsafe {
            let fd = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
            libc::write(fd, b"x".as_ptr().cast(), 1);
            libc::close(fd);
        }
    });
    depth_of("`malloc` and `free` of 1 KiB and 1 MiB", || {
        // SAFETY: live buffers of the sizes that are given, and strings that end in 0.
        unsafe {
            for size in [1024, 1 << 20] {
                let memory = black_box(libc::malloc(size));
                libc::free(memory);
            }
        }
    });
    depth_of("`snprintf` of a double, `%.17g`", || {
        // SAFETY: live buffers of the sizes that are given, and strings that end in 0.
        unsafe {
            let mut text = [0 as c_char; 64];
            libc::snprintf(text.as_mut_ptr(), 64, c"%.17g".as_ptr(), black_box(1.0e300 / 3.0));
            black_box(text);
        }
    });
    depth_of("`localtime_r`, its first call", || {
        // SAFETY: live buffers of the sizes that are given, and strings that end in 0.
        unsafe {
            let mut parts: libc::tm = std::mem::zeroed();
            libc::localtime_r(&1_700_000_000, &raw mut parts);
            black_box(parts.tm_hour);
        }
    });
    depth_of("`getaddrinfo` of localhost, its first call", || {
        // SAFETY: live buffers of the sizes that are given, and strings that end in 0.
        unsafe {
            let mut list = std::ptr::null_mut();
            if libc::getaddrinfo(c"localhost".as_ptr(), std::ptr::null(), std::ptr::null(), &raw mut list) == 0 {
                libc::freeaddrinfo(list);
            }
        }
    });
    depth_of("Rust's `format!` of a float", || _ = black_box(format!("{:?}", black_box(1.0e300 / 3.0))));
}
