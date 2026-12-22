//! The measurements of docs/tasks.md:
//!
//! - `bench echo SERVER+LOAD CONNECTIONS RATE ROUNDS SECONDS KIND...`: requests a second, latency and CPU time. Each
//!   round runs every kind once, in turn. RATE is requests a second, or 0 for as fast as each
//!   connection gets its answers. SERVER and LOAD are threads, such as 4+8. The last two columns say how many cores
//!   each side used: only a server whose threads are all busy can be what limits a run.
//! - `bench idle CONNECTIONS ROUNDS KIND...`: memory per connection that waits.
//! - `bench tasks`: a switch, and making and ending a task.
//! - `bench depth`: how much stack an echo task and some calls into libc use.
//!
//! The kinds are `server`'s, which must be built too.

mod load;
mod tasks;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use rok_task_spike::stats::{Usage, load as load_average, usage};

struct Server {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    ports: Vec<u16>,
}

impl Server {
    fn start(kind: &str, threads: usize) -> Self {
        let program = std::env::current_exe().expect("this program").with_file_name("server");
        let mut child = Command::new(program)
            .args([kind, &threads.to_string(), "16"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start `server`: build it too");
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("piped"));
        let mut server = Self { child, input, output, ports: Vec::new() };
        server.ports = server.line();
        server
    }

    fn line<T: std::str::FromStr>(&mut self) -> Vec<T> {
        let mut line = String::new();
        self.output.read_line(&mut line).expect("the server answers");
        assert!(!line.is_empty(), "the server ended");
        line.split_whitespace().map(|w| w.parse().ok().expect("a number")).collect()
    }

    fn usage(&mut self) -> Usage {
        self.input.as_mut().expect("open until drop").write_all(b"\n").expect("the server reads");
        let answer = self.line();
        Usage { user: answer[0], system: answer[1], memory: answer[2] }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.input.take());
        _ = self.child.wait();
    }
}

#[expect(clippy::disallowed_methods, reason = "a measurement takes a fixed time")]
fn pause(time: Duration) {
    std::thread::sleep(time);
}

/// `median (least to most)`.
fn spread(mut values: Vec<f64>, digits: usize) -> String {
    values.sort_by(f64::total_cmp);
    format!("{:.digits$} ({:.digits$} to {:.digits$})", values[values.len() / 2], values[0], values[values.len() - 1])
}

fn echo([threads, load_threads]: [usize; 2], connections: usize, rate: u64, rounds: usize, seconds: f64, kinds: &[String]) {
    let mut results: Vec<Vec<[f64; 7]>> = vec![Vec::new(); kinds.len()];
    println!("{connections} connections, rate {rate}, {rounds} rounds of {seconds} s, {threads} server and {load_threads} load threads");
    println!("load average before: {:.1}", load_average());
    for round in 0..rounds {
        for turn in 0..kinds.len() {
            let i = (round + turn) % kinds.len();
            let mut server = Server::start(&kinds[i], threads);
            let streams = load::connect(&server.ports, connections);
            let (mut before, mut after) = (Usage::default(), Usage::default());
            let (mut own_before, mut own_after) = (Usage::default(), Usage::default());
            let warm_up = Duration::from_millis(1000);
            let time = Duration::from_secs_f64(seconds);
            let latencies = load::run(streams, load_threads, rate, warm_up, time, || {
                pause(warm_up);
                (before, own_before) = (server.usage(), usage());
                pause(time);
                (after, own_after) = (server.usage(), usage());
            });
            let n = latencies.len() as f64;
            let at = |part: f64| f64::from(latencies[((n * part) as usize).min(latencies.len() - 1)]) / 1000.0;
            let cpu = |f: fn(&Usage) -> u64| (f(&after) - f(&before)) as f64;
            let cores = |from: Usage, to: Usage| (to.user + to.system - from.user - from.system) as f64 / 1e6 / seconds;
            results[i].push([
                n / seconds / 1000.0,
                at(0.5),
                at(0.99),
                cpu(|u| u.user) / n,
                cpu(|u| u.system) / n,
                cores(before, after),
                cores(own_before, own_after),
            ]);
        }
    }
    println!("load average after: {:.1}", load_average());
    println!(
        "| Server | 1,000 requests/s | p50 µs | p99 µs | CPU µs a request, user | system | server cores | load cores |\n|---|---|---|---|---|---|---|---|"
    );
    for (kind, runs) in kinds.iter().zip(&results) {
        let column = |i: usize, digits| spread(runs.iter().map(|r| r[i]).collect(), digits);
        println!(
            "| {kind} | {} | {} | {} | {} | {} | {} | {} |",
            column(0, 1),
            column(1, 0),
            column(2, 0),
            column(3, 2),
            column(4, 2),
            column(5, 2),
            column(6, 2)
        );
    }
}

fn idle(connections: usize, rounds: usize, kinds: &[String]) {
    println!("{connections} connections, {rounds} rounds, load average {:.1}", load_average());
    println!("| Server | Bytes a connection | Total MiB | Connect and echo once, s |\n|---|---|---|---|");
    for kind in kinds {
        let mut results = [const { Vec::new() }; 3];
        for _ in 0..rounds {
            let mut server = Server::start(kind, 4);
            // One connection first, so that what is made once isn't counted.
            let _first = load::connect(&server.ports, 1);
            pause(Duration::from_millis(200));
            let before = server.usage().memory;
            let start = std::time::Instant::now();
            let streams = load::connect(&server.ports, connections);
            results[2].push(start.elapsed().as_secs_f64());
            pause(Duration::from_millis(500));
            let after = server.usage().memory;
            results[0].push((after - before) as f64 / connections as f64);
            results[1].push(after as f64 / 1_048_576.0);
            drop(streams);
        }
        let [bytes, total, time] = results;
        println!("| {kind} | {} | {} | {} |", spread(bytes, 0), spread(total, 1), spread(time, 1));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let number = |i: usize| words[i].parse::<usize>().expect("a number");
    match words.as_slice() {
        ["echo", threads, _, _, _, _, _, ..] => {
            let (server, load) = threads.split_once('+').expect("threads like 4+8");
            let threads = [server, load].map(|n| n.parse().expect("a number of threads"));
            echo(threads, number(2), number(3) as u64, number(4), words[5].parse().expect("seconds"), &args[6..]);
        }
        ["idle", _, _, _, ..] => idle(number(1), number(2), &args[3..]),
        ["tasks"] => tasks::costs(),
        ["depth"] => tasks::depths(),
        _ => {
            eprintln!("bench echo SERVER+LOAD CONNECTIONS RATE ROUNDS SECONDS KIND... | idle CONNECTIONS ROUNDS KIND... | tasks | depth");
            std::process::exit(2);
        }
    }
}
