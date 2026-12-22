# Monitoring

Monitoring is always on (#15): the compiler records what each build did, and any rok process can be read by another
process of the same user while it runs. `src/monitor` has both. No command uses them yet: `rok build` will print the
record, and `rok top` will read the processes. The sampler for compiled programs is a design, at the end.

Two rules hold for everything here:

- **Only counts, times and names of phases, queries and definitions are shown,** never a value from a program. That
  is the logging rule of [design.md](design.md), "hidden by default". No path is shown either.
- **Nothing listens,** on a network or on this machine.

## A build's record

`Recorder` times the phases of one build: read, parse, check, link and write. It adds what each kind of query did,
from the counters of [query.md](query.md), and the parts of the link, from `link::Times`. `finish` gives a
`BuildRecord`, which prints as text or as JSON:

```text
build              42.20ms  100.0%
  read              5.75µs    0.0%
  parse             9.16ms   21.7%
  check            25.67ms   60.8%
  other             7.36ms   17.4%
definitions          10526
query                asked  reused       ran   cut off    run time
  parse_file             1    0.0%         1         0     ~5.15ms
  items                  1    0.0%         1         0     ~3.28ms
  def_form           31578   66.6%     10526         0     ~8.33ms
  signature          19737   46.6%     10526         0     ~1.15ms
  resolve            10526    0.0%     10526         0     ~4.17ms
  type_check         10526    0.0%     10526         0    ~30.98ms
```

- Phases are wall time on the thread that runs the build. `other` is what is in no phase, so the lines add up.
- A query's `run time` is an estimate from one run in 64, summed over all threads, and has in it the queries it
  calls. So those lines don't add up, and with several threads one can exceed the build. The estimate can also be off
  when a program repeats itself: above, `type_check` shows more than all of `check` took on one thread. The
  likely reason is that every eighth item of that generated program is a struct, and 64 is a multiple of eight.
- A process that builds many times, such as the language server, gives `queries` the counters from before the build.

The example is one cold check of the 100k-line program in bench/README.md, which stops before the link, printed by
`cargo bench --bench monitor` (2026-12-22, 02:45 UTC, Apple M3 Max, 1-minute load 10). Its `other` is mostly freeing
the database.

**Cost.** Two clock reads a phase, one query run in 64 timed, and one thread that sleeps. Together they took 0.31%
to 0.36% of a check of 35 ms, with 95% intervals up to 0.53%. That build is too short to publish. One of 350 ms, which
does, lost 0.10% to 0.53%, with one interval up to 1.03%: likely under 1%, not shown
([bench](../bench/README.md), "Monitoring").

## Reading a process while it runs

Each process writes a small file of its own in a folder that only its user can open, `live` in rok's cache folder
(`~/Library/Caches/rok/live` on macOS, `$XDG_CACHE_HOME/rok/live` or `~/.cache/rok/live` on Linux; `ROK_CACHE` moves
it). `list` and `read` read those files. The writer never learns that it is read.

The options:

| | A file, written with `pwrite` | A file mapped into memory | A Unix socket |
|---|---|---|---|
| Needs `unsafe` | no | **yes** | no |
| Cost while nobody reads | one system call for each publication | a store for each change | a thread waiting |
| Reading | asks nothing of the process | asks nothing of the process | the process must answer: not when it is stopped, stuck or busy |
| After a crash | the last snapshot, whole | the last values, perhaps half of a change | nothing, and a socket file |
| Listens | no | no | yes, locally |

**Mapping is ruled out here: Rust has no safe way to map a file,** because another process could change the memory
under a reference. The runtime's `unsafe` module could offer it later, as a fixed table of 64-bit counters written
with atomic stores. It would save the system call, and nothing else: at ten publications of 40 counters a second
that is 28 µs of each second, by the 2.8 µs in bench/README.md. So compiled programs should use this same file and
format, and mapping isn't worth its `unsafe` unless something must be published thousands of times a second. The
reader would stay as it is, since reading a mapped file with `pread` sees the same memory.

**When.** The compiler starts a thread that waits 50 ms and then publishes every 100 ms. A shorter build ends first
and touches no file: nobody could have looked at it. The thread also means that a slow disk doesn't hold up a phase,
though the end of the build waits for a write that has begun and for the file to go: at most 100 ms, even if the
disk hangs, and the record counts it in `other`. A build that can't publish goes on, and its record says why
(`not_published`).

**The file,** format 1, little-endian:

| At | What |
|---|---|
| 0 | `rok-live`, then the version (`u32`), then four zero bytes. The same in every version |
| 16 | slot A, 16 KiB |
| 16,400 | slot B, 16 KiB |

A slot is a 64-bit FNV-1a checksum of the rest, the length of the body (`u32`) and the body: sequence number
(`u64`), process id (`u32`), compiler or program (`u8`), start and publication (nanoseconds since 1970), time since
the start and in the phase (nanoseconds, from a clock that doesn't jump), rows left out (`u32`), rows (`u32`), the
phase's name, and the rows. A row is its unit (`u8`: count or nanoseconds), value (`u64`) and name. A name is a
length (`u8`) and UTF-8.

- **Torn reads.** The writer fills the older slot, with one write. A reader takes the slot with a right checksum and
  the highest number. So a half-written slot, seen by a reader or left by a kill, costs one publication and never
  shows a mixture. If both are torn, because two publications passed during one read, the reader looks again, up to
  100 times, and then says `damaged`.
- **Dead processes.** The writer holds an exclusive lock on its file (`flock`), and the system drops it however the
  process ends. Readers try a shared one, so that they never take each other for the writer: a reader who gets it
  has found a dead process's file, and removes it. The process id in the name decides nothing, as ids are given out
  again.
- **Other users.** The folder must be a real folder, not a link, closed to others (0700), or nothing is published or
  read. A file must be plain, closed to others and owned by the folder's owner; any other is reported and stays.
  Root doesn't publish in another user's folder, nor make one there: that user could then never publish.
- **Versions.** A reader refuses another version by name (`written in format 2, and this rok reads format 1`). The
  header, the names and the lock are the same in every version, so any rok removes any dead process's file.
- **No room.** Rows that don't fit in the slot are counted, and the reader says so.

What it doesn't do: a process that runs while its cache folder is deleted is no longer seen; two processes with
different `ROK_CACHE` don't see each other; on a file system without locks nothing is published (NFS is not tried).
A program that forks without starting another program shares its lock with the child, so it seems to run for as long
as the child does. Under a file size limit (`ulimit -f`) below about 33 KB the system may kill a process that
publishes. Windows has no live view yet, only the record.

## Open

For the owner; what is there now is the first of each:

1. **The folder.** The cache folder, whose place is already decided; or `$XDG_RUNTIME_DIR` and `$TMPDIR`, which are
   cleared by themselves but are unset or different in some shells, so that two processes could miss each other.
2. **The JSON's names,** which scripts will use once a command prints it. It has a `format` number, 1.
3. **Whether the live view names the project's folder.** It doesn't. Several builds at once then differ only by
   process id.

For the query core (#5): a thread adds its counters to the database when it is done, so the live view shows the
phase and its time while `check` runs, and the query counters only after it. Adding them up every few thousand runs
would show them move.

## Sampling compiled programs: a design

Nothing here is built. The aim is stacks from every running rok program, all the time, under 1% of its run time.

**The budget decides the rate.** 1% is 10 ms of each second of a running thread. At 250 samples a second that leaves
40 µs a sample, at 1,000 only 10 µs. On macOS a sampler thread that suspends one busy thread, walks its 31 frames
and resumes it held it for 17 to 36 µs, with a median of 20 µs:

| Asked for | Samples taken a second | Time held | Work lost |
|---|---|---|---|
| 250 a second | 172 to 204 | 0.35% to 0.71% | −0.3% to 1.0% |
| 1,000 a second | 668 to 783 | 1.2% to 1.7% | 1.2% to 2.5% |

(2026-12-21, 23:32 UTC, Apple M3 Max, macOS 26.6.2, 1-minute load 9 to 10, six runs of 1.5 s each, with a C program
written for this and not kept: `thread_suspend`, `thread_get_state`, a walk by frame pointer, `thread_resume`.)

So **the proposal is at most 200 samples a second for each running thread,** and not the thousand of #15's upper
end. That is close to the limit: the time held stayed under 0.71%, and the most work lost in one run was 1.0%.
Stacks can also be deeper than these 31 frames, and one sampler thread serves every thread, whose own time isn't
counted here. So the sampler times itself, and takes fewer samples when they hold a thread for more than 0.5% of its
time. Five seconds then give a thousand samples, enough to see what takes 1% of the time. The interval varies by a
random part, so that a program that does something every 5 ms isn't always caught in the same place.

### Taking a sample

A sample is the program counter, the return addresses found by following frame pointers, up to 128 frames deep, and
which thread.

**macOS: a sampler thread** calls `thread_suspend`, `thread_get_state` and `thread_resume` on the program's own
threads. This needs no permission for the process's own threads and no signal, so it also works when rok is a guest
in another app. It uses none of the sampled thread's stack. While a thread is suspended it may hold any lock, so the
sampler must not allocate, print or lock until it has resumed it: it copies raw addresses into memory it reserved at
the start.

**Linux: a timer for each thread and a signal.** `timer_create` with the thread's CPU clock sends `SIGPROF` to that
thread (`SIGEV_THREAD_ID`), and the handler walks the stack. A thread that waits uses no CPU time and is never
woken. The kernel checks such timers on its tick, so with a tick of 250 a second a rate near that is all there is.
`perf_event_open` has the kernel walk the frame pointers and needs no signal, but many distributions and containers
forbid it, so it can't be the default. It is the one candidate for a guest on Linux, which may take no signals. This
paragraph is from documentation: nothing was tried or measured on Linux.

**The walk must never fault or loop.** It reads a frame only if its address is aligned, inside the current stack's
bounds, and higher than the one before, and stops otherwise. The bounds come from the runtime, below.

**The first frame is special.** In a prologue before `frame_at`, and in an epilogue, x29 is still the caller's, and
the return address is in x30, not in a frame. Without care the sample loses its caller. The artifacts record both
ranges (`src/artifact.rs`), so the sampler stores x30 beside the program counter, and whoever reads the sample
decides with that table, later and outside the program.

- **Code that isn't rok's,** such as libc's `write`, is in no table, and may have no frame: then only x30 names the
  rok function that called it. The reader takes x30 as the caller if it points into rok code right after a call, and
  isn't already the return address in the first frame record. When libc has made a frame, x30 may be left from a
  call that has returned, so such a caller is marked as likely, not certain.
- **On x86_64** there is no x30: a call puts the return address on the stack. Before `push rbp`, and after the
  `pop`, it is the word at rsp, and between `push rbp` and `mov rbp, rsp` the one above it. So the sampler stores
  the two words at rsp, if they are inside the stack's bounds, and the reader picks by the table. In code without a
  table it applies the same test as for x30.
- **Signed return addresses.** Libraries on arm64 Linux may sign theirs, and the signature sits in the address's top
  bits. The sampler removes it before it counts equal stacks. On macOS the review of this design found none in an
  arm64 process.

**Naming comes last, and elsewhere.** The program stores addresses. The reader turns them into definitions from the
executable's symbols and the address it was loaded at. A function patched in place while the program runs (#7) needs
one more thing: a number that goes up with each patch, stored with each sample, so that old addresses aren't read
with new names.

### Keeping and showing them

Each thread's samples go into a ring of fixed size. The sampler thread, or on Linux a thread that wakes once a
second while the program works, counts equal stacks in a table of fixed size and counts what found no room. It
publishes the definitions with the most samples in the file above. A definition's name may be shown. A reader that
wants whole stacks needs a second, larger file: a later version of the format.

**An idle program must stay idle.** When no thread runs, the sampler sleeps without a timeout, and the first thread
to run wakes it. **A short program must pay nothing:** as in the compiler, the sampler starts after 50 ms, so `hello
world` makes no thread and no file.

### Waiting tasks and small stacks

design.md lists both as undecided. The proposal:

- **The sampler never runs on a task's stack.** On macOS it has a thread. On Linux each scheduler thread gets one
  alternate signal stack (`sigaltstack`, `SA_ONSTACK`). That is one for each core, not for each task, so task stacks
  need no room for a signal frame, which can take several KiB on x86_64 with wide vector registers. Its size has to
  come from the system (`AT_MINSIGSTKSZ`), not from a constant. A library in the program that installs a handler
  without `SA_ONSTACK` would still use the task's stack; the guard page turns that into a crash, not into silent
  damage.
- **A running task is sampled like a thread,** within its own stack's bounds. The walk ends at the task's first
  frame.
- **A waiting task uses no time, so it has no samples; it has counters.** The runtime counts, for each kind of wait
  (read, write, timer, lock, another task), how many tasks wait now and how long they waited in all. Reading the
  clock twice for each wait could cost over 1% at a million switches a second, at the 20 ns a read costs
  (src/query/stats.rs). So the scheduler reads it once for each round of its loop and uses that for every task in
  the round.
- **Where tasks wait** is sampled too: once in each interval in which it ran, a scheduler picks one waiting task at
  random from its own list and walks its saved stack. The cost doesn't grow with 100,000 idle connections. It
  happens between two tasks, on the thread that owns them, so no task is woken during the walk. If schedulers may
  steal tasks (undecided), a task must be claimed for the walk as it is for running.
- **Each stack of every waiting task** is given only on request, because that cost does grow.

### What must be there from the start

These are cheap now and dear later.

The runtime (#85, #6):

1. **Every task's first frame ends the chain:** its frame record holds 0 as the caller's x29. `start` keeps an
   ordinary record, as the system's own frames are above it. Hand-assembled functions have frame records like all
   others.
2. **A record for each thread** that a sampler can find from outside: the thread's id, whether it runs rok code, and
   the bounds of the stack it is on. The records are in a list that another thread can read while threads come and
   go.
3. **An order for switching stacks:** first empty bounds, then the switch, then the new bounds. A sample in between
   sees no bounds and keeps only the program counter. That is two or three stores a switch.
4. **Interrupted calls are tried again.** On Linux a signal can end `write` early with `EINTR`. The handler asks for
   `SA_RESTART`, which doesn't cover every call. #85 already has to stop `print` from looping when `_write` fails:
   `EINTR` and a partial write are the two cases in which it must go on.
5. **A guest installs no signal handler and starts no sampler** until its host asks.
6. **More imports.** Programs may call libc only through `write`, `exit` and, by #85, a source of memory. The
   sampler also needs threads, a clock, files with locks, and the calls above. They should be imported only by
   programs that contain the sampler, and design.md has to name them.
7. **Counters are kept for each thread** and added up by the publisher, so that counting never shares a cache line.

The back end (#6):

1. **x29 is never used for anything else,** in any function, small ones included. The record is `[x29]` = the
   caller's x29 and `[x29 + 8]` = the return address. `Artifacts::push` already refuses a function without a frame.
2. **Prologue and epilogue ranges are exact,** since the first frame depends on them. A tail call is an epilogue.
3. **x29 is set in one instruction, after both words of the record are stored.** A sample between two instructions
   must never follow a half-made record.
4. **The symbols keep every definition,** private ones too, or a separate file does, in release builds as well.
   Otherwise samples have no names.
5. **Inlined calls are in the source map** once there is inlining. A walk sees only real frames.

To decide with the runtime: the rate, and whether a program can switch the sampler off. The owner has decided that
it is on in every program, and the host's choice only in a library. To measure first: the cost of a sample on Linux,
and all of it on `fib` and `sieve` once they run.
