//! Processes that publish their counters and are read by another (docs/monitor.md), with real processes, files and
//! locks.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rok::monitor::{Malformed, Process, Publisher, ReadError, Row, Snapshot, Unit, list, read};

/// A folder for this test's own processes, not there yet.
fn folder(test: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("monitor").join(test);
    let _ = fs::remove_dir_all(&path);
    path.join("live")
}

/// A snapshot in which every number is `n`.
fn numbered(n: u64) -> Snapshot {
    let time = Duration::from_nanos(n);
    let row = |i| Row { name: format!("counter {i}"), unit: Unit::Count, value: n };
    Snapshot {
        pid: 0,
        process: Process::Program,
        phase: "run".into(),
        started: n,
        taken: n,
        elapsed: time,
        in_phase: time,
        rows: (0..300).map(row).collect(),
        left_out: 0,
    }
}

const FOLDER: &str = "ROK_TEST_MONITOR_FOLDER";

/// Not a test: the process that others start. It publishes once, says so and waits to be killed or let go.
#[test]
#[ignore = "started by the other tests"]
fn child() {
    let Some(folder) = std::env::var_os(FOLDER) else { return };
    let mut publisher = Publisher::open(Path::new(&folder)).unwrap();
    publisher.publish(&numbered(5)).unwrap();
    println!("\npublished");
    let _ = std::io::stdin().read(&mut [0]);
}

/// Killed when dropped.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // `wait` would close it, and let the child go on and tidy up in the moment before the kill ends it.
        let stdin = self.0.stdin.take();
        let _ = self.0.kill();
        let _ = self.0.wait();
        drop(stdin);
    }
}

fn start(folder: &Path) -> Running {
    let mut child = Running(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child", "--ignored", "--nocapture"])
            .env(FOLDER, folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let out = BufReader::new(child.0.stdout.take().unwrap());
    assert!(out.lines().any(|l| l.unwrap() == "published"), "it ended first");
    child
}

fn files(folder: &Path) -> usize {
    fs::read_dir(folder).unwrap().count()
}

#[test]
fn processes_are_listed_until_they_end_or_are_killed() {
    let folder = folder("processes");
    assert!(list(&folder).unwrap().running.is_empty(), "nobody has published yet");
    assert!(matches!(read(&folder, 1), Err(ReadError::Nobody)));
    let (killed, mut let_go) = (start(&folder), start(&folder));
    let ids = [killed.0.id(), let_go.0.id()];
    let listed = || list(&folder).unwrap().running.iter().map(|s| s.pid).collect::<Vec<_>>();
    let mut both = ids.to_vec();
    both.sort_unstable();
    assert_eq!(listed(), both);
    assert_eq!(read(&folder, ids[0]).unwrap(), Snapshot { pid: ids[0], ..numbered(5) });

    // Killed, it can't tidy up. What it left is no running process, and goes.
    drop(killed);
    assert_eq!(files(&folder), 2);
    assert!(matches!(read(&folder, ids[0]), Err(ReadError::Nobody)));
    assert_eq!((listed(), files(&folder)), (vec![ids[1]], 1));

    // Let go, it removes its own.
    drop(let_go.0.stdin.take());
    let_go.0.wait().unwrap();
    assert_eq!(files(&folder), 0);
}

#[test]
fn a_new_process_removes_what_a_killed_one_left() {
    let folder = folder("leftovers");
    drop(start(&folder));
    assert_eq!(files(&folder), 1);
    let mine = Publisher::open(&folder).unwrap();
    assert_eq!(files(&folder), 1);
    drop(mine);
    assert_eq!(files(&folder), 0);
}

#[test]
fn a_reader_never_sees_half_of_two_snapshots() {
    let folder = folder("torn");
    let mut publisher = Publisher::open(&folder).unwrap();
    publisher.publish(&numbered(0)).unwrap();
    let done = AtomicBool::new(false);
    let (writes, begun) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // Without a pause: far more often than any process will.
            for n in 1.. {
                if done.load(Ordering::Relaxed) {
                    return;
                }
                publisher.publish(&numbered(n)).unwrap();
                if n == 1 {
                    writes.send(()).unwrap();
                }
            }
        });
        // On a busy machine all the reading could be over before the writer's thread had a turn.
        begun.recv().unwrap();
        let mut last = 0;
        for _ in 0..2000 {
            match read(&folder, std::process::id()) {
                Ok(s) => {
                    assert_eq!(s, Snapshot { pid: s.pid, ..numbered(s.started) });
                    assert!(s.started >= last, "{} after {last}", s.started);
                    last = s.started;
                }
                // Written over faster than it can be read, each time: said, not made up.
                Err(ReadError::Malformed(Malformed::Damaged)) => {}
                Err(e) => {
                    done.store(true, Ordering::Relaxed);
                    panic!("{e}");
                }
            }
        }
        done.store(true, Ordering::Relaxed);
        assert!(last > 0, "it never read one");
    });
}

#[test]
fn a_dead_process_is_not_running_for_two_readers_at_once() {
    let folder = folder("two-readers");
    drop(Publisher::open(&folder).unwrap());
    let path = folder.join("9-0.live");
    // What a killed process leaves, with a right header and no lock.
    let left = b"rok-live\x01\0\0\0\0\0\0\0";
    let start = std::sync::Barrier::new(2);
    for _ in 0..500 {
        fs::write(&path, left).unwrap();
        mode(&path, 0o600);
        let look = || {
            start.wait();
            let listing = list(&folder).unwrap();
            (listing.running.len(), listing.unreadable.len())
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(look);
            assert_eq!((look(), other.join().unwrap()), ((0, 0), (0, 0)));
        });
        assert!(!path.exists());
    }

    // For certain: a reader stopped while it looks, whose lock is shared.
    fs::write(&path, left).unwrap();
    mode(&path, 0o600);
    let stopped = fs::File::open(&path).unwrap();
    stopped.lock_shared().unwrap();
    assert!(matches!(read(&folder, 9), Err(ReadError::Nobody)));
    assert!(!path.exists());
}

#[test]
fn an_older_file_of_this_process_does_not_take_a_newer_one_with_it() {
    let folder = folder("same-name");
    let old = Publisher::open(&folder).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    let mut new = Publisher::open(&folder).unwrap();
    new.publish(&numbered(1)).unwrap();
    drop(old);
    let me = std::process::id();
    assert_eq!(read(&folder, me).unwrap().started, 1);
    // Nor does one that can't be read hide one that can.
    let first = folder.join(format!("{me}-0.live"));
    fs::rename(&first, folder.join(format!("{me}-1.live"))).unwrap();
    fs::create_dir(&first).unwrap();
    assert_eq!(read(&folder, me).unwrap().started, 1);
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_folder_others_can_open_is_refused() {
    let folder = folder("open-folder");
    drop(Publisher::open(&folder).unwrap());
    assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
    for open in [0o755, 0o710, 0o701, 0o770] {
        mode(&folder, open);
        assert!(Publisher::open(&folder).is_err(), "{open:o}");
        assert!(matches!(list(&folder), Err(ReadError::NotPrivate)), "{open:o}");
        assert!(matches!(read(&folder, 1), Err(ReadError::NotPrivate)), "{open:o}");
    }
    mode(&folder, 0o700);
    let link = folder.with_file_name("link");
    symlink(&folder, &link).unwrap();
    assert!(Publisher::open(&link).is_err());
    assert!(matches!(list(&link), Err(ReadError::NotPrivate)));
}

#[test]
fn files_that_no_process_of_ours_made_are_reported_and_stay() {
    let folder = folder("foreign-files");
    let mut publisher = Publisher::open(&folder).unwrap();
    publisher.publish(&numbered(1)).unwrap();
    let me = std::process::id();

    fs::write(folder.join("1-0.live"), "open to others").unwrap();
    mode(&folder.join("1-0.live"), 0o644);
    symlink(folder.join(format!("{me}-0.live")), folder.join("2-0.live")).unwrap();
    fs::create_dir(folder.join("3-0.live")).unwrap();
    let made = Command::new("mkfifo").args(["-m", "600"]).arg(folder.join("4-0.live")).status().unwrap();
    assert!(made.success());
    fs::write(folder.join("notes.txt"), "not a name it gives").unwrap();

    let listing = list(&folder).unwrap();
    assert_eq!(listing.running.iter().map(|s| s.pid).collect::<Vec<_>>(), [me]);
    assert_eq!(listing.unreadable.iter().map(|(pid, _)| *pid).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert!(listing.unreadable.iter().all(|(_, e)| matches!(e, ReadError::NotPrivate)));
    drop(Publisher::open(&folder).unwrap());
    assert_eq!(files(&folder), 6);
}

#[test]
fn a_running_process_with_another_format_is_named_and_a_dead_one_goes() {
    let folder = folder("format");
    drop(Publisher::open(&folder).unwrap());
    let path = folder.join("9-0.live");
    fs::write(&path, b"rok-live\x02\0\0\0\0\0\0\0whatever format 2 holds").unwrap();
    mode(&path, 0o600);
    let file = fs::File::open(&path).unwrap();
    file.lock().unwrap();
    assert!(matches!(read(&folder, 9), Err(ReadError::Malformed(Malformed::Version(2)))));
    let listing = list(&folder).unwrap();
    assert_eq!(listing.running, []);
    assert_eq!(listing.unreadable[0].1.to_string(), "written in format 2, and this rok reads format 1");
    drop(file);
    assert!(list(&folder).unwrap().unreadable.is_empty());
    assert_eq!(files(&folder), 0, "whether a process lives is told alike in every format");
}
