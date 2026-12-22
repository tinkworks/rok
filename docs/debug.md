# rok: the debugger

`src/debug/` is the debugger's controller and its DAP server (#14). There is no real process under it yet: the tests run
linked machine code, a program that rok compiled included, in a fake one. `debug/os`, with the system calls and rok's second `unsafe` module, comes next, and
the `rok debug` command after it.

| File | Holds |
|---|---|
| `process.rs` | the trait `Process`: what the controller asks of a process |
| `map.rs` | `Program`: from addresses to functions and source lines, and back, out of the artifacts |
| `arm64.rs` | where an instruction can go next |
| `controller.rs` | breakpoints, steps, the call stack |
| `dap.rs` | the Debug Adapter Protocol over two streams |

## The process

One thread makes every call, as ptrace demands; only `Pause` is for others. This is how each part would be done. The
columns are from the systems' documentation and headers, and **nothing in them has been tried yet**.

| `Process` | macOS, arm64 | Linux, arm64 | A remote stub (GDB's protocol) |
|---|---|---|---|
| start stopped | `posix_spawn` with `POSIX_SPAWN_START_SUSPENDED`, then `task_for_pid` | `fork`, `PTRACE_TRACEME`, `execve` | the stub does it |
| attach | `task_for_pid`, `task_suspend` | `PTRACE_SEIZE` and `PTRACE_INTERRUPT` for each thread | `vAttach` |
| `slide` | the first executable region, `mach_vm_region` | `/proc/PID/maps` | `qProcessInfo`, `qMemoryRegionInfo` |
| `registers` | the exception message can carry them; else `thread_get_state` | `PTRACE_GETREGSET` | in the stop reply, or `g` |
| `read` | `mach_vm_read_overwrite` | `process_vm_readv` or `/proc/PID/mem` | `m` |
| `write_code` and trap instructions | `mach_vm_protect` with `VM_PROT_COPY`, `mach_vm_write`, protect again | `/proc/PID/mem` or `PTRACE_POKETEXT` | `M`, `Z0`, `z0` |
| a breakpoint register instead | `ARM_DEBUG_STATE64` of every thread | `NT_ARM_HW_BREAK` of every thread | `Z1`, `z1` |
| `step` | the single-step bit in `ARM_DEBUG_STATE64`, the other threads suspended | `PTRACE_SINGLESTEP` for one thread | `vCont;s:THREAD` |
| `run` past a breakpoint | step alone each thread in `pass` that stands at one, then `task_resume` | the same, then `PTRACE_CONT` for each | `vCont;c`; some stubs want the step first |
| `wait` | `mach_msg` on a port set: the exception port, and a dead-name notification for the task's port, since a normal end is no exception | `waitpid(-1, __WALL)` | the next stop reply |
| how it ended | `waitpid` if rok started it. If it was attached to, the system doesn't say: `Exit::Unknown` | the same `waitpid`, attached or not | in the stop reply |
| an exception passed on | reply to its message with `KERN_FAILURE`: the system makes the signal of it | the signal's number in `PTRACE_CONT` | `vCont;C` with the signal |
| a signal that is no fault | ask only for the exceptions that are faults and traps; the rest never comes | `PTRACE_CONT` with it, and wait again | `QPassSignals` |
| `Pause` | a message to the port `wait` reads, then `task_suspend` | `tgkill` with `SIGSTOP`, which any thread may send | the byte 0x03 |

What this asks of the trait:

- **The process owns the way a breakpoint is made,** and hides it: `read` gives the program's own bytes. A trap
  instruction needs an instruction cache flush and a way past itself. A breakpoint register needs neither, but there are few.
- **`run(pass)` names the threads that go past a breakpoint,** as the next section says exactly.
- **What `wait` returns is always something that a user may want to see.** Signals that are no fault never show.
- **`step` runs one thread alone,** so no other thread slips past a breakpoint that is out for a moment.
- **`wait` returns one stop,** and drops one whose breakpoint has been cleared meanwhile.
- **Clearing a breakpoint may fail, and then it is still there.** The controller remembers it, lets the program run past it, and
  tries again when it lets go of the process. A list of breakpoints that can't all be set changes nothing.
- **A GPU** fits with more `Space`s, a `ThreadId` for each group of lanes, and `Unsupported` for what it can't do. A step then
  works with breakpoints alone, since it needs `step` only in a prologue and at a jump through a register. `Registers` is for
  aarch64 and would need a second form.

### What `run` promises

`pass` holds the threads that the user was shown where they stand, and the one that acts. Only the controller knows them. Several
can stand at breakpoints at once, so it is a list: with room for one, the thread shown first would stop again at the same place
whenever another is stepped. What happens to a thread depends on where it is when `run` is called:

| The thread | In `pass` | Not in `pass` |
|---|---|---|
| stands at a breakpoint that is set | **runs that one instruction before anything else,** and has done so when `wait` returns | stops there, even if it was only paused there: the user hasn't been told |
| stands anywhere else, or waits in the system | just runs. It may not have moved when `wait` returns | the same |
| has a `Breakpoint` stop that `wait` hasn't returned | the stop is dropped, and the first row holds | a later `wait` returns it, if the breakpoint is still set |
| has a `Trap` or `Fault` that `wait` hasn't returned | stays where it is, and a later `wait` returns it | the same |
| has a `Trap` or `Fault` that `wait` has returned | runs, and the program gets the exception | the same |

So an implementation, in this order:

1. drops the `Breakpoint` stops of the threads in `pass` that it hasn't returned;
2. if a `Trap` or `Fault` is left that it hasn't returned, keeps that thread as it is, for `wait`;
3. **steps alone only the threads in `pass` whose pc is at a breakpoint that is set now.** What one of these steps ends in, a trap for example, is kept
   for `wait`, and the others are still stepped. A pause has to wait for this;
4. lets all the rest run, and passes on the exceptions that were returned.

**Why not step every thread in `pass`?** A thread that waits in the system finishes no instruction. Tried on macOS on arm64, 2026-12-22, in one process: suspend
a thread, set the single-step bit in `ARM_DEBUG_STATE64`, resume it, and wait 3 s for the exception. It came for a
thread that was running. It didn't for one that waited for a mutex, nor for one that read a pipe. After a pause `pass` holds the
threads that were shown, wherever they are. So a program that is paused at a prompt and continued would hang with the rest
of its threads suspended, and for good if one of those holds the lock. On Linux a signal interrupts the system call, but the call is
restarted, so the same is to be expected there. That wasn't tried.

At a breakpoint this can't happen as long as the instruction there is no system call. The controller sets breakpoints in rok's code, which has none:
the C library makes them. The one exception is where a call from C into rok returns to. An implementation that finds an `svc`
under a breakpoint must not step it alone: it takes the breakpoint out while all threads run, and puts it back when the thread is past it.

**Why never drop a panic?** Two threads can stop at the same moment, and `wait` returns one. If the user then goes on with the
other, dropping its panic would pass it on, and the program would end without a word.

`step` follows the same table with its one thread in `pass`, and the controller uses it only in rok's own code.

## How a step works

**A step puts a breakpoint on every way out of the line, and lets the program run.** It follows the function's code from the
current instruction, by the artifact's bytes, through branches that stay on the line. So it takes one stop, however many
instructions, loops and calls the line has. Single steps would take one stop each.

- **Which activation?** Each of these breakpoints counts only with the right frame pointer, so recursion and other threads
  don't end a step. That is known in advance: a callee's frame pointer is the caller's less the caller's `frame_size`, as
  `Prologue` lays frames out. Two activations in a row can have one frame pointer, when a caller without source calls the
  function again. So the first return into such a caller is a stop too, which isn't shown: it takes the line's breakpoints out.
- **Step over** goes to the first instruction of the same activation that is on another line. When the function returns, it
  stops in the caller, at the instruction after the call, even in the middle of a line. The returned value is still in x0
  there.
- **Step in** also stops where the body of a function that this line calls starts, after its prologue. The linker's
  relocations name the callee, wherever a patch has moved it. A call through a register is run to and followed. Only
  a function that the line itself calls counts: not one that is entered by a tail call out of code without source.
- **Step out** stops where the caller goes on.
- **Code without source,** such as the runtime's and the system's, is run through. A return into it goes on to the next
  caller that has source. From `main`, a step out runs to the end. Where a step would end in inlined code without source, at the
  start of a body for example, it goes on to the next line.
- **A failing check** ends a step in the panic. The checks of a function share one call of the runtime for each kind of failure
  ([codegen.md](codegen.md)). That call is of no line, so nothing stops there, and the stack shows where the function starts. The
  message has the place.
- **In a prologue,** a step goes to the start of the body. In an epilogue, x29 is the caller's and x30 the return address, as
  the linker's records say.
- **A tail call** takes the function's place: step in enters it, step over and out go to the caller.
- **A breakpoint of the user's** ends any step that reaches it, whichever thread does. A panic (`brk`) ends one too, and going on after it ends the
  program.
- **A message while the program runs** pauses it, is answered, and the program goes on with its step.

**A breakpoint's line** is the first line from the asked one on that has code, in the definition it is in. In a function of its
own a line has one address, its lowest, and never one inside the prologue. Where it was inlined, each place has one.

**The call stack** follows the frame records. A caller's x19 to x28 come from where the callees' prologues saved them. Code
that isn't rok's hides them.

**What recursion costs.** Stepping over a line that calls its own function stops, without showing it, each time an inner
activation leaves that line: once for each inner call. `fib(30)` would be over a million stops. Setting the return address of
the first callee to one that faults would make it one stop. It needs `Process` to write registers, and is not done.

**A mark names a node** of its definition's tree. The debugger parses the definition's text, when it first needs a line of it, and
takes the byte at which the node starts.

**Not checked:** that the source on disk is still what was compiled.

## What is missing to show local variables

The editor sees `Locals (not recorded yet)` and the registers. Most of what it takes is on main now, but it doesn't reach the
debugger.

**There already:**

- **Names and types.** A MIR local names the node that declares it. If that is a parameter or a `let`, the definition's text has the
  name; the rest are the compiler's own and aren't shown. Shadowing is no problem, since each `let` is another node.
- **Places.** `Quick::homes` gives each local one place from its `live` to its `dead`: one or two registers, or a slot at an offset
  from the stack pointer, which never moves in a body. So a slot can be found in any frame of the stack.
- **Callers.** A local in x0 to x7 is never live across a call, and x19 to x28 come from the callees' prologues. So every live local
  of a caller can be found, but for one case: **a failed check's call overwrites x0 and x1,** and what it calls may
  overwrite x2 to x7. A local that was there is gone when the panic is shown, just when it is wanted.

**Missing, in the order to do it:**

1. **From which byte to which.** `homes` doesn't say when a place holds its local. Registers and slots are used again after `dead`, so without
   ranges the debugger would show another variable's value. `quick` has to note the offset at each `live` and `dead`.
   A range should start at the first write, so that a `let x;` without a value isn't shown as one.
2. **A place in the artifact.** `homes` is of the last function only, and gone with the next. The artifact needs an array `locals`
   beside `source_map`: the declaring node, the place, and the ranges, from the function's start. The shared cache's `Object` needs it too,
   or a program from the cache has no locals. What it adds to the time and size of a build is to be measured.
3. **Types for the debugger.** `Layouts` knows sizes and offsets while a body is compiled, and nothing keeps them. `rok debug` runs in the
   compiler, so it can ask the queries for the type of the node, and lay it out for the program's `Target`. An
   attached program needs the same sources, or a table in the file.
4. **Moved values.** After `move _0` the local holds nothing, but its place still has the old bytes. That end is no
   `dead`, so a range has to end there too.
5. **The `secret` mark** on a type (goal 18), so that the value is hidden. The list of registers would show it all the same: a function that
   handles secrets needs a mark of its own.
6. **For failed checks,** either `quick` keeps the parameters of a function with checks out of x0 to x7 in debug builds, or the
   debugger says "lost in the failed check". The second costs nothing, and is the one to start with.

Changing a variable needs `Process` to write memory and registers, which it can't yet.

**For stepping,** two things about marks matter once a back end inlines:

- **Where an inlined body was called from.** A mark says whose code it is, not from which line it was inlined. So the call
  stack has no frame for it, and step over goes into it.
- **A loop's condition once, at the top.** A breakpoint takes a line's lowest address. With a second copy at the bottom, it
  would stop only once.

## The DAP server

`debug::run(input, output, connect)` serves one editor until it disconnects. `connect` makes the processes: the
command will pass one made with `debug/os`, and the tests pass a fake. Standard output belongs to the protocol, so the
program's own output goes through `Output`, which the editor shows in its console.

| Answered | How |
|---|---|
| `initialize` | paths only; lines and columns from 0 or 1 |
| `launch` | `program`, `args`, `cwd`, `stopOnEntry` |
| `attach` | `pid`, `stopOnEntry` |
| `setBreakpoints` | by line, also while the program runs. A condition, hit count or log message is refused |
| `setExceptionBreakpoints` | only the empty list: a panic always stops |
| `configurationDone`, `threads`, `pause`, `disconnect` | a program that was launched is ended, one that was attached to runs on |
| `continue`, `next`, `stepIn`, `stepOut` | all threads run |
| `stackTrace` | a part at a time, for deep recursion |
| `scopes`, `variables` | registers; for a caller, those that are known |

Anything else gets an error, as does a request at the wrong time. A message that isn't JSON or isn't a request is
reported in the console and skipped. A field that is `null` counts as left out. If the length of a message can't be read, or is over 1 MiB, the next one can't be
found, so the server ends with an error. When the editor goes away without `disconnect`, a launched program is ended, and one that
was attached to is stopped, freed of its breakpoints and let go. A `disconnect` that fails gets an error and can be sent again.

## Tests

`tests/debug.rs` runs on every host. `tests/debugger/`:

- `process.rs` is the fake: the machine of `tests/emulator` with threads, breakpoints and pauses. It
  fails a test when the controller breaks a rule of `Process`, such as leaving a breakpoint behind.
- `source.rs` makes programs: those of `tests/program` with text and marks, mixed with functions that have recursion, early
  returns, loops, calls and jumps through registers, tail calls, inlined code and panics. Some have no source, and some were
  patched and have moved.
- `reference.rs` says where an action has to stop. It runs one instruction at a time and counts calls and returns; it uses no
  breakpoint and no frame pointer.
- The model test compares the two after every random action, with random breakpoints and pauses: where the program is, all its
  registers, the whole stack with each caller's saved registers, and that no breakpoint is left. Another steps any of three
  threads, each with a reference of its own, so a stop that nobody told of is found. Both take 4 seeds, and more by
  `ROK_DEBUG_SEEDS=300 cargo test --test debug model`.
- Every message is checked against DAP's own schema (`dap-schema.json`, the part for these messages), and a field that the
  schema doesn't have is an error.

## Speed

The numbers are in [bench/README.md](../bench/README.md).
