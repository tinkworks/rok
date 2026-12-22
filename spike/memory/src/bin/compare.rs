//! `compare ROUNDS [PROGRAM...]` builds `program` with each allocator, runs all of them in turns, so that a busy machine
//! hits them alike, and prints the medians.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, exit};

const ALLOCATORS: [&str; 5] = ["system", "lists", "pages", "arena", "mimalloc"];
const PROGRAMS: [&str; 7] = ["compiler 1", "compiler 2", "server 1", "server 2", "tool 1", "trees 1", "trees 2"];

fn build(allocator: &str) -> PathBuf {
    let here = env!("CARGO_MANIFEST_DIR");
    let target = format!("{here}/target/{allocator}");
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--release", "--quiet", "--locked", "--bin", "program", "--target-dir", &target]);
    if allocator != "system" {
        cargo.args(["--features", allocator]);
    }
    if !cargo.current_dir(here).status().is_ok_and(|s| s.success()) {
        eprintln!("compare: can't build with {allocator}");
        exit(1);
    }
    PathBuf::from(target).join("release/program")
}

fn main() {
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().map_or(7, |a| a.parse().expect("ROUNDS is a number"));
    let only: Vec<String> = args.collect();
    let programs: Vec<&str> = PROGRAMS.into_iter().filter(|p| only.is_empty() || only.iter().any(|o| p.starts_with(o.as_str()))).collect();
    assert!(rounds > 0 && !programs.is_empty(), "nothing to run");
    let built: Vec<PathBuf> = ALLOCATORS.iter().map(|a| build(a)).collect();
    // By what is measured, the program and the allocator.
    let mut all: BTreeMap<(String, usize, usize), Vec<f64>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for _ in 0..rounds {
        for (p, program) in programs.iter().enumerate() {
            let mut sums = Vec::new();
            for (a, path) in built.iter().enumerate() {
                let out = Command::new(path).args(program.split(' ')).output().expect("the program starts");
                assert!(out.status.success(), "{program} with {} failed", ALLOCATORS[a]);
                for line in String::from_utf8(out.stdout).expect("text").lines() {
                    let (what, n) = line.split_once(": ").expect("a name and a number");
                    if what == "sum" {
                        sums.push(n.to_string());
                        continue;
                    }
                    if !order.iter().any(|o| o == what) {
                        order.push(what.to_string());
                    }
                    all.entry((what.to_string(), p, a)).or_default().push(n.parse().expect("a number"));
                }
            }
            assert!(sums.windows(2).all(|w| w[0] == w[1]), "{program}: the allocators don't agree: {sums:?}");
        }
    }
    println!("medians of {rounds}");
    for what in &order {
        println!("\n| {what} | {} |\n|{}", ALLOCATORS.join(" | "), "---|".repeat(ALLOCATORS.len() + 1));
        for (p, program) in programs.iter().enumerate() {
            let mut cells = Vec::new();
            for a in 0..ALLOCATORS.len() {
                if let Some(v) = all.get_mut(&(what.clone(), p, a)) {
                    v.sort_by(f64::total_cmp);
                    cells.push(format!("{:.1}", v[v.len() / 2]));
                }
            }
            if !cells.is_empty() {
                println!("| {program} | {} |", cells.join(" | "));
            }
        }
    }
}
