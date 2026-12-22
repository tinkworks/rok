# rok: lightweight tasks

The owner chose tasks with their own stacks and plain blocking code over `async`, provided that a benchmark against
tokio confirms it on speed and memory ([design.md](design.md), goal 15; #57). rok can't generate such code yet, so
`spike/tasks/` tries the design in Rust with a little assembly: a context switch, stacks from `mmap`, one scheduler per
core over kqueue or epoll, and scopes that wait for their tasks or cancel them. It is a workspace of its own that rok's
crate and CI don't build.

## The answer

- **Speed: confirmed.** Requests a second and latency are within the noise of tokio's on macOS, where the kernel takes
  over 85% of the CPU time. The server's own code takes less than
  tokio's, 0.59 µs a request against 1.07, but at a fixed rate the kernel takes more, so tokio uses 5 to 11% less CPU in total.
- **Memory: not confirmed with a page for each stack.** 100,000 idle connections take 1,574 MiB on macOS against
  tokio's 163, almost 10 times as much. With Linux's 4 KiB pages it is 2.4 times.
- **Memory is close only if the compiler proves stack sizes.** Proven stacks need no guard page, so several share a
  page. At 2 KiB each, 100,000 connections take 206 MiB, 1.3 times tokio's.

So the choice holds for speed, and for memory it depends on how many tasks the compiler can size below a page. **Nobody
has measured that share:** it needs programs in rok.

## Results

An Apple M3 Max (12 performance and 4 efficiency cores, 128 GiB), macOS 26, 16 KiB pages, rustc 1.100.1, tokio 1.55.0,
2026-12-22, 00:40 to 00:46 UTC. **Other builds were running:** the 1-minute load average was 10 to 16. Each cell is the
median, with the lowest and highest in brackets; "own + kernel" gives the two medians. Servers took turns, over loopback only.

"16 KiB" and "64 KiB" stacks have a guard page. "4 KiB" and "2 KiB" are packed without one, which is safe only when the
size is proven; here it was only measured (1,472 bytes at most). "tokio, a runtime per core" doesn't move tasks between threads, as the prototype doesn't.

### An echo server

Messages of 64 bytes, a buffer of 1 KiB per connection in both, 2 server and 6 load threads, 5 rounds of 1.5 s.

`bench echo 2+6 256 0 5 1.5 KIND...`: 256 connections, each sending as soon as it has its answer:

| Server | 1,000 requests/s | p99 µs | CPU µs a request, own code | in the kernel |
|---|---|---|---|---|
| Tasks, 16 KiB | 148 (145 to 159) | 2,427 (1,984 to 2,540) | 0.59 (0.57 to 0.60) | 7.8 (7.6 to 8.2) |
| Tasks, 4 KiB | 146 (138 to 162) | 2,473 (2,194 to 2,619) | 0.58 (0.55 to 0.60) | 7.9 (7.7 to 8.6) |
| Tasks, 2 KiB | 153 (126 to 160) | 2,471 (2,109 to 2,609) | 0.57 (0.53 to 0.60) | 7.8 (7.1 to 9.8) |
| tokio | 161 (146 to 164) | 2,361 (2,001 to 2,529) | 1.07 (0.60 to 1.12) | 8.0 (7.4 to 9.0) |
| tokio, a runtime per core | 154 (142 to 163) | 2,565 (2,044 to 2,657) | 0.75 (0.71 to 0.79) | 7.8 (7.0 to 8.1) |

tokio's median is 8% above that of 16 KiB tasks, but the ranges overlap, and which server led changed between runs.

`bench echo 2+6 CONNECTIONS 50000 5 1.5 KIND...`: 50,000 requests a second at fixed times, latency from when each was due:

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
memory with page tables, not address space. The kernel's memory for sockets isn't in it, for any server.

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

Here tasks serve 22% more than tokio's usual runtime and the same as a runtime per core: the gain is from keeping tasks
on one core, not from stacks. x86_64 and io_uring weren't tried.

### What the prototype leaves out

Timers, files, name lookup, IPv6, balancing between schedulers, giving memory back, and a load that makes some cores
busier than others, which is where moving tasks as tokio does should win. Cancelling looks at every task of every
scheduler. An echo is the simplest server there is: its tasks are shallow, and the results say nothing about deep ones.

## What the compiler must provide

**1. A switch is an ordinary call.** Under the convention in [link.md](link.md), a call may lose x0 to x17, x30, v0 to
v7, v16 to v31 and the upper halves of v8 to v15. So the switch saves x19 to x28, x29, x30 and d8 to d15: 160 bytes on
the task's own stack. x18 is never touched. Saving only live registers is 6 ns faster, in a request of 8 to 13 µs, so
it isn't worth a second convention. The floating-point mode isn't saved, so rok code must not change it.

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
| A call through a pointer | The largest of the functions of that type whose address is taken; unknown if one is |
| Recursion, direct or through others | Unknown, unless a contract bounds the depth |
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
- rustc optimized the frames above. The `quick` back end's will be larger, so dev builds will use more memory.
- Nothing else may use a small stack. Signal handlers need their own (`sigaltstack`), the sampler's too.
- An edit to one function can change the size of every task that reaches it. So sizes belong in the link step or in a
  table that a patch updates, not in the code that starts a task.

**5. Cancelling, without unwinding.** Cancelling sets a flag on the scope and wakes its waiting tasks. A wait then
returns an error, now and every time after, and the task leaves by ordinary returns that drop its values. So:

- every function that can wait can fail, and the compiler must not let that error be ignored (`fails` and `?`);
- waiting for a scope to end can't be cut short, because its tasks may borrow from the waiting one. It passes the cancel on;
- a drop that waits gets the error at once, so a drop may not count on waiting.

**6. Thread-local addresses.** The compiler may keep one in a register across a wait only because a task never changes
threads. If tasks are ever moved, that ends.

## Data races

The owner, 2026-12-21: "The compiler refuses it": "a task gets its own data, data nobody changes, or data behind a lock
or channel. Checked at build time with no cost while running."

**What may cross into a task:**

- owned values, moved in: the starter can't use them any more. Not `Rc`: its count is changed without a lock;
- a shared borrow, `&`, of data that nobody changes. The type must have nothing that changes behind a `&`;
- a lock, a channel or an `Arc` of one of these.

That is one property of a type, worked out from its fields and kept with its signature, like Rust's `Send` and `Sync`.

**What second-class borrows already rule out.** A borrow can't be stored or returned. So none can travel through a
channel, sit in an `Arc`, or be a task's result, and a scope can't be kept after its block.

**What they don't cover yet,** and the borrow checker (#5) needs:

- **A task's closure outlives the call that starts it,** which no other borrowed argument does. Its borrows must last until
  the scope's block ends. Until then the starter may read that data, and may not change, move or drop it.
- **Only the function that opens the scope can lend.** `fn f(s: &Scope, x: &T)` can't let a task borrow `x`: nothing in
  its signature says that `x` outlives the scope, and rok has no lifetimes to say so. It can still pass owned data.
- **No `&mut` into a task,** as the rule is worded. Rust allows it for one task at a time. Filling two halves of
  an array in two tasks then needs owned halves or a library function made for it.
- **A lock can't return a guard,** which would be a stored borrow. It takes a closure: `counts.with(|c| ...)`.

**In the prototype** Rust's `Send` does this check. It holds also for tasks on the same scheduler, which can't
race in the processor's sense, so where a task runs stays the runtime's choice. One doc test shows that a shared `Cell` is
refused, another that a `Mutex` is accepted. That mutex blocks the whole thread: rok's must park only the task.

## Open: for the owner

1. **Is this memory acceptable?** *Recommended:* keep the choice, and make packed, proven stacks part of the
   design instead of a later improvement. The alternative is stackless tasks, which is `async` inside the compiler.
2. **Blocking calls into C.** One stops every task of its scheduler. (a) *Recommended:* C functions are taken to block
   and run on a pool of threads, unless their declaration says that they are quick; (b) the reverse. (a) is safe by
   default and costs a hand-over; (b) is fast by default and stalls when someone forgets.
3. **How many schedulers.** (a) *Recommended:* one per core the process may use, with a setting; (b) only the
   performance cores on Apple silicon. Not measured.
4. **A task that never waits.** (a) *Recommended:* tasks give way at waits only, after 128 operations that didn't have
   to wait as in tokio, plus a call for long loops, and the monitoring names a task that holds its core for long;
   (b) a check in every loop, which costs run time everywhere; (c) a timer signal, which can stop a task at any
   instruction and so needs far more from the compiler.
5. **Tasks that stay on their core.** The prototype's tasks do, and can't be moved to a core that is free.
   *Recommended:* keep that for now, and measure an uneven load before the design is final.

## What would change the answer

- **Few tasks can be sized.** If most real tasks reach recursion, C or unknown calls, macOS pays a page or more for each.
  Count it on the first real programs: #57 stays open for that number.
- **`quick`'s frames are much larger,** so that even simple tasks don't fit in 2 or 4 KiB.
- **An uneven load** makes tokio's moving of tasks matter more than its cost.

## Run it

```bash
cd spike/tasks
cargo test && cargo build --release
target/release/bench echo 2+6 256 0 5 1.5 tasks-16k tasks-4k-bare tasks-2k-bare-plain tokio tokio-percore
target/release/bench idle 100000 3 tasks-2k-bare-plain tasks-4k-bare tasks-16k tokio
target/release/bench tasks && target/release/bench depth
```

`server.rs` lists the kinds. 100,000 connections need no change to macOS: the clients choose their own local ports, from
20,000 up, and use each for several of the server's 16. They take 200,000 of the system's 491,520 open files while they run.
