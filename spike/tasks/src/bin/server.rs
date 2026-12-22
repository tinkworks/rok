//! `server KIND THREADS LISTENERS`: an echo server on loopback. It prints its ports, answers each line on
//! stdin with its CPU time and memory, and ends when stdin does, so none outlives its benchmark.
//!
//! KIND is `tokio`, `tokio-percore`, or `tasks-16k` with the size of the stacks, and after that
//! `-bare` (no guard pages), `-plain` (all stacks start at the same place in a page), `-deep` (each task
//! once uses 40 KiB of its stack).

use std::io::Write;
use std::net::SocketAddr;

use rok_task_spike::stack::Shape;
use rok_task_spike::{Config, echo, stats};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, threads, listeners] = args.as_slice() else { panic!("server KIND THREADS LISTENERS") };
    let threads = threads.parse().expect("a number of threads");
    let listeners = listeners.parse().expect("a number of listeners");
    std::thread::spawn(|| {
        for line in std::io::stdin().lines() {
            line.expect("stdin");
            let u = stats::usage();
            say(&format!("{} {} {}", u.user, u.system, u.memory));
        }
        std::process::exit(0);
    });
    let ready = |addresses: Vec<SocketAddr>| {
        let ports: Vec<_> = addresses.iter().map(|a| a.port().to_string()).collect();
        say(&ports.join(" "));
    };
    match kind.as_str() {
        "tokio" => echo::on_tokio(threads, listeners, ready),
        "tokio-percore" => echo::on_tokio_per_core(threads, listeners, ready),
        _ => {
            let mut words = kind.split('-');
            assert_eq!(words.next(), Some("tasks"), "an unknown kind: {kind}");
            let size = words.next().and_then(|w| w.strip_suffix('k')).and_then(|n| n.parse::<usize>().ok()).expect("a size like 16k");
            let options: Vec<_> = words.collect();
            assert!(options.iter().all(|o| ["bare", "plain", "deep"].contains(o)), "an unknown option in {kind}");
            let stack = Shape { bytes: size * 1024, guard: !options.contains(&"bare") };
            let config = Config { schedulers: threads, stack, color: !options.contains(&"plain"), paint: false };
            echo::on_tasks(config, listeners, options.contains(&"deep"), ready);
        }
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).expect("stdout");
}
