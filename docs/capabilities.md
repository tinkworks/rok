# rok: what a program may touch

How a function says that it touches files, the clock or anything else outside its own data, what the compiler does with
that, and the first functions for files, arguments, time and random numbers (#113). A design: nothing of it is built.

Each rule is marked **owner** (decided, in [design.md](design.md)), **ours** (chosen here; can still change), **open** (a
question at the end; the text follows our recommendation) or **refusal** (an error now that can be allowed later without
breaking a program). The examples follow the designs for cases (#104), generics (#109) and memory (#111).

```rok
fn main() -> i64 needs Fs, Clock {
    when import_all("in", "out") {
        ok(_) -> 0
        IoError(e) -> { Out.error(f"{e}"); 1 }
    }
}

fn import_all(from: &str, to: &str) needs Fs, Clock fails IoError {
    Fs.list(from)?.each(|entry| {
        let text = Fs.read_text(&f"{from}/{entry.name}")?;
        Fs.write_text(&f"{to}/{entry.name}", &stamped(&text, Clock.date()))?;
    });
}

fn stamped(text: &str, at: Time) -> String { f"{at.seconds()} {text}" }     // lists nothing: only its arguments matter
```

## The rules

### A capability is a permission and a value

1. **A function lists what it touches after its result, before `fails`** (*owner*): `fn save(n: &Note) needs Fs, Clock fails
   IoError`. The order in the list means nothing. A name that is there twice, or that is no capability, is an error.
2. **The permission is checked while compiling.** A function may call only what needs a subset of its own list. That takes the
   signature of each callee and nothing else, so a definition is still checked by itself (*ours*).
3. **The value is passed along unseen.** A function with a list gets one hidden parameter: a pointer to a small record that
   says, for each capability, which one to use. Normally that is the system's own. It can be a narrower one, such as a single
   folder, or a fake in a test. So the same compiled function runs on all three (*ours*).
4. **The capability's name is where its functions are:** `Fs.read_text(path)`, `Clock.now()`, `Random.below(6)`, as in
   `u64.wrap(x)`. Nothing is imported, and wherever a function touches something the name is there to see and to search for
   (*open 1*). `print` is the exception.
5. **The capabilities are a fixed set that comes with rok** (*refusal*). A program's own services, such as a database, are
   ordinary values in ordinary parameters. All the names below are taken from the start, so that adding `Net` later breaks nobody.

| Name | For | When |
|---|---|---|
| `Out`, `In` | printing; the program's input | first |
| `Fs` | files and folders | first |
| `Env` | arguments, environment variables, the current folder, the number of cores | first |
| `Clock`, `Random` | the time, and sleeping; random numbers | first |
| `Net` | connections and names | with #59 |
| `Tasks` | starting tasks; waiting for a channel, a lock or a scope | with #57 |
| `Log`, `Gpu`, `Run` | logging, the GPU, starting other programs | with #65, #46, later |
| `Native` | calling a library that isn't rok, with nothing more exact to say | with #41 |

`Fs` covers reading and writing (*ours*). A separate `FsRead` would make lists longer, and can come later as a part of `Fs`
without breaking anything. Until then `Fs.read_only()` gives less while running (rule 8).

### Printing and `debug`

6. **`main` always has `Out`;** any other function that prints lists it (*owner*). `needs Out` on `main` is allowed and
   says nothing new (*ours*). What `print` needs is in the table of built-ins, so it is checked like any call.
7. **`debug(x)` needs nothing** (*owner*): it writes to the error output, a release build refuses it, and it shows a value of a
   `secret` type as `secret`. *Ours:*
   - It takes one value and gives nothing back: first numbers, `bool`s and literals, then whatever `f"…"` can show. A line is `debug at node 57 of stamped: 12`, as for a panic, and `rok run` turns the place into a file and line. So a
     line added above changes no compiled code.
   - It doesn't count as touching anything, so it doesn't stop a result from being reused, and its line is then missing.
   - The release build gives an error for each `debug` that is left, with a fix that removes it. A test shows its lines if it fails.

### Giving less

8. **`with` hands on a narrower capability** for the length of a block (*open 2*):

   ```rok
   fn unpack_all() needs Fs fails IoError {
       with Fs.folder("downloads")? {
           unpack("photos.zip")?;          // sees "downloads" as the whole disk
       }
   }
   ```

   - After `with` stands a capability's value; its type says which one it replaces. Several are separated by commas. The block gives its last value.
   - It can only narrow, except in a test (rules 23 and 24): nothing names the system's own `Fs`, so nobody inside gets back what was taken away,
     and a `with` in a `with` starts from the outer one. The function must list the capability itself.
   - `Fs.folder(path)`: only what is in that folder. A path with a leading `/`, a `..` that leaves, and a link that points outside
     fail with `BadPath`. The system checks it as it opens the file, so a link swapped at the wrong moment doesn't help.
   - `Fs.read_only()`: whatever would change something fails with `Denied`.
   - Such a value can't be kept in a variable, passed or returned (*refusal*): it would be a second way to reach files that no
     list shows. To copy between two folders, narrow to one that holds both.

### Lists stay short and right

9. **Every function writes its list, private ones too** (*owner:* types are on every signature, and functions other than `main`
   list `Out`). Working it out for private functions would mean reading the bodies of everything they call, round and round where
   they call each other, and an edit in one body would then check its callers again.
10. **One mistake is one error, and one fix.** When `save` begins to write a file, the error is at the call, in `save` only. It
    names everything on the way up that must change with it, and `rok fix` changes all of it at once:

    ```text
    error[R0501]: `save` doesn't list `Fs`, and `Fs.write_text` needs it
      notes.rok:12:5
      12 |     Fs.write_text(path, &n.text)?;
      also without it: import (4 calls), sync. They are called by `main`, which lists it.
      fix: add `Fs` to the first line of save, import and sync
    ```

    The search for callers runs only when the error is shown or fixed, as "did you mean" does.
11. **`rok fix` never adds to `main`,** nor to a trait (*ours*). What a program may touch is one short line that a person changes. If
    `main` lacks it too, the message says so, and which call wants it. An agent that applies every fix can't widen it unseen.
12. **A listed capability that nothing uses is reported, with a fix, and the program still builds** (*open 3*). `rok check`, the
    editor and `rok test` treat it as an error. `main` and a trait's methods may list more than they use.
13. **"Why does `main` need `Net`?"** is answered by the shortest chain of calls, on hovering the name and by `rok whatif` (#119).

### Closures, function values and traits

14. **A closure that is only passed down is part of the function it is written in.** What it touches, that function lists. Who
    receives it lists nothing for it:

    ```rok
    fn clean(paths: &[String]) needs Fs { paths.each(|p| Fs.remove(p) else {}); }     // `each` lists nothing
    ```

    The closure takes the hidden record from around it, as it takes any other variable. That works because it can't outlive the
    call (#110), and `each` needs no second form for closures that touch something ("Effects as Capabilities",
    [paper](https://se.cs.uni-tuebingen.de/publications/brachthaeuser20effects/)). A function's name there, `names.each(greet)`, means `|x| greet(x)`.
15. **A closure or function that is kept says in its type what it needs:** a field of type `Box<fn(&Request) -> Reply needs Net>`.
    Who calls it must list that, and it uses the *caller's* record, so it never holds a pointer to a `with` that has ended.
    Without `needs` in the type, one that touches something can't be kept. The type decides about the hidden parameter, as in rule 17. A list inside
    type arguments needs parentheses: `Pair<(fn() needs Fs, Net), i64>`.
16. **A task's closure** is like one passed down, but its borrows last until the scope ends (docs/tasks.md, #57). The record is borrowed
    in the same way, so a task can't be started inside a `with` that ends before the scope does: that is `R0307`, as for any reference.
17. **A trait's method lists the most that an `impl` may touch.** An `impl` may list less, not more. Who calls through the trait needs
    what the trait says. **Whether the hidden parameter is there depends on the trait's list alone:** if that has anything in it, `needs Self` included,
    every `impl` of the method takes the record, also one that lists nothing. So a generic body, which is made once for all types, always passes it.
    A caller that has none, as when `buffer.write(…)` is called directly, passes a record of zeros, which such an `impl` never reads.
18. **`needs W`, where `W` is a type parameter, means "whatever `W`'s methods need"** (*ours, last to be built*). Without it, one
    function couldn't write both to memory and to a file:

    ```rok
    trait Write { fn write(&mut self, bytes: &[u8]) needs Self fails IoError; }
    fn report<W: Write>(to: &mut W) needs W fails IoError { … }
    report(&mut buffer)?;      // needs nothing
    report(&mut file)?;        // needs Fs
    ```
    The caller knows the type, so it looks up one `impl`'s signature. Nothing is solved for.

### Libraries and code that isn't rok

19. **A library's public functions show what they need, and the program must list it.** A JSON library that starts to use `Net` stops
    the build of everyone who uses it, at the call. rok runs no code of a library before `main`, nor while building, so there is no way
    around the list. A public function that needs more than before is therefore a breaking change; one that needs less isn't.
20. **An `extern` block says what its functions need** (*open 4*): `extern framework "Metal" needs Gpu { fn … }`, and without a word it
    is `Native`. The compiler can't check that, because C can do anything. So a project's own code may have such blocks, and a library's
    only if a key in the project's `rok.toml` allows that library to.

### Code that may touch nothing

21. **Plugins, macros, compile-time functions and `kernel fn`s have an empty list** (*owner*). One look at their signature decides it.
    A call at compile time of a function with a list is refused for the same reason. What a program embeds from a file while it is built is
    for a built-in with a fixed path, which the compiler records as an input (#31), and not for `Fs`.
22. **A drop needs nothing and lists nothing.** Closing a file is the only thing the first library does in one. It can fail, so
    `file.close()?` exists for whoever wants to know.

## What the compiler may rely on

A function is **pure** if it lists nothing and gets nothing through which it could reach outside or see a change: no open file or
connection, no lock or channel, no closure that needs something. The last part is a mark on types, worked out from their fields like
"may go to another task" (docs/tasks.md). For a pure function: *the same arguments give the same result, on any machine and in any
order*, and all it changes is what its `&mut` parameters refer to.

That holds only if nothing else leaks in (*ours, and a condition for other topics*). No global variable changes (#108). A `Map` gives its keys in an
order that depends only on what was done to it, and no address can become a number, be compared for order, or be printed (#111). `sin`, `exp` and the
like are rok's own, for the system's differ by version (#40).

Stopping is not a result: a pure function may still overflow, run out of memory or never end.

| May the compiler… | Answer |
|---|---|
| make two equal calls one, or move one out of a loop | Yes, in release builds. Not across something visible if the function might stop: the program must stop after the same output |
| leave out a call whose result isn't used | Only if it surely ends and can't stop. The language already refuses an ignored result |
| run it while building | Only where the program asks for it (#31). Trying it everywhere would cost compile time and could run for ever |
| run it in parallel by itself | No. Starting a task took 192 to 262 ns ([tasks](https://github.com/tinkworks/rok/pull/133)), and only the author knows whether a loop is worth that. A `par_map` in the library asks for a closure that is pure, and then gives the same answer as `map`; if several items stop, the first one's stop is reported |
| keep its result for the next run of the program | No. That needs a place on disk, and a hash of the arguments can cost more than the call |
| keep results between runs of the compiler | Yes: compile-time functions, plugins, and tests |

**Tests gain most.** A test runs on fakes, so its result depends only on its code and what that calls. `rok test` runs one
again only if one of those changed, by the hashes that the queries keep anyway. Go does the same by watching which files and variables a
test opened ([go test](https://pkg.go.dev/cmd/go)); here nothing has to be watched. mek can reuse such a result too.

## Tests with fakes

23. **In a test every capability is there, and every one is a fake** (*open 5*). A `property` lists nothing. Each case starts afresh:

    ```rok
    property nothing_is_lost(text: String) {
        Fs.write_text("in/a.txt", &text) else return false;
        import_all("in", "out") else return false;
        Fs.exists("out/a.txt") else false
    }
    ```

    | Fake | Starts as | A test can |
    |---|---|---|
    | `Fs` | empty, in memory, with the folder `/` | make files; `Fs.fail_at(3)`: the third operation from now fails, with `NoSpace` if it writes and else with `Denied` |
    | `Clock` | 2000-01-01 00:00 UTC | `Clock.advance(d)`. A `sleep` returns at once and moves the clock. With tasks: once all of them wait, it jumps to the next one that is due |
    | `Random` | a fixed seed, made from the test's name | `Random.seed(n)` |
    | `Env` | no arguments, no variables, 4 cores | `Env.set_args(…)`, `Env.set_var(name, value)` |
    | `In`, `Out` | empty | `In.set(text)`, `Out.text()`: what was printed so far |

    The functions in the last column exist only under `rok test`. `with Fs.fake() { … }` gives a second empty one.
24. **What is real has to be asked for, and is confined** (*open 5*): `with Fs.scratch()? { … }` is a new, empty, real folder, removed after
    the test. `with Fs.fixture("tests/data")? { … }` is a folder of the project, read-only, and its content counts as an input when the
    result is reused. The real clock, network and random numbers come the same way, and then the result isn't reused.
25. **A failure is tried at each step.** With `fail_at`, #17's engine can run a test once for each operation it makes and let that one fail.

Fakes are rok code in the standard library, on `Map` and `Vec`. So a test that uses only fakes also runs in the MIR interpreter, which has
no way to the system and gets none.

## The first library

`fails IoError` on all of `Fs` and `In`. `Clock`, `Random` and `Env` can't fail but where it says so.

| Function | Gives | Notes |
|---|---|---|
| `Fs.read_text(path)`, `Fs.read_bytes(path)` | `String`, `Vec<u8>` | the whole file. Text that isn't UTF-8 fails with `NotText` |
| `Fs.write_text(path, text)`, `Fs.write_bytes(path, bytes)`, `Fs.append_text(path, text)` | | make the file if needed. The first two overwrite it |
| `Fs.replace(path, bytes)` | | writes a new file beside it and renames: a reader sees the old or the new one, never half |
| `Fs.open(path)`, `Fs.create(path)` | `File` | for large files. `file.read(&mut bytes)` gives how many bytes, 0 at the end; `file.write(&bytes)` writes all; `file.close()`. No hidden buffer, so nothing is lost if the file is only dropped |
| `Fs.list(path)` | `Vec<Entry>` | `name` and `kind`, **sorted by name**, because systems differ and results shouldn't |
| `Fs.info(path)`, `Fs.exists(path)` | `Info?`, `bool` | kind, size, time of the last change. `none` if nothing is there; other failures stay failures |
| `Fs.make_folder(path)`, `Fs.rename(from, to)`, `Fs.remove(path)`, `Fs.remove_all(path)` | | `make_folder` also makes those above it, and is fine if it exists. `remove` takes a file or an empty folder. `remove_all` doesn't follow links |
| `Fs.folder(path)`, `Fs.read_only()` | `Fs` | for `with` |
| `Env.args()` | `Vec<String>` | without the program's own name, which is `Env.program()` |
| `Env.var(name)` | `String?` | there is no way to set one: with threads that is a data race in C |
| `Env.folder()`, `Env.cores()` | `String`, `i64` | the first can fail |
| `Clock.now()`, `Clock.date()` | `Instant`, `Time` | the first for measuring: it never goes back, and `b.since(a)` is a `Duration`. The second is the date, in UTC, and can jump |
| `Clock.sleep(d)` | | fails with `Cancelled` |
| `Random.u64()`, `Random.below(n)`, `Random.fill(&mut bytes)` | | from the system, good enough for keys. For many numbers that can be repeated: `Rng.seeded(5)`, an ordinary struct that needs nothing |
| `In.read_line()`, `In.read_text()` | `String?`, `String` | `none` at the end |
| `print(x)`, `Out.error(x)` | | the second to the error output. If it can't be written, the program ends with code 74, as today |

`Duration` is nanoseconds in an `i64`, up to 292 years: `Duration.seconds(2)`. Dates as text and time zones are not here.

**`IoError` is an enum.** `NotFound`, `Denied`, `Exists`, `WrongKind` (a folder where a file was wanted, or the reverse), `NotEmpty`, `NoSpace`,
`NotText` and `BadPath` have one part, `path: Box<String>`, so the message can be "`in/a.txt`: no such file"; Rust's leaves it out. `Other` has a `code: i32`
too, and `Cancelled` has no part. With the `Box` it stays at 16 bytes, which is what fits in registers (#104). It is made only when something fails. A new
case would break each `when` without an `else`, so the list is meant to be complete, and `Other` takes what the system adds.

**A path is text** (*open 6*), with `/` between its parts. macOS and Windows keep names as Unicode. Linux allows any bytes: a name that isn't text is in
`Fs.list` with U+FFFD in it and `entry.exact` false, and opening it needs a form for bytes, which can come later. It is never left out silently.

### Reaching the system

The functions above are rok code over a few **stubs**: one small hand-written function each, in the runtime beside `rok.rt.print`
([codegen.md](codegen.md)). Only the standard library can name them, and a program holds only those it uses.

| Stub | macOS (libSystem) | Linux (system call) |
|---|---|---|
| `open(folder, path, flags)` | `openat`, with `O_RESOLVE_BENEATH` for a folder | `openat`; `openat2` with `RESOLVE_BENEATH` for a folder |
| `read`, `write`, `close` | the same | the same |
| `info(folder, path, out)` | `fstatat` | `statx` |
| `list(fd, buffer)` | `getattrlistbulk` | `getdents64` |
| `make_folder`, `remove`, `rename` | `mkdirat`, `unlinkat`, `renameat` | the same, `renameat2` |
| `clock(which)` | `clock_gettime` | the same |
| `sleep(ns)`; `random(buffer)` | `nanosleep`; `getentropy` | `clock_nanosleep`; `getrandom` |

Twelve, of which `write` exists. Arguments and variables need none: the start function is given them. What a stub must do:

- take and give only numbers and addresses, and give a failure as a number below 0: `-errno`, read from `___error` on macOS. The structs that the
  system fills in differ, so `info` and `list` turn them into rok's own, and nothing above knows the target;
- **on macOS, put the mode of `openat` on the stack:** it is a variadic argument, and Apple's arm64 convention passes those there. In a register it
  would give files with random permissions;
- copy the path and add its final 0. One with a 0 inside, or that is too long, is `BadPath`;
- try again after `EINTR`, except `close`, and after `EAGAIN` from `openat2` a few times; and give the system at most 1 GiB at once, for macOS refuses 2.

`mkdirat`, `unlinkat` and `renameat` have no such flag on both systems. The stub opens the parent folder first, confined, and gives them the last
name alone. `O_RESOLVE_BENEATH` is in macOS 26's headers. **From which version on it works must be checked before it is relied
on:** a system that doesn't know a flag may ignore it. Where it is missing, `O_NOFOLLOW_ANY` and refusing `..` is the safe answer.

**With tasks** (#57, #59) only the stubs change: a file call goes to a thread that may block, and `sleep` to the scheduler. No signature does, since
whatever waits already has the capability it waits by and can fail with `Cancelled`. `print` waits too, but isn't cut short by a cancel.

## What it means at each stage

- **Syntax.** `first_line = 'fn' ident … ('->' type)? ('needs' name (',' name)*)? ('fails' …)?`, then `where` and contracts. The same in a trait, on
  `extern` and in the type of a function. A node `Needs` with a child for each name. `with = 'with' expr (',' expr)* block`, where the expression has
  no struct literal outside parentheses, as after `if`. `with` is to be reserved before milestone 1 ends. `rok fmt` puts `needs` on the first line if
  it fits, else on one of its own.
- **Names and types.** Capabilities are built-in names, as `i64` is. The signature gets them as a set, one bit each and one for each type parameter
  that is listed. The set joins the signature's hash, so another order changes nothing for callers.
- **An edit** to a list runs the callers' type check again, as for any signature. Their MIR reads only *whether* there is a list, so adding `Fs`
  where `Clock` was makes no code again but in the function itself. The first entry of a list, or the last one gone, changes how it is called; in a
  trait's method, how every `impl` is. So the signature of a method in an `impl` reads the trait's.
- **Borrow checking.** The hidden record is a `&` that every call with a list reads. `with` begins a variable that ends with its block.
- **MIR: no new operation.** The record is an ordinary last parameter, `&Needs`, a struct that the compiler defines. A call passes it on, or a
  local of zeros (rule 17).
  `with` is `live`, `copy`, a store and `ref`. `print` becomes a call that takes the record.
- **Layout.** `Needs` is 8 words, 64 bytes: one for each capability with a value. 0 is the system's own; anything else is the address of a value
  whose first word says which kind it is. The system's record is 64 zeros in the constant data. The layout is internal to one version of rok.
- **Code generation.** Nothing is new for `quick`. **The library compares and branches; it never calls through a table:** the kinds are known
  (the system's, a folder, read-only, and in tests the fakes). An indirect call would hide the size of the stack below it, and then no task that
  touches a file could have a small one (#57). It is also why a program can't bring an `Fs` of its own.
- **Tools.** The interpreter runs whatever stays with fakes, and a stub is an error there. The debugger shows the record as `needs: Fs (folder
  downloads), Clock`. The language server has the fix of rule 10, the chain of rule 13 on hovering, and completion after `Fs.`.
- **Error codes,** R05 (R04 is for cases and failures):

| Code | Says |
|---|---|
| R0501 | a call, a closure or a kept function needs something that isn't listed |
| R0502 | something listed isn't used |
| R0503, R0504 | not a capability, or listed twice; an `impl` needs more than its trait allows |
| R0505 | this kind of function (plugin, macro, compile time, kernel) can't need anything |
| R0506 | after `with`: not a capability's value, or the function doesn't list it; or such a value anywhere else |
| R0507, R0508 | only under `rok test`; `debug` in a release build |

## What it costs

`clang -O2 -o /tmp/needs bench/rules/needs.c && /tmp/needs`, Apple M3 Max, macOS 26.6.2, 2026-12-22 03:33 UTC, clang 21, 1-minute load 10.7. The
range of three medians, each of 25 runs. The first rows are per call in a tree of calls such as `fib`'s, which do almost nothing else:

| What | ns |
|---|---|
| A call that passes nothing | 1.07 |
| **One hidden word, as a last argument** | 1.21 to 1.23 |
| One hidden word, in a register that every function keeps, as Swift does for `self` | 1.20 to 1.22 |
| Five hidden words, one for each capability | 1.29 to 1.35 |
| Nothing passed; the leaf asks the thread | 1.00 to 1.07 |
| A small library function, called directly; after a comparison; through a table | 0.83 to 0.85, all three |
| The time from the system; 8 random bytes | 11.9 to 12.7; 860 to 874 |
| Open and close a file beneath an open folder, confined | 4,503 to 4,661 |

- **A function that lists nothing gets nothing, so it costs nothing** (but for rule 17). One that lists something pays about 0.15 ns a call.
- **A register of its own gains nothing,** so the calling convention stays as it is. **Asking the thread is free, but we don't:** each task switch
  and each `with` would have to set and restore it, and a call's meaning would depend on something that the MIR doesn't show.
- **A table isn't slower** when the processor predicts it. The reason against it is the size of stacks, above. **Confining costs nothing we could see:** the whole path took 5,025 to 5,277 ns, but is longer. All four ways out that the program tries were refused.

**Compile time** (estimated, not measured): one more word for each signature, and for each call one comparison of two sets that are already loaded.
The search of rule 10 reads every definition's calls, once, when an error is shown.

**Compared: Zig 0.16** passes an `Io` value as an ordinary argument to everything that blocks or isn't deterministic
  ([release notes](https://ziglang.org/download/0.16.0/release-notes.html)). It calls through a table. We took the scope of what counts, time and
  random numbers included, but neither the visible argument nor the table.

## The order to build it in

One order holds for the five designs of this milestone. These are its steps for this topic, by the lanes' names there: A grammar, B checker, D lowering,
G runtime, I library, J library and tools. Inside a lane they go one after the other.

| | What | Files, under `src/` | Waits for |
|---|---|---|---|
| A1 | Reserve `with` and the rest; the ranges of codes | `syntax/{kind,lexer,string}.rs`, docs/syntax.md | #126, #94 |
| A4, A6 | `needs` on the first line; `with` among the expressions; both formatted | `parser/`, `fmt/`: `first_line.rs`, `exprs.rs` | A2, the split of the parser |
| B4 | The set in the signature; R0501 to R0503; `print` needs `Out`, `main` has it | `check/{signature,needs}.rs` | A4, B3 (folders) |
| D1 | `debug(x)` for numbers, `bool`s and literals | `lower/function.rs`, `check/checker/calls.rs` | B2, the split of the checker |
| G2 | The start function's record; `Clock.now`, `Clock.date`, `Random.u64`, `Env.cores` | `arm64/runtime.rs`, `std/clock.rs` | G1 (`alloc`) |
| D2 | The hidden parameter, and `print` through it | `lower/needs.rs`, `arm64/runtime.rs` | B4, G2 |
| J1 | The one fix for a whole chain, and the chain on hovering | `cli/fix`, `lsp/` | B4, #130, #129 |
| G3 | The stubs for files | `arm64/runtime.rs`, `tests/emulator` | G2 |
| I4 | `Fs` and `IoError`, whose path needs `String`; then `Env`, `In` | `std/{fs,env}.rs` | I2 (`String`), D5 (failures), G3, #40 |
| I5 | `with`, `Fs.folder`, `Fs.read_only` | `check/with.rs`, `lower/with.rs`, `std/fs.rs` | I4, A6 |
| J5 | Fakes under `rok test`, `Fs.scratch`, `Fs.fixture`; then reuse of results | `std/fake.rs`, the test runner | I5, J2 (`Map`), #17 |
| B11 | Closures and kept functions; traits; `needs W` last | `check/needs.rs` | B10 (closures) |
| last | `needs` on `extern`, and the key in `rok.toml`: not in the common order yet | `check/needs.rs`, `project.rs` | B4, C1 (`rok.toml`), #41 |

Linux's stubs come with #114. Tests: every stub on a real folder on macOS, and in the emulator elsewhere; for the fake `Fs`, a model test that runs the
same random operations on it and on a real scratch folder and compares each answer and each failure. A fake that is kinder than the system is a bug.

## Questions for the owner

1. **How does a program call these?** Hard to change: it is in every program.
   - (a) *Recommended:* `Fs.read_text(path)`. The word in the list is the word at the call, and nothing is imported.
   - (b) `read_text(path)`. Shorter, but only the list shows that a call touches the disk, and the names are taken from everyone.
   - (c) A value: `fn load(fs: &Fs)` and `fs.read_text(path)`. Two folders at once are easy, but every call on the way has one more argument.
2. **How does a program give part of itself less,** such as one folder?
   - (a) *Recommended:* a block, `with Fs.folder("downloads")? { unpack(file)?; }`. Reserves the word `with`.
   - (b) At the call: `unpack(file)? with Fs.folder("downloads")`. Good for one call, long for several.
   - (c) Not for now: `needs Fs` is all or nothing. `with` should still be reserved.
3. **A function lists `Fs` but no longer uses it.** Say you comment out the line that saves. An unused variable is always an error, but this one goes on:
   its callers then list too much as well, up to `main`.
   - (a) *Recommended:* reported with one fix for all, and an error in `rok check`, the editor and tests; `rok build` and `rok run` still run the program,
     so you can try something without changing ten first lines.
   - (b) Always an error, like a variable. Lists are always exact, and trying something costs an extra `rok fix`. Can be softened later.
4. **Who may call code that isn't rok?** C code can do anything, so a wrong declaration goes around every list and can break memory safety.
   - (a) *Recommended:* your own project may; a library only if your `rok.toml` names it. Costs one line for a library that uses, say, Metal.
   - (b) Anyone, and the program must list `Native`. Nothing to set up, but a library can declare a harmless-looking name for it.
   - (c) Only files that a project lists as trusted, its own too, as for inline assembly. Strictest, but a single file without a project can't do it.
5. **What does a test see if it says nothing?**
   - (a) *Recommended:* fakes: an empty disk in memory and a clock that stands still. Tests can't damage anything, never wait, and their results can be reused.
     A real folder is one line, `with Fs.scratch()?`.
   - (b) The real system, and fakes where a test asks for them. As in most languages; tests can then disturb each other and depend on the machine.
6. **What is a path?** It matters for Linux only, where a file's name may be bytes that are no text. A tool that finds or deletes files will meet one.
   - (a) *Recommended:* ordinary text. Simple everywhere; such a file is listed and marked, and can be opened through a form for bytes that comes later.
   - (b) A type of its own, `Path`, as in Rust. Exact, but every path that is shown or put together has to be converted.
   - (c) Text only, and listing a folder with such a name fails. Simplest, but one odd file stops a whole search.

**Other topics must agree with:** no global variables that change, and a key in `rok.toml` for a library's permission (#108); `needs` between the result
and `fails`, and `Cancelled` as a case of `IoError` (#107); `needs` in the type of a kept function, and closures passed down that take the record from
around them (#110); `needs` in traits, the hidden parameter by the trait's list, and `needs W` (#109); a `Map` in a fixed order and no visible addresses
(#111); an empty list for all that runs in the compiler (#31); no indirect calls in the library, and the mark for what may go to a task shared with
"pure" (#57). What a failing `main` does is for the owner to say; until then `main` handles its failures.
