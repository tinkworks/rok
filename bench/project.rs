//! What it takes to find a project's files (#108): `cargo bench --bench project`. See bench/README.md.
//!
//! A project of 10,000 files in 1,000 folders, made in cargo's target folder, or in the folder given after `--`: a new disk image
//! shows what the first time costs, when the system has none of it in memory.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rok::project::{Project, find};

const RUNS: usize = 100;
const FOLDERS: usize = 1000;
const FILES: usize = 10;

/// Folders in three levels: ten, ten in each, and nine in each of those.
fn folders() -> Vec<String> {
    let mut all = Vec::new();
    for a in 0..10 {
        all.push(format!("src/a{a}"));
        for b in 0..10 {
            all.push(format!("src/a{a}/b{b}"));
            all.extend((0..9).map(|c| format!("src/a{a}/b{b}/c{c}")));
        }
    }
    all.truncate(FOLDERS - 1);
    all.push("src".into());
    all
}

fn make(root: &Path) {
    for folder in folders() {
        fs::create_dir_all(root.join(&folder)).expect("a folder");
        for n in 0..FILES {
            fs::write(root.join(&folder).join(format!("file{n}.rok")), "").expect("a file");
        }
    }
    fs::write(root.join("rok.toml"), "name = \"large\"\nversion = \"0.1.0\"\noptimize = [\"a1.b2\", \"a3\"]\n").expect("rok.toml");
}

fn times(mut f: impl FnMut()) -> [Duration; 3] {
    let mut samples: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    samples.sort();
    [samples[0], samples[RUNS / 2], samples[RUNS * 9 / 10]]
}

fn main() {
    // `cargo bench` adds `--bench`.
    let given = std::env::args().skip(1).find(|a| !a.starts_with("--"));
    let root = given.map_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-project"), PathBuf::from);
    if !root.join("rok.toml").exists() {
        make(&root);
        println!("made {}", root.display());
    }
    let start = root.join("src/a9/b8/c0/file0.rok");
    let all = || {
        let folder = find(&start).expect("readable").expect("a project");
        let project = Project::open(&folder);
        let files = project.files();
        assert_eq!((project.problems.len(), files.problems.len(), files.modules.len()), (0, 0, FOLDERS));
        files
    };
    let t = Instant::now();
    assert_eq!(all().all().count(), FOLDERS * FILES);
    println!("the first time: {:?}", t.elapsed());
    println!("{RUNS} more: minimum, median and 90th percentile");
    let show = |what: &str, [least, middle, most]: [Duration; 3]| println!("{what:<44} {least:>10.1?} {middle:>10.1?} {most:>10.1?}");
    show("find the project, read rok.toml, list all", times(|| _ = black_box(all())));
    show("find the project", times(|| _ = black_box(find(&start))));
    let folder = find(&start).expect("readable").expect("a project");
    show("read rok.toml", times(|| _ = black_box(Project::open(&folder))));
    let project = Project::open(&folder);
    show("list all", times(|| _ = black_box(project.files())));
    let paths: Vec<_> = folders().iter().map(|f| root.join(f)).collect();
    let changed = |p: &PathBuf| fs::symlink_metadata(p).and_then(|m| m.modified()).expect("a time");
    show("ask when each folder changed, one thread", times(|| _ = black_box(paths.iter().map(changed).max())));
}
