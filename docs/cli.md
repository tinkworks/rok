# The rok commands

`rok` is one binary. Its commands are one table, `COMMANDS` in `src/cli/mod.rs`, and the command line, its
help, `--json` and the tools of `rok mcp` are all made from it, so they can't drift
([design.md](design.md), goal 12).

| Command | What it does | Its own JSON fields |
|---|---|---|
| `rok build <PATHS>... [-o <PATH>]` | Not built yet: an executable from rok files | `output` |
| `rok run <PATHS>... [-- <ARGS>...]` | Not built yet: builds a program and runs it | `program_exit` |
| `rok check <PATHS>...` | Lists errors: syntax only, until the type checker (#5) is there | `files` |
| `rok fmt [--check] <PATHS>...` | Formats files in place ([fmt.md](fmt.md)) | `files`, `changed`, `unformatted` |
| `rok mcp [--root <PATH>]` | Serves the other commands to an agent | |
| `rok help [<NAME>]` | What the commands do and take | `commands` |
| `rok version` | The version | `version` |

A path is a file, or a directory to search for `.rok` files, by the rules in [fmt.md](fmt.md). The files given
to `build` or `run` make one program.

## Exit codes

The same for every command. With several reasons, the highest.

| Code | Meaning |
|---|---|
| 0 | Done, and nothing is wrong |
| 1 | The answer is no: `rok fmt --check` found a file that isn't formatted |
| 2 | The command line is wrong. Nothing was done |
| 3 | The rok code has errors |
| 4 | No input, or something that can't be read or written |
| 5 | The command isn't built yet |

What `rok run` exits with once it runs a program isn't decided: `program_exit` in the JSON output tells the
program's own code from rok's.

## JSON

With `--json` a command prints one JSON object on one line to stdout, and nothing to stderr. A command line that
doesn't parse is the exception: it is reported as text on stderr, with exit code 2. `rok help --json` has the
JSON Schema of each command's input and output. A later rok may add fields. A field that has no value is left
out, never null.

Every output has `exit`, the exit code, and `diagnostics`, a list of these:

```json
{
  "severity": "error",
  "place": {
    "path": "bad.rok",
    "start": { "offset": 15, "line": 2, "column": 10 },
    "end": { "offset": 17, "line": 2, "column": 11 },
    "source": "fn f() { é; }"
  },
  "message": "what is wrong",
  "related": []
}
```

- `code` is there if the diagnostic has a stable one. Syntax errors have none yet (#29).
- `severity` is `error` or `warning`.
- `place` is left out if it is about no file in particular, and `start`, `end` and `source` if it is about a whole
  file, such as one that can't be read. `offset` is in bytes from 0; `line` and `column` count from 1, and `column`
  in characters. `end` is just after the last one. `source` is the line `start` is on, left out if it is longer
  than 200 characters.
- `related` has other places that explain it, each with a `place` and a `message`.
- `fix`, if there is one, has a `message` and `edits`, each with a `place` and its `replacement`, to be made together
  or not at all.

As text, `rok check` prints the same to stderr: `path:line:column: error[code]: message`, then the source line
with the place marked.

## rok mcp

The server speaks the [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28), revision
2026-07-28, over standard input and output. That is the current stable revision
([versioning](https://modelcontextprotocol.io/specification/versioning), read on 2026-12-21). It has no handshake:
every request names its revision. For clients that know nothing newer, the server also answers the `initialize`
handshake of 2025-11-25.

- **Tools** have the commands' names, arguments and output. `mcp` itself is no tool, and `--json` no argument: a
  result holds the JSON output, in `structuredContent` and again as text.
- **`isError`** is set for the exit codes 2, 4 and 5, and for wrong arguments. Finding errors in the code is an
  answer, not an error.
- **Annotations** say what a tool may do: `check`, `help` and `version` only read, `fmt` and `build` replace files,
  and `run` can do anything.
- **Paths** are relative to the folder the server was started in, or to `--root`, and none that leads out of it is
  taken, through a symlink or otherwise. This stops mistakes. It is no sandbox: a program that `run` starts isn't
  held by it, nor is another process that swaps a folder for a symlink during a call.
- **Limits:** a message has at most 1 MiB and nests at most 64 deep, and an object may not use a name twice. A
  message that breaks a rule gets an error, and the next one is read.
- **Cancelling** a request drops it if it is waiting. If it is running it stops before its next file, and it is
  not answered. A file that `fmt` has rewritten stays so.

## Adding a command

1. Write `src/cli/<name>.rs` with a `Command`: its name, summary, details, arguments, the fields of its output, what
   it may do to files, and its function. The function prints through `Context`, which is silent for `--json`, and
   returns its exit code and fields.
2. Add it to `COMMANDS`.
3. Add its exit codes to the cases of `the_json_output_of_every_command_fits_its_schema` in `tests/cli.rs`, which
   fails without them.

A command that speaks a protocol of its own, as `rok lsp` will, is a `Run::Server`: it has no `--json` and is no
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
