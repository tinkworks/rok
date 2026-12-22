# rok lsp

The language server is the compiler ([design.md](design.md), goal 11): one process for a workspace, on the
query core's `Db` ([query.md](query.md)). It lives in `src/lsp/` and is `rok::lsp::run(input, output)`; the command
`rok lsp` comes with the table of commands (#28).

It speaks the
[Language Server Protocol 3.18](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/),
the current stable version (read on 2026-12-21; 3.19 is under development), over standard input and output.

| Today | How |
|---|---|
| Syntax errors, in every `.rok` file of the workspace | `textDocument/publishDiagnostics` |
| Format a file, as `rok fmt` does | `textDocument/formatting` |

**The server shows syntax errors only, and `rok check` shows more:** names, types and, soon, borrow checking. So a file
that looks clean in an editor can still fail `rok check`. Those errors come to the server next (#27), and then hover,
definitions and rename.

## Threads and edits

One thread reads messages and puts them in a queue. Another takes everything that has come, in order:

1. An edit changes the server's copy of the document, and nothing else.
2. A request brings the `Db` up to date with the edits before it, and is answered from that text.
3. When the messages it took are handled, `Db::sync` parses what changed, and diagnostics are sent for it.

So the client never waits to send an edit, and **edits that come while the server is busy are checked once**, with the
last text. A stream of edits can't put diagnostics off for ever: they are sent after each lot of messages.

**A request finishes with the text it was asked about**, also when an edit has come since. The protocol advises
this, and lets the client cancel what it no longer wants. A cancelled request that waits isn't run; one that runs
looks at `Document::cancel` between steps and gets the error -32800. The one request there is takes milliseconds.
A slow one, when there is any, should run beside the edits' thread with a `View`, which any number of threads may share.

## Text and positions

- **Encoding:** columns count UTF-8 bytes if the client offers `utf-8`, else UTF-16 units, which every client knows.
- **Lines** end in `\n`, `\r\n` or a `\r` alone, as the protocol says. The compiler's messages count only `\n`. In a
  file with a lone `\r` the two number lines differently, but mean the same place.
- **A position that is nowhere** is the nearest one: past a line's end is its end, past the last line is the end
  of the text. An edit whose ends are swapped is turned round.
- **Half a character:** a client whose strings are UTF-16 can cut an emoji in two or send half of one. U+FFFD stands
  for the half, which is as wide, so every later position stays right.
- **A byte-order mark** in a file on disk is counted in no position, since editors take it away when they open the file.
  In an open document it counts if the client sent it. Formatting removes it there.

## Files

- **Which files:** those `rok fmt` finds in the workspace's folders: `.rok` files, no hidden folder and no symlink. Each
  folder is a program with a `Db` of its own; one inside another belongs to the outer.
- **An open document** is as the editor has it, the others as they are on disk. The folders are read one at a time with
  messages handled in between, so a large workspace doesn't hold up the file that is being edited.
- **Changes on disk** are those the client reports. The server asks it to watch `**/*.rok`, if it can. Of a client
  that can't, the server sees no change outside the editor.
- **A document outside every folder**, or not saved yet, is a program of its own while it is open.
- **A file that can't be read** has that as its one problem, at its start; one that isn't UTF-8, at the first bytes that
  are no character, as `rok check` says it.

## Diagnostics

They come from the same call that the compiler's do, and a test compares them with what `rok check --json` says: codes,
places and messages, in both encodings. The code is in `code`. Of a file with more than 10,000 syntax errors, the last
diagnostic says how many more there are. An open document gets a message after every change, also when nothing is wrong, with
its version if the client takes one. Other files get one only when they have problems or no longer do.

## Formatting

The answer is edits, not the whole text, and they touch only spaces, line breaks, commas, semicolons and a byte-order mark: the
formatter changes nothing else, so a cursor or a breakpoint stays on its code. One pass over both texts finds them.
The client's options (a tab's width, spaces) change nothing, since rok has one layout.

- A file with syntax errors gets no edits (`null`), as `rok fmt` leaves it alone. That is no error message, or there
  would be one at every save of an unfinished line.
- `\r\n` becomes `\n`, each as an edit that takes in both characters, because no position lies between them. VS Code keeps
  the line ends it has set for the file, whatever a server sends: set `"files.eol": "\n"` there.

## Errors and the end

| What comes | What happens |
|---|---|
| No JSON, or no message | An error answer, with a null id if the request can't be told |
| An unknown request, bad params, one before `initialize` or after `shutdown` | An error answer |
| A notification with bad params, or about a document that isn't open | Nothing changes, and a line in the client's log |
| A header that doesn't say how long the message is | `run` returns an error: nothing after it can be read |
| `exit` | `End::Exit` after `shutdown`, else `End::NoShutdown`: the protocol's exit codes 0 and 1 |
| The client closes or breaks the connection | `End::Gone` |

A message has at most 1 GiB. The client's process isn't watched (`processId`): when it dies its end of the pipe closes.

## Adding a feature

1. Write `src/lsp/<name>.rs` with a `Feature`: its method, the capability that offers it, and its function. That
   gets a `Document`: the `View`, the file, its text and lines, and the client's encoding.
2. Add it to `FEATURES` in `src/lsp/features.rs`. `initialize` offers it from there.

Another source of diagnostics is a function in `CHECKS`. Until the server shows names and types, an edit changes the diagnostics of its own
file only. The type checker's can change in others, so then `Workspace::news` has to look at every file, and send
those that differ.

## Checked by

- `model_after_random_edits_the_server_is_as_one_that_starts_fresh`: random edits, several at a time, in both encodings,
  with emoji, combining marks, `\r\n`, `\r` and tabs. The server's text is the client's, its diagnostics and edits are
  those of a new server, and the edits give what `rok fmt` does.
- `model_a_workspace_is_as_a_server_that_starts_fresh_sees_it`: the same for opening, closing, writing and deleting files.
- `tests/lsp.rs` runs all of it over pipes, with real files and the built binary; `src/lsp/tests.rs` has scripted
  sessions and random messages.

Numbers: [bench/README.md](../bench/README.md#language-server).

## Open

- **A folder that is deleted or moved.** Some clients report only the folder, which doesn't match `**/*.rok`, and its
  files' diagnostics stay until the server restarts.
- **Memory** grows with every name ever typed ([query.md](query.md), "What goes away"): about 25 MiB for 10,000.
- **The shared cache** (#13) isn't connected yet, so nothing is reused after a build.
