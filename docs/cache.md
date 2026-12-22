# rok: the shared cache

Results on disk, one cache for each user, shared by every worktree (`src/cache/`, #13). It is the store behind the
query engine's `Store` ([query.md](query.md), "The shared cache"), which names results, finds them and checks each
one. No command uses it yet: `rok build` will, once it exists.

Losing a result costs the time to make it again. So wherever something goes wrong, a crash, a full disk, a damaged
file or two runs in each other's way, the answer is a miss, never a wrong result and never an error that stops a build.

## Where

| | |
|---|---|
| `ROK_CACHE` | that folder, which must be an absolute path: a relative one would be another in each worktree |
| macOS | `~/Library/Caches/rok` |
| Windows | `%LOCALAPPDATA%\rok` |
| elsewhere | `$XDG_CACHE_HOME/rok`, or `~/.cache/rok` |

A relative `$XDG_CACHE_HOME` is ignored, as the XDG specification says. With neither it nor `HOME` set there is no
folder, and `cache::place` says to set `ROK_CACHE`: rok doesn't look up the user's home folder elsewhere.

```text
rok/
  v1/                       the version of the layout and the pack format; only this user can enter
    swept                   its time is that of the last sweep
    <compiler>/             the first 32 digits of the compiler's identity
      <results>.pack        named by a hash of the names of its results
      <process>-<n>.tmp     being written
```

`ROK_CACHE_SIZE` is the most the cache may take: a number of bytes, or one with a unit, such as `2GiB` or `500MB`. Unset it
is 5 GiB. `0` turns the cache off, and what is in the folder stays there. A value that can't be read is ignored with a
warning (`cache::cap` gives both). A lower limit takes effect at the next sweep.

A change to the layout or the format is a new `v<n>`, so two versions of rok never read each other's files. The
version that adds one must also sweep the older ones.

## Packs

The 100,000-line program has 21,052 results of 402 to 1,183 bytes on average, by kind. A pack holds many in one file
that is written once and never changed: a header, an index, the rows by name, the results (`src/cache/pack.rs`). The index
leads from the first bits of a name to its rows and has four more bytes of each name, so a name that isn't there is a
miss without a row being read.

**Why not a file for each result.** Writing 21,052 files of 300 bytes, each under a temporary name and then renamed,
took 1.94 s and reading them 234 ms; one file with all of them took 3 to 5 ms and 0.6 to 0.9 ms (2026-12-21, 23:30
UTC, Apple M3 Max, APFS, load 6.4, a throwaway Rust program). Windows, where each file is also scanned as it is
opened, wasn't measured.

- **Reading.** A run opens every pack of its compiler. One up to 64 KiB is read whole. In a larger one a miss takes
  two small reads and a hit four. Once a run's small reads would have read the index at 16 KiB each, it is read whole, and so
  is the pack once those of rows and results would have. So a run pays for what it looks up: a tiny program doesn't pay for a
  large one's results, and misses never bring results into memory
  (`regression_misses_never_read_the_results_into_memory`).
- **Open files.** The 64 largest packs keep their file open. Any more are opened for each read, and give misses once
  another run has merged or swept them.
- **Writing.** New results stay in memory until `Cache::flush`, at the end of a run, or until there are 16 MiB of them.
  They become one pack, written under a temporary name and renamed. A run that is killed before loses its own.
- **Merging.** The new pack takes in the smaller ones, each up to four times what is merged so far, or up to 64 KiB,
  and never beyond 64 MiB together. They are removed once the new one is in place. So a run after each of 500 edits
  leaves few packs (`packs_stay_few_however_many_runs_add_a_little`), and a result is copied few times.

**No locks between processes.** A pack appears whole, by a rename. One that is removed stays readable for those that
have it open. A run that finds a pack gone between listing and opening it lists again, because it was merged into one
that wasn't there before. Two runs that merge the same packs leave the results twice, and a later merge drops one.
Writers at once can leave a pile of packs that way, so a run that finds eight or more that would merge into one merges
them, also if it has nothing to write.

**Damage.** Each row has a check of its name and its result's bytes, made for accidents; the engine then checks each
entry against its name with BLAKE3. A pack in which a run meets anything wrong is read no more by that run, and its next flush
writes a new one with the results that are still whole; one that doesn't fit in a merge is removed without being read, as
nothing says how large it may be. Damage to the index can look like a miss until the index is read whole, which has a check of
its own. Nothing is synced to the disk, so a power cut can leave a
pack shorter than it was written, or with zeros in it: that is damage like any other.

## The sweep

At most once an hour, a run that wrote something, or was the first in an hour to use a pack, adds up the packs of all
compilers. If they are over the cap, `ROK_CACHE_SIZE`, those used longest ago go until a tenth of the cap is free. A
pack's time of last use is its modification time, which a run renews when it found something in the pack and the time
is over an hour old. The sweep also removes temporary files over an hour old, and the folders of compilers with
nothing left.

It works by whole packs: a result nobody wants stays as long as others in its pack are used, or until a sweep takes the pack.

**A full disk.** When a write fails because the disk or the user's quota is full, the run removes what it had half written,
writes nothing more, and sweeps at once, down to half of what the cache holds, those used longest ago first: whatever else
is being written needs the room more. Its own new results are lost, and the build goes on. rok doesn't stop *before* the
disk is full: the standard library can't say how much is free, and asking the system takes `unsafe` or more of a
dependency (rustix's `fs`). Until then a disk that is nearly full needs a lower `ROK_CACHE_SIZE`.

**A limit on the size of files** (`ulimit -f`) ends a process that writes past it, with `SIGXFSZ`, rather than failing the
write. So a pack's results and rows take no more than half the limit, which leaves room for its header and index, and a file
larger than the limit is refused before it is written: the results that don't fit are lost, and the run goes on
(`a_limit_on_the_size_of_files_ends_no_run`). This is about the cache alone: `rok build` still ends when its own executable
is over the limit.

## Which compiler

A compiler's results are in a folder of their own, named by its identity (`Compiler`), whatever the engine's names
say.

- **The `rok` program** is named by a hash of its executable (`Compiler::of_this_program`), and is sure that the file it
  hashes is what runs. On macOS a process knows only the path it was started by, and a version manager that moves a
  symlink or renames a folder puts another build there. So each build carries a mark: a hash of rok's sources, `Cargo.lock`,
  the Rust compiler and the flags (`build.rs`). The running program compares the mark in its memory with the one in the
  file; if they differ it shares nothing (`a_running_compiler_never_takes_another_builds_identity`).
- **Two builds with one mark** come from the same sources. The exception is a source saved while cargo was building, between
  `build.rs` and the compiler. The hash of the file still tells those apart, unless one takes the other's place between a
  process's start and its look at the file. So the file must also be older than the process, by its change time, and the
  same before and after it is read. A compiler that starts within 100 ms of being written shares nothing in that run.
- **On Linux** a process knows the file that runs, by whatever name it has now (`/proc/self/exe`), so a symlink that moves
  or a folder that is renamed changes nothing, and the file can't be changed while it runs ("text file busy", Linux 6.1).
  A file that is replaced, as cargo does by removing it and putting the new build at its name, has no name, and a run that
  hasn't read it yet shares nothing; the engine names nothing either (`a_running_compiler_never_takes_another_builds_identity`
  checks all four ways). The 100 ms rule holds here too: removing a name of a file, or adding one, changes its change time.
- **A program that has rok as a library** says which build of rok it holds (`Compiler::named`). Its own executable
  can't say: it may load rok while it runs.

The engine still puts its own hash of the executable in each name (`src/query/build_id.rs`), of a file with the right mark
too, or names nothing. It costs a second hash of the file. A program that loads rok while it runs has no mark in its own
executable, so today it shares nothing, whatever it says its build is.

## Whose

Whoever can write in the cache decides what the compiler's output is, and whoever can read it sees what was
compiled. On Unix, `Cache::open` follows the path one name at a time, and refuses the cache with a reason if

- a folder or symlink on the way belongs to neither this user nor root;
- a folder on the way can be written by others and isn't sticky, as `/tmp` is. A group with the user's own number is theirs
  alone, as Linux distributions set it up;
- the folder itself isn't this user's, or can be written by others;
- `v1` isn't a folder of this user that nobody else can enter (0700).

It makes missing folders with mode 0700 and files with 0600, and changes the mode of none that is there. A symlink of the user's own
is followed, for a cache on another disk. Access control lists aren't looked at. On Windows nothing is
checked: `%LOCALAPPDATA%` is the user's own, and a `ROK_CACHE` elsewhere is up to them.

A run looks again before each time it writes, as a cleaner may have removed the folder since and another user made it anew.

No absolute path is stored: the engine names files relative to the workspace, and the cache adds none
(`a_second_worktree_makes_no_result_again_and_no_path_is_stored`).

## Checked by

`src/cache/model.rs` runs the real code on a file system in memory, on which processes take turns by one operation at a
time. Any operation can fail, or be the last of its process with half its effect. It checks that

- two writers that merge the same packs lose nothing and hide nothing, with the turn changing hands at any two steps,
  also where an open file can't be removed;
- a run that fails or stops at any of its steps harms nothing that was there;
- in 1,000 random histories of up to three processes at once, with faults and sweeps, every result found is right, and
  everything a flush reported as written is found unless there was a sweep;
- a pack with any byte changed, cut at any length, or with zeros from any point on gives right results or none, and the
  next run heals it.

`tests/cache.rs` does the same for worktrees, threads with a cache each, and modes on the machine's own file system. Its
`processes` start the test program again as workers, real processes that open one cache at once, from worktrees with the
same and with different sources. Each gets or puts its results and fails on a wrong one, checks its sources with the cache
and without it and fails if they differ, and says what its flush wrote. In seconds, they check that
- 8 at once, three times, lose nothing that a flush wrote and leave no temporary file;
- workers killed (`SIGKILL`) after any of their steps harm nothing, and a sweep removes a temporary file an hour old but not
  one being written;
- under `ulimit -f` a run goes on, and writes no file over the limit, also if the limit is lowered once the cache is open;
- a cache whose folder is removed while they run is made again; one in a folder they can't write in gives right results and
  an error from the flush, and stays as it was (as root, who can write there, only the results are checked).

A long run is a command of its own, which prints its seed:

```bash
ROK_STRESS_SEED=101 ROK_STRESS_ROUNDS=100 ROK_STRESS_PROCESSES=16 ROK_STRESS_DIR=<a folder> \
  cargo test --profile ci --test cache -- --ignored --exact processes::stress --nocapture
```

Each round starts that many workers at once from six worktrees, a third of them killed after a random step: up to 3 ms
later, or at the next step if that comes first.
In a quarter of the rounds one has a cap of 1 to 4 MiB and a sweep due. After a round without a sweep, everything a flush said
it wrote must be found. At the end the temporary files are made an hour old, and one more run, which writes and has a sweep
due, must leave none. It makes a folder of its own in
`ROK_STRESS_DIR` (the tests' folder if unset) and removes only that.

On Linux, 2026-12-22, 15:05 to 15:13 UTC, a KVM machine of 4 Intel Xeon cores at 2.2 GHz with 3.8 GiB, Linux 6.1, as root,
three seeds (101 to 103) of 100 rounds of 16 processes on each file system, 1-minute load 5 to 20
(the runs' own processes, two file systems at a time at the end):

| File system | Runs | Killed | Flushes that wrote | Results checked, summed over the rounds without a sweep | Disk full | Temporary files seen after a round |
|---|---|---|---|---|---|---|
| ext4, the machine's disk | 4,800 | 1,282 | 3,548 | 7,511 | 0 | 0 |
| ext4 of 64 MiB, a loop device | 4,800 | 1,274 | 3,549 | 7,273 | 0 | 0 |
| tmpfs | 4,800 | 1,273 | 3,552 | 7,259 | 0 | 0 |
| overlayfs, on tmpfs | 4,800 | 1,286 | 3,544 | 7,236 | 0 | 73 |
| tmpfs of 3 MiB | 4,800 | 1,390 | 2,061 | 978 | 1,378 | 364 |

These runs counted a worker that failed by itself as killed, so they show that nothing was lost, not that no worker read a
wrong result. The test tells the two apart since. No result was lost, and after the last run no temporary file stayed. Kills landed in a write mostly where writes
are slow, on overlayfs and on the full disk. On the small file system, workers that found the disk full went on with right
results. One run of seed 103 on overlayfs once failed at the end with one temporary file left: its last run had nothing new
to write, so it didn't sweep, as above. The last run now writes.

With that told apart, the same three seeds on a Mac, 2026-12-22, 16:39 to 16:40 UTC, Apple M3 Max, APFS, 1-minute load 15 to 18:
4,800 runs, of which 1,365 were killed and 3,543 wrote. No result was wrong or lost, and no temporary file was seen.

By hand: the tests above as `nobody` too, so that a folder that can't be written is really refused; and as root, folders
`rok` and `v1` of another user and a `v1` open to others, which are refused with the reasons under "Whose". Not tried: a
full quota, as this kernel has no quotas. The model gives that error, and it is handled as a full disk.

## Numbers

[bench/README.md](../bench/README.md) has them (`cargo bench --bench cache`, 2026-12-22, Apple M3 Max, load 7.8 to 9.1, and the
same day on Linux). In
short, for 21,052 results of 200 bytes: 3.5 ms to write them, 3 ms to get them all, 0.04 ms to open the cache. For one
function: 0.05 ms when its results are there. In a cache of 2 GiB, 40 misses take 0.3 to 11 ms and 3 to 37 MB, depending on the
size of the results.

**Does it pay off?** Not yet, for either kind of result that is stored. On the 100,000-line program, one thread:

| Kind | Make one | Find one | |
|---|---|---|---|
| `resolve` | 0.5 µs | 3.8 µs | 8 times slower with the cache |
| `type_check` | 1.2 µs | 6.3 µs | 5 times slower with the cache |
| MIR | | | not measured: no query makes it yet |
| `codegen` | | | not measured: a placeholder, and not stored |

A whole check takes 34 to 36 ms without the cache and 116 to 119 ms with everything in it; on 16 threads 15 to 16 ms and 26 to 28 ms.
On Linux (bench/README.md, a KVM machine of 4 Xeon cores) it is the same: making a `resolve` takes 1.6 µs and finding one 6.4 µs,
a `type_check` 3.8 and 10.3 µs, and a whole check 128 to 133 ms without the cache and 235 to 243 ms with everything in it, on 4
threads 87 to 90 ms and 115 to 117 ms. 16 processes at once that each check the 100,000 lines are all done after 0.87 s
without a cache, 1.45 to 1.62 s with everything in it, and 2.1 to 2.2 s when they all write it.
Nearly all of that is the engine naming what was read, hashing the entry and reading it, not the store. So only a result that
takes more than about 5 µs to make is worth storing. Machine code may be one, which the `codegen` query will show. Until a
kind passes that test, a build does better without storing it.

## Open

- **An age** after which results go although there is room: the owner's.
- **Free space:** stopping before the disk is full (above).
- **Large results.** Machine code and debug data may want files of their own rather than being copied in merges.
- **A process that stays**, as a language server does, sees what others wrote only when it writes something itself.
- **Network file systems** may not rename or keep removed files readable as this needs. Checks still catch wrong bytes.
