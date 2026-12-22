# rok lsp

The language server is the compiler ([design.md](design.md), goal 11): one process for a workspace, on the
query core's `Db` ([query.md](query.md)). It lives in `src/lsp/` and is `rok::lsp::run(input, output)`; the command
is `rok lsp` ([cli.md](cli.md)), which an editor starts for `.rok` files.

It speaks the
[Language Server Protocol 3.18](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.18/specification/),
the current stable version (read on 2026-12-21; 3.19 is under development), over standard input and output.

| Today | How |
|---|---|
| The errors of `rok check`, in every `.rok` file of the workspace | `textDocument/publishDiagnostics` |
| Quick fixes, those that `rok fix` knows | `textDocument/codeAction` |
| Format a file, as `rok fmt` does | `textDocument/formatting` |

Hover, definitions and rename come next (#27).

## Threads and edits

One thread reads messages and puts them in a queue. Another takes everything that has come, in order:

1. An edit changes the server's copy of the document, and nothing else.
2. A request brings the `Db` up to date with the edits before it, and is answered from that text.
3. When the messages it took are handled, `Db::sync` parses what changed, the program is checked, and diagnostics are sent:
   first those of the documents that were edited, then of the other open ones, then of other files, 8 between two looks
   at the queue.

So the client never waits to send an edit, and **edits that come while the server is busy are checked once**, with the
last text.

**A message that comes during a check stops it** at the next definition, and nothing is told of the old text. What was checked is
kept, and the next check goes on from there. So a request or a `didClose` doesn't wait for a check. Messages that never pause can't put
diagnostics off for ever: after a check that was stopped, the next one goes on for 5 ms after a message has come, then for 10,
20 and so on, until one is done (`serve` in `src/lsp/mod.rs`).

**A request finishes with the text it was asked about**, also when an edit has come since. The protocol advises
this, and lets the client cancel what it no longer wants. A cancelled request that waits isn't run; one that runs
looks at `Document::cancel` between steps and gets the error -32800. A request runs on the thread that makes the edits, so a
slow one holds up those after it. One that takes long should run beside it with a `View`, which any number of threads may share.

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

What a program is, is *ours, not the owner's*, until `rok check` knows projects and modules ([modules.md](modules.md)).

- **Which files:** those `rok fmt` finds in the workspace's folders: `.rok` files, no hidden folder and no symlink. Each
  folder is one program with a `Db` of its own, as `rok check <folder>` takes it; one inside another belongs to the outer.
- **A program without `main`** is a library, and that is no error here, as in `rok check`. Only `rok build` needs one.
- **Two programs in one folder** share their names, so the second `main` is the error `R0103`, as `rok check` says of the folder. Add each
  program's folder to the workspace, instead of the one around them, and they are apart.
- **An open document** is as the editor has it, the others as they are on disk. The folders are read one at a time with
  messages handled in between, so a large workspace doesn't hold up the file that is being edited. Until all are read, open documents
  show their syntax errors only, and other files nothing: a name that seems to be missing may still come.
- **When only the syntax is checked:** as in `rok check`, while a file or folder can't be read, or a file has a part of rok that isn't
  built yet (`R0060`). The client's log says so, once each time it begins.
- **Changes on disk** are those the client reports. The server asks it to watch `**/*.rok`, if it can. Of a client
  that can't, the server sees no change outside the editor.
- **A document outside every folder**, or not saved yet, is a program of its own while it is open, as in `rok check <file>`. So names
  from the files beside it are missing there: open the folder.
- **An open file that becomes a symlink,** or a symlink that becomes a file, also by a folder above it, changes its program when the client reports
  it. If it doesn't, the file is as it is on disk once the document is closed.
- **A file that can't be read** has that as its one problem, at its start; one that isn't UTF-8, at the first bytes that
  are no character, as `rok check` says it.

## Diagnostics

They come from the call that `rok check` makes (`faults_while` in `src/cli/program.rs`), and a test compares them with what
`rok check --json` says: code, place, message and the other places that explain an error. Those are in `relatedInformation`, or, for a client
that doesn't take it, as lines at the end of the message.

- **An edit can cause and end errors in any file.** So after each check every file that has errors, or had some the client knows of, is
  looked at, and sent if they differ from what the client was told. An open document gets a message after every change, also when
  nothing is wrong, with its version if the client takes one.
- **Of a file with more than 1,000 errors** the first 1,000 are sent, and a last diagnostic says how many more there are. (*Ours.*)

## Quick fixes

A fix is offered where its error is, for a client that takes edits (`codeActionLiteralSupport`). The server writes no file: the client makes the
edit that a person picks. It has the document's version if the client takes one.

**`isPreferred` marks a fix that `rok fix` would make by itself** ([cli.md](cli.md#fixing-errors)): editors have a key that applies such a fix
without asking. Whether it would can depend on what the function's other errors are then, so the server makes the file's safe fixes in its
own copy of the text, looks, and takes them back (`made_by_fix` in `src/cli/program.rs`). Every other fix is offered without the mark. So are all of them until the program is
checked after an edit.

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

Another kind of error belongs in `faults_while`, where `rok check` finds it too.

## Checked by

- `model_after_random_edits_the_server_is_as_one_that_starts_fresh`: random edits, several at a time, in both encodings,
  with emoji, combining marks, `\r\n`, `\r` and tabs. The server's text is the client's, its diagnostics and edits are
  those of a new server, and the edits give what `rok fmt` does. Some checks are stopped halfway.
- `model_the_editor_shows_what_check_says`: functions with every kind of error in `tests/check/err`, in four files that are opened, edited,
  closed, written and deleted at random. What the server has told of all files is what the built `rok check --json` says of the same
  texts on disk.
- `model_a_workspace_is_as_a_server_that_starts_fresh_sees_it`: the same for opening, closing, writing and deleting files.
- `tests/lsp.rs` runs all of it over pipes, with real files and the built binary; `src/lsp/tests.rs` has scripted
  sessions and random messages.

Numbers: [bench/README.md](../bench/README.md#language-server).

## Memory

A `Db` keeps a row for every name that was ever typed ([query.md](query.md), "What goes away"). When those that are gone are more
than 10,000 and more than the program itself has, the server starts a new `Db` with the same texts, once it has nothing else to do, and checks it at
once. That is as long as the first check, and a message stops it as any other.

## Open

- **A folder that is deleted or moved.** Some clients report only the folder, which doesn't match `**/*.rok`, and its
  files stay in the program until the server restarts. So does "a folder can't be read" after it can be.
- **Several programs in one folder,** such as a folder of examples: whether each file with a `main` should be a program of its own there is
  to be decided with projects, for `rok check` and the editor alike.
- **The shared cache** (#13) isn't connected yet, so nothing is reused after a build.
