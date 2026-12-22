# The rok commands

`rok` is one binary. Its commands are one table, `COMMANDS` in `src/cli/mod.rs`, and the command line, its
help, `--json` and the tools of `rok mcp` are all made from it, so they can't drift
([design.md](design.md), goal 12).

| Command | What it does | Its own JSON fields |
|---|---|---|
| `rok build [--release] [--all-errors] <PATHS>... [-o <PATH>]` | Builds an executable from rok files, in `build/` | `output` |
| `rok run [--timeout <SECONDS>] [--release] [--all-errors] <PATHS>... [-- <ARGS>...]` | Builds a program and runs it | `program_exit`, `stdout`, `stderr`, `output_omitted`, `timed_out` |
| `rok check [--all-errors] <PATHS>...` | Lists what is wrong: syntax, names and types ([types.md](types.md)), and how values and references are used ([borrow.md](borrow.md)) | `file_count` |
| `rok fix [--check] [--diff] [--all-errors] <PATHS>...` | Fixes errors in place, where there is only one way to ([below](#fixing-errors)) | `file_count`, `changed`, `fixable`, `fixes`, `diff` |
| `rok fmt [--check] [--all-errors] <PATHS>...` | Formats files in place ([fmt.md](fmt.md)) | `file_count`, `changed`, `unformatted` |
| `rok explain [<CODE>]` | Explains an error code, with a wrong example and the right one, or lists the codes | `errors` |
| `rok lsp` | Serves an editor as a language server ([lsp.md](lsp.md)) | |
| `rok mcp [--root <PATH>]` | Serves the other commands to an agent | |
| `rok help [<NAME>]` | What the commands do and take | `commands` |
| `rok version` | The version | `version` |

A path is a file, or a directory to search for `.rok` files, by the rules in [fmt.md](fmt.md). A file
named or found twice counts once. The files given to `build`, `run`, `check` or `fix` make one program, with one set of names, so
two programs in one folder are to be checked one by one: each has a `main`. If one of the files can't be read, only the syntax of
the others is checked, since a name may be missing for that reason. The same if one has a part of rok that isn't built yet
(`R0060`), and as text it says so at the end. `check` finds what `build` would, but needs no `main`.

`build` and `run` make dev builds for macOS on Apple silicon, and only there. With `--release` they make release builds
([cranelift.md](cranelift.md)) for x86-64 Linux, and only there. Elsewhere they report the errors in the code, and then say
that this system has no back end yet for that kind of build: never one of the other kind instead. A `rok` built without its
Cargo feature `cranelift` says that it has no release builds.

## Exit codes

The same for every command (the owner's decision, 2026-12-21). With several reasons, the highest.

| Code | Meaning |
|---|---|
| 0 | Done, and nothing is wrong |
| 1 | The answer is no: `rok fmt --check` found a file that isn't formatted, or `rok fix --check` something to fix and nothing else that is wrong |
| 2 | The command line is wrong. Nothing was done |
| 3 | The rok code has errors |
| 4 | No input, or something that can't be read or written |
| 5 | Temporary: rok can't make this kind of build on this system yet. It goes away once it can on each |

`rok run` exits with the program's own code (the owner's decision, 2026-12-21). When rok itself fails, so that the
program didn't run, it prints a message and exits with a code from the table. With `--json`, `program_exit` tells the
two apart: it is there only if the program ran. A program killed by a signal counts as exiting with 128 plus the
signal's number, as in a shell.

## Fixing errors

`rok fix` finds what `rok check` does and makes the changes that the errors suggest, but only those that can be nothing but
what was meant (`Suggestion::is_safe` in `src/check/code.rs`). *Ours, but for the removal of an unused variable, which the owner decided:*

| Suggestion | Made by `rok fix` | Why |
|---|---|---|
| `0u64` or `i: u64` for a number whose type nobody wrote (`R0201`) | yes, if no other type error is left in the function, and it neither subtracts from a `u64` nor asks whether one is below 0 | Nobody wrote another type, and all uses agree. A number that counts down may have been meant to go below 0 |
| `()` after `.len` and `.copy` (`R0105`) | yes | An array has no fields |
| `mut` on a `let` that holds no `&mut` (`R0301`) | yes | The change is written out, and `mut` alters nothing that the program does |
| `mut` on a parameter, or on a `let` that holds a `&mut` (`R0301`) | no | The change may be lost: `&mut` in the parameter's type, or `*x = …`, may be what was meant |
| `let _ = ` before a value that nothing uses (`R0220`) | no | The value may have been meant for something, as in `x == 1;` for `x = 1;` |
| Take out a `;` that drops a block's value (`R0201`, `R0202`) | no | What should be returned may be missing instead |
| Remove an unused variable, with the values that only it used (`R0223`) | yes | The owner's decision, 2026-12-22: "Remove it at once". The program does what it did (below) |
| Name an unused variable or parameter `_x`, where it can't be removed (`R0223`) | no | It removes nothing, and the error was all that told of it |
| `.copy()` (`R0304`, `R0305`) | no | It takes time and memory, and `&x` is often better |
| Work an argument out on a line before the call (`R0306`) | no | It makes up a name, and two in one function would make up the same one |

- **It works in rounds** (`src/fixes`). After each the code is checked again, so an error that only shows once another is gone is
  fixed too. A fix is refused if it would bring a syntax error, remove a comment, cut one from outside, or change anything but its own
  place.
- **An unused variable goes, and what it does stays.** `let x = f();` becomes `let _ = f();`: calls stay (the owner's rule), in their order, and so does
  what can stop the program, such as `xs[i]`, `a / b`, `n + 1` and `u64(n)` (ours). It goes if the numbers written there show that it can't, as in
  `60 * 60`. A variable with an `x += 1` can't be removed so: the suggestion `_x` is only shown. A parameter stays too: if only the removed variable
  used it, its own error is what is left ([types.md](types.md), rule 9). A line with nothing else on it goes whole.
- **It says what it did,** a line for each fix on stdout, ``a.rok:2:17: fixed[R0201]: write `0u64` ``. Then it reports the errors that are
  left as `rok check` does. One with a suggestion says why that wasn't made, as text and in `not_applied` of its `fix`. All places are those in
  the files as the fixes make them.
- **`--check`** changes nothing and lists the same with `fixable`. **`--diff`** changes nothing either and prints a patch, for `patch -p0`.
  Both exit with 1 if there is something to fix, unless errors would be left, which is 3, the higher one.
- **Each file is replaced whole or not at all,** and one that was edited after it was read is left alone, by the rules and with the
  limits in [fmt.md](fmt.md), "Writing a file". If one can't be replaced, the others still are.
- **Nothing is changed** if a file can't be read, if one has a part of rok that isn't built yet (`R0060`) or more
  syntax errors than rok keeps, or if a function or struct is defined more than once, `main` aside: what a name
  means isn't sure then. A file with syntax errors is left alone, and so is a function that would only
  have another error instead, other than one about an unused variable.

## Running a program

`rok run` writes the program to a new folder in the system's temporary one, which nobody else may enter, starts it, and removes both
at once: a program that runs doesn't need its file. So nothing is left, however rok ends, unless it is killed in the
millisecond between.

The program has the terminal: its input and output are rok's own, and rok only passes on its error output, with file, line and column at the start of each line that
`debug` writes: `sum.rok:3:5: debug: 12`. Ctrl-C ends both. The two outputs come by different ways, so a line of `debug` can show up
after what was printed later. A program run by itself keeps the order.

**No program outlives rok** when rok ends in an ordinary way: by itself, by a signal that a terminal, a shell or a service manager
sends to stop it, or because its caller is gone. After `SIGKILL`, which nobody can catch, and signals that report a crash, such as
`SIGABRT`, the program goes on.

- `SIGTERM`, `SIGHUP`, `SIGINT` and `SIGQUIT` that reach rok are passed on to the program. When that has ended, rok ends by the same signal. So
  `nohup` doesn't keep `rok run` going.
- With `--json` and as a tool, a program has a process group of its own, and rok kills all of it: at such a signal, when the call is
  cancelled, when the server's input ends, and at the time limit. In a plain `rok run` the program stays in rok's group, or
  Ctrl-C and the terminal's input wouldn't reach it, and only the program itself gets the signal.
- `--timeout` stops a program after so many seconds, at most 86,400. By default it is 30 with `--json` and as a tool, where nobody can press
  Ctrl-C, and none otherwise. A program stopped so counts as ended by signal 9, exit code 137, `timed_out` is true, and a diagnostic says
  why.

**What `main` returns** is the exit code. It has to be from 0 to 255, all that the system passes on. Any other number stops the program
with an error instead of being cut to 8 bits (the owner's decision, 2026-12-21, for 256 or more; that a negative one does too is ours), however it was started. By itself it prints this
to its error output, and ends by `SIGTRAP`, as after a failed check:

```text
panic: `main` returned a number that is no exit code (0 to 255) at node 9 of main
```

**When the program stops itself,** at an overflow or an index out of bounds, `rok run` looks the place up in the source it has just
built (the owner's decision, 2026-12-21: "Look the line up when needed") and exits with 133, 128 and `SIGTRAP`'s 5:

```text
sum.rok:3:5: error: the program stopped in `at`: index out of bounds
3 |     items[n]
  |     ^^^^^^^^
```

The same program run by itself holds no line, and prints

```text
panic: index out of bounds at node 13 of at
```

A release build says the same and ends the same way, but it doesn't stop at an overflow, which wraps there
([design.md](design.md#the-languages-rules-so-far)).

13 is the number of a node in the syntax tree of `at` ([codegen.md](codegen.md)), as in a line of `debug`, `debug at node 57 of stamped: 12`, and only rok can turn it into a line, from
the same source. A function whose name starts with `_` has `rok.` in front there, as in a debugger, so that it can't be taken for one
of the system's. If a program is ended by another signal, rok says which.

## Where a program goes

The owner's decision, 2026-12-21 (`src/cli/output.rs`).

- `rok build` puts the program in `build/`, in the folder it runs in, until there is a project file. It has the name of
  the first path: `hello` for `src/hello.rok`, `src` for the directory `src`. `-o` puts it anywhere else, and then
  `build/` isn't touched.
- When rok creates `build/`, it writes a `.gitignore` in it that ignores everything there. A `build/` that was there
  already gets none: it may hold someone's own files, and git would silently ignore them.
- Only finished programs go there, never the cache, and `rok run` leaves nothing in it.
- If `build` is a symlink or a file, that is an error: a program never lands somewhere else unasked.
- A program is always a new file, renamed to its place ([link.md](link.md)), in both kinds of build. So a symlink of that name is
  replaced, whatever it leads to, a program that is running goes on, and after any error the one that was there is still whole. If the
  file holds the same program already, it is left alone, and macOS doesn't check it again when it starts.
- A path without a name for a program, such as `..rok`, needs `-o`. An output that is one of the program's own files is refused,
  and so is one that ends in `.rok`: it would replace code, or look like it. All are exit code 2.
- The name and the place may change. `BUILD_FOLDER` is the one constant that holds them.

## JSON

With `--json` a command prints one JSON object on one line to stdout, and nothing to stderr. A command line that
doesn't parse is the exception: it is reported as text on stderr, with exit code 2. A program that `rok run --json` runs reads
nothing, and what it writes is in `stdout` and `stderr`: the first 65,536 bytes of each, with the rest counted in `output_omitted`. The places of `debug`'s lines are
put in after that, which can make `stderr` longer. If
it stopped itself, a diagnostic has the place. `rok help --json` has the
JSON Schema of each command's input and output. A later rok may add fields. A field that has no value is left
out, never null.

Every output has `exit`, the exit code, `omitted` (below) and `diagnostics`, a list of these:

```json
{
  "severity": "error",
  "place": {
    "path": "bad.rok",
    "start": { "offset": 15, "line": 2, "column": 10 },
    "end": { "offset": 17, "line": 2, "column": 11 }
  },
  "source": "fn f() { é; }",
  "message": "what is wrong",
  "related": []
}
```

- `code` is there if the diagnostic has a stable one, such as `R0021` for a name that is missing (`src/syntax/code.rs`) or
  `R0201` for a type that doesn't fit (`src/check/code.rs`).
- `severity` is `error` or `warning`. A later rok may add words: take one you don't know for a warning.
- `place` is left out if it is about no file in particular, and its `start` and `end` if it is about a whole file, such
  as one that can't be read. `offset` is in bytes from 0; `line` and `column` count from 1, and `column` in characters
  (the owner's decision, 2026-12-21), without a byte-order mark. `end` is just after the last one.
- `source` is the line `place` starts on, left out if it is longer than 200 characters.
- `related` has other places that explain it, each with a `place` and a `message`.
- `fix`, if there is one, has a `message` and `edits`, each with a `place` and its `replacement`, to be made together
  or not at all. In the answer of `rok fix` it also has `not_applied`: why it wasn't made.

**Limits.** A file full of errors would fill the output with them, so at most 100 are reported for a file and 1,000 in
all, but always the first of each file, so that every file with errors is named. `omitted` counts the others, and as
text a last line does. `--all-errors` reports every one that is kept: of the syntax errors in a file, rok keeps the first 10,000,
and as many about comments, and only counts the rest. `omitted` and the last line then say how many more there are.

The first 20 unknown names of a file get a "did you mean", wherever each is used: finding one takes a look at every name of the
program. (*Ours.*)

A file that isn't UTF-8 has one error, `R0001`, at the first bytes that are no character, and exit code 4 like any other file
that can't be read.

As text, `rok check` prints the same to stderr: `path:line:column: error[code]: message`, then the source line
with the place marked. In messages, characters that a terminal would act on, such as an escape in a file's name, are
written as `\u{1b}`. The names that `fmt` lists on stdout are written so only on a terminal.

## rok mcp

The server speaks the [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28), revision
2026-07-28, over standard input and output. That is the current stable revision
([versioning](https://modelcontextprotocol.io/specification/versioning), read on 2026-12-21). It has no handshake:
every request names its revision. For clients that know nothing newer, the server also answers the `initialize`
handshake of 2025-11-25.

- **Tools** have the commands' names, arguments and output. `mcp` itself is no tool, and `--json` no argument: a
  result holds the JSON output, in `structuredContent` and again as text.
- **`isError`** is set for rok's own exit codes 2, 4 and 5, and for wrong arguments. Finding errors in the code is an
  answer, not an error.
- **Annotations** say what a tool may do: `check`, `explain`, `help` and `version` only read, `fix`, `fmt` and `build` replace files,
  and `run` can do anything.
- **Paths** are relative to the folder the server was started in, or to `--root`, and none that leads out of it is
  taken, through a symlink or otherwise. Nor is a symlink that leads nowhere. This stops mistakes. It is no sandbox:
  a program that `run` starts isn't held by it, nor is another process that swaps a folder for a symlink during a call.
- **Limits:** a message has at most 1 MiB and nests at most 64 deep, an object may not use a name twice, and a
  path has at most 4,096 characters. A message that breaks a rule gets an error, and the next one is read.
- **Cancelling** a request drops it if it is waiting. If it is running it stops before its next file, and it is
  not answered. A program that `run` started is killed. A file that `fmt` or `fix` has rewritten stays so. While it still searches
  folders for files, it doesn't look: that is finished first.
- **When its input ends,** the server answers the calls it has read before it exits. A program that runs is stopped, and none is
  started: nobody could cancel it any more. Its answer says so.

## Adding a command

1. Write `src/cli/<name>.rs` with a `Command`: its name, summary, details, arguments, the fields of its output, what
   it may do to files, and its function. The function prints through `Context`, which is silent for `--json`, and
   returns its exit code and fields.
2. Add it to `COMMANDS`.
3. Add a case for each of its exit codes to `the_json_output_of_every_command_fits_its_schema` in `tests/cli.rs`. The
   test fails if a command has no case at all; it can't tell that a code is missing.

A command that speaks a protocol of its own, as `rok lsp` does, is a `Run::Server`: it has no `--json` and is no
tool, and a test names each.

## Why clap stays, and serde doesn't come

clap reads the command line: its messages and help are what users of `rok fmt` have. Its commands are now built from
the table, so its derive macros, and the six crates they brought, are gone. The JSON is written by hand
(`src/cli/json.rs`, 370 lines without its tests): rok needs one value type and a strict reader, and serde_json would
bring its own crates and still not refuse a name used twice.

Start-up, `rok --version`: 1.6 ms before the table and 1.6 ms with it, where `/usr/bin/true` takes 1.1 ms (means of
2,000 runs; Apple M3 Max, macOS 26.6.2, 2026-12-21, with other builds running):

```bash
cargo build --release && hyperfine -N --warmup 50 --runs 2000 "target/release/rok --version" /usr/bin/true
```
