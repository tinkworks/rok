# rok: lightweight tasks

The owner chose tasks with their own stacks and plain blocking code over `async`, provided that a benchmark against
tokio confirms it on speed and memory ([design.md](design.md), goal 15; #57). rok has no tasks yet, so
`spike/tasks/` tries the design in Rust with a little assembly: a context switch, stacks from `mmap`, one scheduler per
core over kqueue or epoll, and scopes that wait for their tasks or cancel them. It is a workspace of its own that rok's
crate and CI don't build. Nor does anything watch its `Cargo.lock` for advisories, so the folder should go when #57 closes.

What the owner decided is marked so; everything else here is a proposal.

## The answer

- **Speed: confirmed on arm64 Linux in a virtual machine,** where the servers' threads were full: tasks serve as much as tokio with a runtime per core, and
  22% more than its usual runtime. **On macOS requests a second show nothing:** the system's loopback is full before
  the servers differ. What can be compared there is CPU time.
- **CPU time: mixed.** The kernel takes over 85% of it on macOS. The server's own code takes less than tokio's, 0.55 µs a
  request against 1.00 with two threads. But at a fixed rate the kernel takes more, so there **tokio uses 5 to 11% less CPU in total.**
- **Memory: not confirmed with a page for each stack.** 100,000 idle connections take 1,574 MiB on macOS against
  tokio's 163, almost 10 times as much. With Linux's 4 KiB pages it is 2.4 times.
- **Memory is close only if the compiler proves stack sizes.** Proven stacks need no guard page, so several share a
  page. At 2 KiB each, 100,000 connections take 206 MiB, 1.3 times tokio's.

The owner decided, 2026-12-21: small stacks where the size is proven, large ones elsewhere,
and rok can say which tasks need a large one and why. So memory depends on how many tasks the compiler can size below a page.
In Go programs that share is 6 to 14% today and in two Rust services none, and 32 to 49% in both with a library written for it
([task-sizes.md](task-sizes.md)). In rok nobody can measure it yet.

## Results

An Apple M3 Max (12 performance and 4 efficiency cores, 128 GiB), macOS 26, 16 KiB pages, rustc 1.100.1, tokio 1.55.0,
2026-12-22, 00:40 to 00:46 UTC, but for the runs at full speed. **Other builds were running:** the 1-minute load average was 10 to 16. Each cell is the
median, with the lowest and highest in brackets; "own + kernel" gives the two medians. Servers took turns, over loopback only.

"16 KiB" and "64 KiB" stacks have a guard page. "4 KiB" and "2 KiB" are packed without one, which is safe only when the
size is proven; here it was only measured (1,472 bytes at most). "tokio, a runtime per core" doesn't move tasks between threads, as the prototype doesn't.

### An echo server

Messages of 64 bytes, a buffer of 1 KiB per connection in both, rounds of 1.5 s.

At full speed: 256 connections, each sending as soon as it has its answer. Run again at 12:30 UTC with no other build running,
load 3 to 4. `bench echo 1+8 256 0 5 1.5 KIND...`, one server thread and 8 load threads:

| Server | 1,000 requests/s | p99 µs | CPU µs a request, own code | in the kernel | Server threads busy |
|---|---|---|---|---|---|
| Tasks, 16 KiB | 190 (164 to 202) | 2,024 (1,873 to 2,032) | 0.33 (0.31 to 0.33) | 4.7 (4.4 to 5.6) | 0.96 of 1 |
| Tasks, 2 KiB | 184 (181 to 194) | 1,981 (1,916 to 2,227) | 0.34 (0.32 to 0.35) | 4.9 (4.6 to 4.9) | 0.96 of 1 |
| tokio | 184 (174 to 194) | 2,026 (1,918 to 2,354) | 0.43 (0.43 to 0.44) | 4.8 (4.5 to 5.1) | 0.96 of 1 |
| tokio, a runtime per core | 188 (180 to 198) | 2,004 (1,864 to 2,196) | 0.37 (0.36 to 0.39) | 4.8 (4.4 to 5.0) | 0.96 of 1 |

`bench echo 2+6 256 0 3 1.5 KIND...`, two server threads and 6 load threads:

| Server | 1,000 requests/s | p99 µs | CPU µs a request, own code | in the kernel | Server threads busy |
|---|---|---|---|---|---|
| Tasks, 16 KiB | 177 (176 to 180) | 1,713 (1,688 to 1,822) | 0.55 (0.55 to 0.55) | 6.3 (6.1 to 6.5) | 1.23 of 2 |
| tokio | 179 (177 to 182) | 1,704 (1,687 to 1,805) | 1.00 (0.98 to 1.06) | 6.2 (6.2 to 6.4) | 1.32 of 2 |
| tokio, a runtime per core | 173 (171 to 175) | 1,717 (1,670 to 2,505) | 0.81 (0.80 to 0.83) | 6.4 (6.4 to 6.6) | 1.26 of 2 |

**Both tables show a limit that all servers share,** so equal requests a second and p99 prove nothing about the servers:

- Two threads serve no more than one, and are a third idle or more.
- **The limit is in the kernel, not in the clients.** The load threads used 1.5 cores of 6 or 8. `kernel_task` used 3 to 5% of a core
  before the runs and 102 to 109% while they ran. Two servers at once, each with its own clients (`1+4 128 0 2 1.5`, twice),
  served 185,000 requests a second together both times, where one alone served 215,000 and 222,000 (the better of two rounds each). So all loopback traffic seems to go
  through one kernel thread; which one, we didn't look up.
- With one server thread the server is full too, but so is that kernel thread. So this run doesn't settle it either. The Linux run below does.

`bench echo 2+6 CONNECTIONS 50000 5 1.5 KIND...`: 50,000 requests a second at fixed times, far below that limit, latency from
when each was due. Taken at 00:40 UTC beside other builds:

| Server | p99 µs, 256 connections | CPU µs, own + kernel | p99 µs, 10,000 connections | CPU µs, own + kernel |
|---|---|---|---|---|
| Tasks, 16 KiB | 119 (101 to 212) | 0.75 + 12.5 | 2,038 (1,677 to 2,972) | 0.94 + 10.6 |
| Tasks, 4 KiB | 123 (108 to 329) | 0.75 + 12.9 | 2,085 (1,874 to 4,497) | 0.90 + 10.9 |
| Tasks, 2 KiB | 128 (104 to 615) | 0.76 + 13.1 | 2,244 (2,065 to 3,934) | 0.92 + 10.9 |
| tokio | 122 (107 to 150) | 1.29 + 10.5 | 2,036 (1,977 to 2,310) | 1.46 + 9.5 |
| tokio, a runtime per core | 132 (113 to 2,375) | 1.11 + 13.2 | 2,170 (1,952 to 24,698) | 1.20 + 10.9 |

**At this rate tokio uses less CPU in total:** 11.8 µs a request against 13.2, and 11.0 against 11.6. The runtime per
core shows the same as the tasks do, so it comes from the scheduler's shape, not from the stacks. A likely cause, not
checked: each thread waits in the kernel by itself, while tokio's workers share one poller.

### Memory of idle connections

`bench idle CONNECTIONS 3 KIND...`, after each connection got one answer. This is the server's physical footprint: real
memory with page tables, not address space. The server has 4 threads. The kernel's memory for sockets isn't in it, for any server.

| Server | Bytes a connection, 10,000 | 100,000 | MiB in total, 100,000 |
|---|---|---|---|
| Tasks, 2 KiB, packed | 2,181 | 2,145 | 206 |
| Tasks, 4 KiB, packed | 4,225 | 4,192 | 401 |
| Tasks, 16 KiB | 16,530 | 16,489 | 1,574 |
| Tasks, 64 KiB | 16,554 | 16,516 | 1,577 |
| Tasks, 64 KiB, each once 40 KiB deep | 49,322 | not run | not run |
| tokio | 1,696 | 1,693 | 163 |

- **A larger stack costs nothing until it is used.** A guard page takes address space only.
- **A page once used stays.** One deep call makes a task three times as expensive for the rest of its life. A tokio
  task makes that call on the thread's stack and keeps nothing.
- The gap shrinks as a task holds more: both hold the 1 KiB buffer. With small states it is widest.

### A switch and a task

`bench tasks`, ns, 9 repeats:

| What | Prototype | tokio |
|---|---|---|
| A switch that saves every register the convention keeps | 7.1 (6.9 to 8.4) | |
| A switch, inlined, that saves only live registers | 0.9 (0.7 to 1.1) | |
| Let others run, 1,000 tasks | 229 (226 to 232) | 221 (213 to 229) |
| Make and end a task, one thread | 262 (254 to 270) | 339 (330 to 348) |
| Make and end a task, four threads | 192 (183 to 202) | 381 (375 to 403) |
| Make, wait once and end, 10,000 at once, new memory: 16 KiB stacks | 1,856 (1,773 to 1,949) | 551 (531 to 558) |
| The same with 4 KiB stacks, packed | 766 (734 to 784) | |
| The same on stacks used before, 16 KiB | 610 (600 to 666) | 550 (529 to 561) |

- **A stack's first use costs about 1.2 µs,** for the page. Kept stacks avoid it.
- **Asking kqueue for events when there are none took 12.9 µs** on this Mac (0.16 µs with epoll below). Both runtimes
  ask about every 60 tasks, so that is about 200 ns of the numbers above. A scheduler for macOS should ask less often.
- The switch must not end in `ret`, which the processor predicts wrongly: 12.7 ns instead of 6.9 (the
  same benchmark, 00:35 UTC, load 7).

### arm64 Linux, 4 KiB pages

The same machine, Linux 6.12 in Docker's virtual machine, 00:46 to 00:48 UTC, 3 rounds, load average inside 1 to 5.

| Server | 1,000 requests/s | p99 µs | CPU µs, own + kernel | Bytes a connection, 10,000 idle |
|---|---|---|---|---|
| Tasks, 16 KiB | 540 (499 to 549) | 648 (637 to 753) | 0.34 + 3.4 | 4,221 |
| Tasks, 4 KiB with a guard page | 528 (520 to 593) | 725 (667 to 1,359) | 0.34 + 3.4 | 4,221 |
| Tasks, 2 KiB, packed | 545 (537 to 548) | 743 (633 to 763) | 0.31 + 3.4 | 2,170 |
| tokio | 443 (441 to 447) | 1,005 (1,000 to 1,013) | 0.30 + 4.2 | 1,794 |
| tokio, a runtime per core | 538 (533 to 554) | 678 (661 to 717) | 0.30 + 3.4 | not run |

Both of each server's threads were full: requests times CPU time is 2.0 cores. Here tasks serve 22% more than tokio's usual runtime and the same as a runtime per core: the gain is from keeping tasks
on one core, not from stacks. x86_64 and io_uring weren't tried.

### What the prototype leaves out

The bounds of the stack in use, which the sampler needs and which take two or three stores a switch
([monitor.md](monitor.md)); timers, files, name lookup, IPv6, balancing between schedulers, giving memory back, and a load that makes some cores
busier than others, which is where moving tasks as tokio does should win. Cancelling looks at every task of every
scheduler. An echo is the simplest server there is: its tasks are shallow, and the results say nothing about deep ones.

## What the compiler must provide

**1. A switch is an ordinary call.** Under the convention in [link.md](link.md), a call may lose x0 to x17, x30, v0 to
v7, v16 to v31 and the upper halves of v8 to v15. So the switch saves x19 to x28, x29, x30 and d8 to d15: 160 bytes on
the task's own stack. x18 is never touched. Saving only live registers is 6 ns faster, in a request of 5 to 14 µs, so
it isn't worth a second convention. The floating-point mode isn't saved, so a task must not change it.

**2. Frame pointers.** The switch pushes x29 and x30 first and leaves the stack pointer on them. A sampler or debugger
walks a waiting task from its saved stack pointer as it walks a running one from x29. A test does this through 20 frames.
The tool also needs a list of tasks, which each scheduler has.

**3. The first frame.** A new stack holds, from the top: the task's record, the closure it runs, and 160 bytes that
look like a parked switch. In them x29 is 0, which ends the chain, x30 is a small entry function, and x19 and x20 are
its argument and target. The entry calls the task and never returns. So a task needs no other memory.

**4. The stack's size.** `size(f)` is `f`'s frame plus the largest `size` of what it calls, from the artifacts'
frame sizes and calls. To that come the 160 bytes, the record and the closure. Three things have no such size:

| Case | What to do |
|---|---|
| A call through a pointer, `dyn` too | The largest of the functions of that type whose address is taken; unknown if one is |
| Recursion, direct or through others | Unknown, unless a contract bounds the depth. Dropping a deep structure doesn't recurse ([memory.md](memory.md)) |
| libc and other C | Unknown to us. Run it on the scheduler's large stack, for two switches |

Bytes measured on macOS and Linux, `bench depth`:

| What | macOS | Linux |
|---|---|---|
| The echo task, all of it, with its 1 KiB buffer | 1,472 | 1,456 |
| `open`, `write` and `close` | 32 | 32 |
| `malloc` and `free` | 436 | 360 |
| `snprintf` of a double | 2,016 | 3,312 |
| `localtime_r`, first call | 5,585 | 1,008 |
| `getaddrinfo`, first call | 6,016 | 7,488 |

System calls need almost nothing; the rest differs by system and version, so a measured number is no proof.

- **Known and small:** packed, no guard page. A size that is too small then damages another task's stack, so this is part
  of what makes rok memory-safe. A dev build should keep the guard page, to find a wrong size.
- **Unknown:** a large stack with a guard page, 256 KiB in the prototype. It costs what is used, a page at least.
- rustc optimized the frames above. Those of the `quick` back end are probably larger, so dev builds would use more memory.
- Nothing else may use a small stack. Signal handlers need their own (`sigaltstack`), the sampler's too.
- An edit to one function can change the size of every task that reaches it. So sizes belong in the link step or in a
  table that a patch updates, not in the code that starts a task.

**5. Cancelling, without unwinding.** Cancelling sets a flag on the scope and wakes its waiting tasks. A wait then
returns an error, now and every time after, and the task leaves by ordinary returns that drop its values. So:

- a function whose wait can be cut short lists the error, `throws Cancelled`, and its caller passes it on with `?` or handles
  it. `print` waits too, but a cancel doesn't cut it short;
- waiting for a scope to end can't be cut short, because its tasks may borrow from the waiting one. It passes the cancel on;
- a drop can't wait at all, for it can't throw and needs no capability ([memory.md](memory.md)).

Starting a task and waiting for a channel, a lock or a scope need the capability `Tasks`; a wait for a connection needs
`Net` ([capabilities.md](capabilities.md)).

**6. A task may change threads.** The owner, 2026-12-22: a task that never waits is handled as in Go. After about 10 ms another
thread takes over the waiting tasks, and the long task runs on. This isn't built or measured. So:

- **no thread-local address may stay in a register, or in the task's stack, across a wait.** Every call that may wait counts as one. The code reads
  the address again afterwards. The prototype still counts on the opposite;
- the waiting tasks of a scheduler are taken by another thread while their own is busy, so its lists need a lock or atomics;
- **a task can't wait while it has frames on its thread's own stack:** another thread could go on with it, and that stack has been used by others since. Only calls that never
  wait may borrow it.

## Data races

The owner, 2026-12-21: "The compiler refuses it": "a task gets its own data, data nobody changes, or data behind a lock
or channel. Checked at build time with no cost while running."

**What may cross into a task:**

- owned values, moved in: the starter can't use them any more. Not `Rc`: its count is changed without a lock;
- a shared borrow, `&`, of data that nobody changes. Behind a `&` nothing changes in rok ([borrow.md](borrow.md)), except in a lock
  or a channel;
- a lock, a channel or a count shared between tasks, like Rust's `Arc`, of one of these;
- a view of such data, `view struct`: it counts as a borrow of everything that its references may refer to.

That is one property of a type, worked out from its fields and kept with its signature, like Rust's `Send` and `Sync`. No
global variable changes, so a task shares only what it was given.

**What the rules for borrows already rule out.** A reference or a view can be in a variable, a parameter, a result,
another view or a closure that is only lent, and nowhere else. So none can travel through a channel or sit in an `Arc`, as long as those aren't written to take views
(`<view T>`, [generics.md](generics.md)). And a scope is only lent to its block, so it can't be kept after it.

**What the borrow checker doesn't do yet** and tasks need:

- **A task's closure outlives the call that starts it,** which no other closure that borrows does. Its borrows, also those of a view that it
  uses, must last until the scope's block ends. Until then the starter may read that data, and may not change, move or drop it.
  The record of capabilities is borrowed in the same way, so a task can't start in a `with` that ends before its scope.
- **Only the function that opens the scope can lend.** `fn f(s: &Scope, x: &T)` can't let a task borrow `x`: nothing in
  its signature says that `x` outlives the scope, and rok has no lifetimes to say so. It can still pass owned data. The same
  goes for a view among the parameters.
- **A `&mut` for one task** is safe, since nobody else can use the data until the scope ends, and borrow.md counts on it. The
  owner's words don't name it, so it is a question below. Two halves of an array need a library function that splits it.
- **A lock lends what is in it** as the `&mut` parameter of a closure, `counts.lock(|c| ...)`, and never as a result.

**In the prototype** Rust's `Send` does this check. It holds also for tasks on the same scheduler, which can't
race in the processor's sense, so where a task runs stays the runtime's choice. One doc test shows that a shared `Cell` is
refused, another that a `Mutex` is accepted. That mutex blocks the whole thread: rok's must park only the task.

## Open: for the owner

1. **Is the design final?** The condition was a benchmark on speed and memory. (a) *Recommended:* yes for tasks with their own
   stacks and no `async`, and #57 stays open for the share of tasks that can be sized; (b) wait for that share, which
   takes rok programs with tasks; (c) stackless tasks, which is `async` inside the compiler: close to tokio's memory without proofs,
   and a second way to compile every function that can wait.
2. **Calls into C** (`extern` blocks). *Decided 2026-12-22:* (a). One that blocks stops every task of its scheduler. (a) *Recommended:* C functions are taken to block
   and run on a pool of threads, unless their declaration says that they are quick; (b) the reverse. (a) is safe by
   default and costs a hand-over; (b) is fast by default and stalls when someone forgets.
3. **A task that never waits.** *Decided 2026-12-22:* another thread takes over the waiting tasks after about 10 ms (point 6). The choices
   were: (a) tasks give way at waits only, after 128 operations that didn't have
   to wait as in tokio, plus a call for long loops, and the monitoring names a task that holds its core for long;
   (b) a check in every loop, which costs run time everywhere; (c) a timer signal, which can stop a task at any
   instruction and so needs far more from the compiler.
4. **Tasks that stay on their core.** (a) *Recommended:* as in the prototype, for now, and measure an uneven load before this
   part is final; (b) move them to free cores, as tokio does. Moving takes locks or atomics in the scheduler, and what
   depends on a task keeping its thread must go. Since the decision in question 3 it has to go in any case (point 6 above).
5. **May one task change data that it borrows?** *Decided 2026-12-22:* (a). (a) *Recommended:* yes, a `&mut` may go to one task, and nobody else can use that data
   until the scope ends; (b) no: only owned data, or a lock. Both are free of races.

One scheduler per core is the owner's choice of 2026-12-21. Whether Apple's efficiency cores should count wasn't measured.

## What would change the answer

- **Few tasks can be sized.** If most real tasks reach recursion, C or unknown calls, macOS pays a page or more for each.
  Count it on the first real programs: #57 stays open for that number.
- **`quick`'s frames are much larger,** so that even simple tasks don't fit in 2 or 4 KiB.
- **An uneven load** makes tokio's moving of tasks matter more than its cost.

## Run it

```bash
cd spike/tasks
cargo test && cargo build --release
target/release/bench echo 1+8 256 0 5 1.5 tasks-16k tasks-2k-bare-plain tokio tokio-percore
target/release/bench echo 2+6 256 50000 5 1.5 tasks-16k tasks-4k-bare tasks-2k-bare-plain tokio tokio-percore
target/release/bench idle 100000 3 tasks-2k-bare-plain tasks-4k-bare tasks-16k tokio
target/release/bench tasks && target/release/bench depth
```

`server.rs` lists the kinds. 100,000 connections need no change to macOS: the clients choose their own local ports, from
20,000 up, and use each for several of the server's 16. They take 200,000 of the system's 491,520 open files while they run.
