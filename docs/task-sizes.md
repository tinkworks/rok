# How often can the size of a task's stack be known?

A study for [tasks.md](tasks.md) and #57. A task gets a small stack if the compiler can prove how much it needs, and a large one otherwise. That
pays off only if most tasks can be proven. rok has no programs with tasks yet, so this counts in Go and Rust programs. Measured 2026-12-22.

## The answer

**Between a third and a half, and only if rok's own library is written for it. As such programs are written today: 6 to 14% in Go and none in Rust.**

| Share of places that start a task whose stack is known | Go, 693 places | Rust, 95 kinds of task |
|---|---|---|
| A call through a pointer makes it unknown | 6% | 0% |
| The same, compiled per type: what a parameter holds is followed | 7% | 0% |
| The largest of all possible targets counts, by signature | 8% | not measured |
| The same, by what can flow there | 13% | not measured |
| Both: per type, and targets by flow | 14% | not measured |
| **Library safe,** per type, a call through a pointer still unknown | **32%** | **49%** |
| **Library safe,** targets by flow | 43% | not measured |
| **Library safe,** both | **49%** | not measured |
| The last, and what is unknown but never waits runs on the thread's own stack | 59% | not measured |

"Library safe" assumes that formatting, errors, logging, cancelling, JSON, sorting, files, sockets, encryption and text have no unknown call and no
unlimited recursion. That is optimistic: it also hides what a library calls back.

- **The tasks a server has most of are the unknown ones.** The task for an HTTP connection is unknown in every one of
  these counts, a safe library included, in Go and in Rust. Of places inside a loop, 29% are known at best.
- **Known tasks are small.** Half need 400 bytes or less, 88% fit in 2 KiB and 96% in 4 KiB, without the library's own frames.
- **The connection tasks aren't small anyway:** 4 to 8 KiB for HTTP and 8 to 16 KiB with TLS and JSON, in Go.

## What stops the size from being known in rok

| Cause | Unknown without sets of targets | With sets |
|---|---|---|
| A stored function, `Box<fn>` | yes | no: the largest of the functions of that type whose address is taken |
| A trait object, `dyn`, if rok gets them | yes | no: the largest of the types that implement it |
| A closure passed down | only where it isn't fused | no |
| Recursion, direct or through others | yes | yes, and sets add circles that never happen |
| Recursion with a stated limit | no | no: the limit times the frames |
| C | not for the task: a call into C may block, so it runs on another thread, with that thread's stack | the same |
| Values whose size is known only while running | rok has none on the stack | none |

**No cause in rok, though it is one elsewhere:** generics (one copy for each shape), dropping deep structures (a list of work,
[memory.md](memory.md)), and unwinding (a stop ends the program).

## What was counted

- **Go 1.27.5:** 16 programs with 9 to 378 places each: a VPN client, an overlay network, WireGuard, servers and clients for HTTP, gRPC, QUIC, MCP, Postgres,
  Redis and Temporal, an editor, and Go's own tools. 5 of them are small programs of ours that use a library as its users do; where a version of a dependency wasn't on the
  machine, another was used. They were built without C. A place is a `go`
  statement, or a call of a function that only wraps one. A place in several programs counts once, and is known only if it is in all of them.
  The call graphs are RTA (by signature) and VTA (by flow) from `golang.org/x/tools` 0.53.0. "Per type" is ours: it copies a function for each set of
  functions and types that its parameters hold.
- **Rust 1.100.1, optimized:** tinkworks's `reseetz` (02a1e76) and `mek` (dbf4f54). Each future given to tokio is one kind of task; 3 more are boxed futures, which can hold any body, and aren't counted. Calls, recursion and frames come
  from the machine code, so generics are compiled per type and small functions are inlined. The share for tasks without tokio's blocking calls is 34%, 21 of 62.
- An Apple M3 Max, macOS 26, load average 12 to 16. The counts don't depend on load. No program was run except one of ours, for the stacks in use.

## Which cause, and where

In Go, share of places that reach each cause:

| Cause | Direct calls only | Per type, targets by flow |
|---|---|---|
| A call through an interface | 76% | resolved |
| A call of a stored function, or one from a parameter | 62%, 61% | resolved |
| Recursion of direct calls | 46% | 81% |
| Recursion only through an indirect call | not seen | 84% |
| Reflection | under 1% | 19% |

- **First on the way** is an interface call for 61% of places. With sets it is recursion, for 85%.
- **No single library function spoils nearly all.** Several do, and nearly every task meets more than one. Making one group safe adds at most 3 points to the 14%.
  Leaving one out of a safe library costs 15 points for logging, 14 for formatting and errors, 13 for cancelling (`context`) and 10 for encryption. JSON
  costs 3 and sorting 4.
- The functions that come first most often: `Errorf` and `Sprintf` (they call a value's own `String`), `log.Printf`, `errors.Is` (it walks a chain of errors),
  cancelling a `context` (it cancels its children), `tls.Conn.Close` (a connection inside a connection) and `io.Copy`.
- **In Rust recursion is rare,** 7 of 95, and calls through pointers are what is left: 48 of 95. The search stops at such a call, so there may be more recursion behind it.

**Read by hand:** 30 random places, judged as the same task would be in rok, with a safe library.

| | Places | Known by the best count |
|---|---|---|
| Nothing unknown is left | 9 | 9 |
| Only stored functions or trait objects with a known set of targets | 7 | 4 |
| A value that wraps another of its own trait, to any depth | 3 | 1 |
| Real recursion | 11 | 0 |

So the counts are a little low: 53% by hand against 47% for the same 30. With 30 places that is 53% give or take 18. The reader had seen the tool's answer
first. Of the 11 recursions, 4 are never more than a few calls deep; the others follow data, such as JSON, a tree or nested messages.

## How large

Bytes in Go's optimized frames, longest way down, without the runtime. A rok task adds 160 for the switch, its record and its closure.

| Known places | Half | 90% | Largest | Fit in 2 KiB | In 4 KiB |
|---|---|---|---|---|---|
| Today, 97 | 272 | 800 | 12,912 | 97% | 97% |
| Library safe, its frames not counted, 339 | 400 | 2,096 | 12,784 | 88% | 96% |

Rust's frames are larger, because they hold and move futures: the 47 known kinds need 1,456 bytes at half and 16,432 at most, and the task for an HTTP connection at least 50 to 55 KiB.

What Go's stacks grew to, 1,000 connections that had one answer and wait. Go doubles a stack, so the real use is more than half of each number:

| Task | Stack |
|---|---|
| Echo | 2 KiB |
| HTTP | 8 KiB |
| HTTP with JSON and a log line | 8 KiB |
| The same with TLS | 16 KiB |

**What a task then costs,** from the page sizes and [tasks.md](tasks.md):

| | Proven, 2 KiB packed | Large, macOS (16 KiB pages) | Large, Linux (4 KiB pages) |
|---|---|---|---|
| A small task | 2.1 KiB | 16 KiB | 4 KiB |
| An HTTP connection | not proven | 16 KiB | about 8 KiB |
| HTTP with TLS and JSON | not proven | 16 KiB, perhaps 32 | 12 to 16 KiB |

So a proof saves 8 times on macOS and 2 times on Linux, for small tasks. For the others a large stack costs about what the task uses.

## What it means

**Half to two thirds of the places need a fallback,** and it serves the tasks that servers have most of. So the fallback is the main case, not the exception.

| Fallback | For | Against |
|---|---|---|
| **A large reserved stack with a guard page** | Works for every task; costs only the pages used; no check in functions | A page at least; a page once used stays; on Linux many mappings |
| Grow by copying, as Go | 2 KiB at first | Every borrow into the stack must be found and changed, and every function checks on entry |
| Run the unknown part on the thread's own stack | No memory for each task | Only for what never waits, since a task may change threads: 4 to 10 points more |
| Tasks without stacks (`async` inside) | Close to tokio's memory | A second way to compile, and recursion needs memory from the heap anyway |

**Decided, 2026-12-22: the owner keeps proven small stacks first,** as on 2026-12-21, with large ones only where there is no proof. So points 1 and 2 below are not the order; point 4
holds all the more, since the proof reaches only what the library lets it.

**Recommendation** (ours, not followed in points 1 and 2):

1. **Build the large stack first, for all tasks,** and make it good: reserve 256 KiB, touch nothing, and give back the pages below a task that waits after a deep call. That needs no proof.
2. **Then add the proof as a saving of memory** for small tasks. Nothing may depend on it to work. rok says which tasks have no proof, and why.
3. **Later, run unknown calls that never wait on the thread's own stack.** The task keeps that thread until the call returns, and after about 10 ms
   another thread takes over the waiting tasks. The list of capabilities in a function's type already says whether it can wait.
4. **Keep the library provable from the start,** with a test that fails when a public function loses its size: no indirect call and no unlimited recursion
   in formatting, errors, logging, cancelling and TLS. This raises the share most, from 14% to 49%, and is costly to add later.
5. **Count the largest of the possible targets,** not "unknown": 17 points more once the library is safe. It needs the whole program, so it belongs in the link step.
6. **Let a recursion state its limit.** It would help the 4 of 11 above. For JSON a limit of 100 levels gives a known size, but not a small one.

**The strongest argument against it:** with a page for each, 100,000 idle connections that do little take 1,574 MiB on macOS against 206 with proven stacks. rok's own HTTP
server could be written so that it can be proven, which none of these were. If the proof comes second, code that can't be proven may be everywhere by then. Point 4 is the answer to that, and only if it is really kept.

## What these programs can't tell

- **They weren't written for this.** Nobody loses anything in Go by calling through an interface. A rok programmer who sees "large stack, because of this call" may write it differently.
- **Places aren't tasks.** One place may run 100,000 times and another once. Nothing here counts how often each runs.
- **rok has no `context`, no interfaces in every signature and no reflection.** "Library safe" imitates that; nothing proves that such a library can be written.
- **C:** these programs hardly call it, so nothing here says how often rok programs will.
- **Go's sets are too large,** so its share of recursion is too. Go's frames are neither `quick`'s nor Cranelift's, and `quick`'s are probably larger.
- The limit of the count per type, 60 copies of a function, made no difference where we tried 600 (two programs).
- **Not measured:** giving pages back, handing over after 10 ms, and many stacks with guard pages on Linux, where each takes two mappings and the usual limit for a process is
  65,530 (not checked here). That limit has to be checked before 100,000 large stacks are promised there.
