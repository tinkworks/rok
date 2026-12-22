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

```text
rok/
  v1/                       the version of the layout and the pack format; only this user can enter
    swept                   its time is that of the last sweep
    <compiler>/             the first 32 digits of the compiler's identity
      <results>.pack        named by a hash of the names of its results
      <process>-<n>.tmp     being written
```

A change to the layout or the format is a new `v<n>`, so two versions of rok never read each other's files. The
version that adds one must also sweep the older ones.

## Packs

The 100,000-line program has 21,052 results of about 200 bytes, as the placeholders are today. A pack holds many in one file
that is written once and never changed: a header, a table that leads from the first bits of a name to its row, the
rows by name, the results (`src/cache/pack.rs`).

**Why not a file for each result.** Writing 21,052 files of 300 bytes, each under a temporary name and then renamed,
took 1.94 s and reading them 234 ms; one file with all of them took 3 to 5 ms and 0.6 to 0.9 ms (2026-12-21, 23:30
UTC, Apple M3 Max, APFS, load 6.4, a throwaway Rust program). Windows, where each file is also scanned as it is
opened, wasn't measured.

- **Reading.** A run opens every pack of its compiler. One up to 64 KiB is read whole. In a larger one the first 32
  lookups take three small reads each, and then it is read whole, so a tiny program doesn't pay for a large one's results.
- **Writing.** New results stay in memory until `Cache::flush`, at the end of a run, or until there are 16 MiB of them.
  They become one pack, written under a temporary name and renamed. A run that is killed before loses its own.
- **Merging.** The new pack takes in the smaller ones, each up to four times what is merged so far, or up to 64 KiB,
  and never beyond 64 MiB together. They are removed once the new one is in place. So a run after each of 500 edits
  leaves few packs (`packs_stay_few_however_many_runs_add_a_little`), and a result is copied few times.

**No locks between processes.** A pack appears whole, by a rename. One that is removed stays readable for those that
have it open. A run that finds a pack gone between listing and opening it lists again, because it was merged into one
that wasn't there before. Two runs that merge the same packs leave the results twice, and a later merge drops one.

**Damage.** Each row has a check of its name and its result's bytes, made for accidents; the engine then checks each
entry against its name with BLAKE3. A pack with anything wrong is read no more by that run, and its next flush
writes a new one with the results that are still whole. Nothing is synced to the disk, so a power cut can leave a
pack shorter than it was written, or with zeros in it: that is damage like any other.

## The sweep

At most once an hour, a run that wrote something adds up the packs of all compilers. If they are over the cap, 5 GiB by
default, those used longest ago go until a tenth of the cap is free. A pack's time of last use is its
modification time, which a run renews when it found something in the pack and the time is over an hour old. The sweep also
removes temporary files over an hour old, and the folders of compilers with nothing left.

It works by whole packs: a result nobody wants stays as long as others in its pack are used, or until a sweep takes the pack.

## Which compiler

A compiler's results are in a folder of their own, named by its identity (`Compiler`), whatever the engine's names
say.

- **The `rok` program** is named by a hash of its executable (`Compiler::of_this_program`). The file must be older than
  the process, by its change time, and the same before and after it is read. One that was overwritten in place or
  replaced since is an error, and that run shares nothing. A compiler that starts within 100 ms of being written shares nothing in that run either.
- **A program that has rok as a library** says which build of rok it holds (`Compiler::named`). Its own executable
  can't say: it may load rok while it runs.

The engine still puts its own hash of the executable in each name (`src/query/build_id.rs`). That one can be wrong in both
cases, which does no harm behind the folder, and costs a second hash of the file.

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

`tests/cache.rs` does the same for worktrees, threads with a cache each, and modes on the machine's own file system.

## Numbers

[bench/README.md](../bench/README.md) has them. In short, for the 100,000-line program's 21,052 results: 4 ms to write
them, 3 ms to get them all, 0.05 ms to open the cache. For one function: 0.05 ms when its results are there. With today's
placeholder queries, which cost less than a lookup, a check is slower with the cache than without.

## Open

- **The cap** and whether there is an age after which results go anyway: the owner's.
- **Large results.** Machine code and debug data may want files of their own rather than being copied in merges.
- **A process that stays**, as a language server does, sees what others wrote only when it writes something itself.
- **Network file systems** may not rename or keep removed files readable as this needs. Checks still catch wrong bytes.
