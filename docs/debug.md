# rok: the debugger

`src/debug/` is the debugger's controller and its DAP server (#14). There is no real process under it yet: the tests run
linked machine code in a fake one. `debug/os`, with the system calls and rok's second `unsafe` module, comes next, and
the `rok debug` command after it.

| File | Holds |
|---|---|
| `process.rs` | the trait `Process`: what the controller asks of a process |
| `map.rs` | `Program`: from addresses to functions and source lines, and back, out of the artifacts |
| `arm64.rs` | where an instruction can go next |
| `controller.rs` | breakpoints, steps, the call stack |
| `dap.rs` | the Debug Adapter Protocol over two streams |
| `json.rs` | JSON, until the command line's (#28) is on main |

## The process

One thread makes every call, as ptrace demands; only `Pause` is for others. This is how each part would be done. The
first three columns are from the systems' documentation and headers, and **nothing in them has been tried yet**.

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
| `run` past a breakpoint | step that thread alone, then `task_resume` | the same, then `PTRACE_CONT` for each | `vCont;c`; some stubs want the step first |
| `wait` | `mach_msg` on the exception port | `waitpid(-1, __WALL)` | the next stop reply |
| `Pause` | a message to the port `wait` reads, then `task_suspend` | `tgkill` with `SIGSTOP`, which any thread may send | the byte 0x03 |

What this asks of the trait:

- **The process owns the way a breakpoint is made,** and hides it: `read` gives the program's own bytes. A trap
  instruction needs an instruction cache flush and a way past itself. A breakpoint register needs neither, but there are few.
- **`run(pass)` names the thread that goes past a breakpoint.** Only the controller knows whether a stop was shown to the
  user. After a pause nobody is let past, so a breakpoint that was just reached still counts.
- **`step` runs one thread alone,** so no other thread slips past a breakpoint that is out for a moment.
- **`wait` returns one stop,** and drops one whose breakpoint has been cleared meanwhile.
- **A GPU** fits with more `Space`s, a `ThreadId` for each group of lanes, and `Unsupported` for what it can't do. A step then
  works with breakpoints alone, since it needs `step` only in a prologue and at a jump through a register. `Registers` is for
  aarch64 and would need a second form.

## How a step works

**A step puts a breakpoint on every way out of the line, and lets the program run.** It follows the function's code from the
current instruction, by the artifact's bytes, through branches that stay on the line. So it takes one stop, however many
instructions, loops and calls the line has. Single steps would take one stop each.

- **Which activation?** Each of these breakpoints counts only with the right frame pointer, so recursion and other threads
  don't end a step. That is known in advance and takes no memory read: a callee's frame pointer is the caller's less the
  caller's `frame_size`, as `Prologue` lays frames out.
- **Step over** goes to the first instruction of the same activation that is on another line. When the function returns, it
  stops in the caller, at the instruction after the call, even in the middle of a line. The returned value is still in x0
  there.
- **Step in** also stops where the body of a function that this line calls starts, after its prologue. The linker's
  relocations name the callee, wherever a patch has moved it. A call through a register is run to and followed.
- **Step out** stops where the caller goes on.
- **Code without source,** such as the runtime's and the system's, is run through. A return into it goes on to the next
  caller that has source. From `main`, a step out runs to the end.
- **In a prologue,** a step goes to the start of the body. In an epilogue, x29 is the caller's and x30 the return address, as
  the linker's records say.
- **A tail call** takes the function's place: step in enters it, step over and out go to the caller.
- **A breakpoint of the user's** ends any step that reaches it. A panic (`brk`) ends one too, and going on after it ends the
  program.
- **A message while the program runs** pauses it, is answered, and the program goes on with its step.

**A breakpoint's line** is the first line from the asked one on that has code, in the definition it is in. In a function of its
own a line has one address, its lowest, and never one inside the prologue. Where it was inlined, each place has one.

**The call stack** follows the frame records. A caller's x19 to x28 come from where the callees' prologues saved them. Code
that isn't rok's hides them.

**What recursion costs.** Stepping over a line that calls its own function stops, without showing it, each time an inner
activation leaves that line: once for each inner call. `fib(30)` would be over a million stops. Setting the return address of
the first callee to one that faults would make it one stop. It needs `Process` to write registers, and is not done.

**Not checked:** that the source on disk is still what was compiled.

## What #6 and the MIR must record for local variables

Nothing says where a local is, so the editor sees `Locals (not recorded yet)` and the registers. This is what is
needed, in the order of how much later work depends on it:

1. **MIR: a source variable is a thing of its own,** apart from the temporaries: name, type, the offset of its `let` or
   parameter, and the scope it belongs to. Shadowing makes names useless as keys, so each `let` needs its own number. A
   value that the compiler made has none.
2. **MIR: scopes as nested ranges,** which the structured control flow (docs/design.md, choice 1) nearly gives. The region must
   say which `let`s it holds.
3. **Back end: for each variable, a list of code ranges and a place in each:** a register, a frame slot as an offset from x29, a
   constant, or nothing. A struct can be in pieces: one place for each scalar. Offsets are from x29, not from the stack
   pointer, so that they hold for callers too.
4. **"Nothing" must be sayable.** A register is reused after a value's last use. A range that ends there makes the debugger
   say "not available", not show another's value.
5. **Callers want callee-saved registers or slots.** At a call, x0 to x18 are lost to every outer frame. A local that is only
   in one of them can't be shown there. The simplest rule for `quick`, and the one to start with: **in a debug build every
   named variable has a frame slot for its whole scope,** and the slot is written before the next line starts. Then the list has
   one entry a variable, and changing a variable in the debugger works. What it costs against the 10% that #14 allows is to
   be measured in #6.
6. **Types with a layout, by name:** fields, offsets, sizes, array lengths, and what a slice's two words mean. One table for the
   program, not one for each function. The `secret` mark must be in it, so that the debugger can hide the value (goal 18).
7. **Its place is the artifact:** `locals`, a flat array beside `source_map`, made of offsets from the definition's start and the
   artifact's start. So it is cached and patched with the code, and holds no path.

The same work should add these to the source map, which stepping lacks today:

- **Where an inlined body was called from.** A mark says whose code it is, but not from which line it was inlined. So the call
  stack has no frame for it, and step over goes into it.
- **A mark on each new statement, and one at the end of the prologue,** and a mark for `}` before the epilogue.
- **A loop's condition once, at the top.** A breakpoint takes a line's lowest address. With a second copy at the bottom, it
  would stop only once.
- **Code that belongs to no line,** such as what the compiler adds at a function's end. Today it has to borrow one.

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
reported in the console and skipped. If the length of a message can't be read, or is over 1 MiB, the next one can't be
found, so the server ends with an error. When the editor goes away without `disconnect`, a launched program is ended.

## Tests

`tests/debug.rs` runs on every host. `tests/debugger/`:

- `process.rs` is the fake: it interprets the linked file, as `tests/emulator` does, with threads, breakpoints and pauses. It
  fails a test when the controller breaks a rule of `Process`, such as leaving a breakpoint behind.
- `source.rs` makes programs: those of `tests/program` with text and marks, mixed with functions that have recursion, early
  returns, loops, calls and jumps through registers, tail calls, inlined code and panics. Some have no source, and some were
  patched and have moved.
- `reference.rs` says where an action has to stop. It runs one instruction at a time and counts calls and returns; it uses no
  breakpoint and no frame pointer.
- The model test compares the two after every random action, with random breakpoints and pauses: where the program is, all its
  registers, the whole stack with each caller's saved registers, and that no breakpoint is left. Another does it with three
  threads.
- Every message is checked against DAP's own schema (`dap-schema.json`, the part for these messages), and a field that the
  schema doesn't have is an error.

## Speed

The numbers are in [bench/README.md](../bench/README.md).
