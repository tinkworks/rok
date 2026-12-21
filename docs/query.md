# rok: the query core

The compiler is a set of memoised queries over one workspace (`src/query/`, #4). An edit recomputes
what read something that changed, and stops where a result comes out the same. Salsa's red-green
design [O1], our own implementation.

## Keys

- **Inputs:** a file's text, set by `Db::set_source` with a path relative to the workspace, separated by `/`
  on every host. `./a.rok` and `a.rok` are one file; an absolute path, a `..`, a `\` or a drive is an error.
  Case, Unicode form and symbolic links are not resolved: the caller passes the name the directory lists.
  Setting the same text again is no edit.
- **Definitions** are the keys of per-definition queries: each top-level `fn` or `struct`, named by its
  file, namespace (value or type), name and `nth`, how many items of that name and namespace came
  before it in the file. `DefId` and `FileId` are indices into one `Db`; nothing outside it stores
  them. A definition removed and put back gets its old `DefId`.
- **The definition table** is written by the `items` query: one row per definition, with its text.
  A row is an input of its own: an edit in one body changes one row, and moving an item changes none.

## Queries

| Query | Key | Reads | Result, and what a reader sees change |
|---|---|---|---|
| `parse_file` | file | the text | the tree; the text |
| `items` | file | `parse_file`, the text | the definitions in order; their keys only |
| `def_parse` | definition | its row | its text and the tree of that text alone (offsets from the item's start); the text |
| `resolve`, `type_check`, `codegen` | definition | the stage before | placeholders: a hash of the input, until #4's later steps replace them |

The placeholders read only their own definition. Name resolution will read the names in scope and
type checking the signatures it calls; once iteration is fused, codegen reads the bodies of the
callees it pulls in (docs/design.md). Dependencies are whatever a query reads through `Db`, so each of
these is one more `get`, and editing a callee's body then runs its fused callers' codegen.

## Invalidation

Every input change makes a new revision. A memo keeps its result, what it read in order, the
revision it was last checked in and the revision its result last changed in.
Asked again in a new revision, a memo checks each dependency, bringing it up to date first, and runs
again only if one changed since it was last checked. A run whose result equals the old one keeps
the old change revision, so what reads it doesn't run (early cutoff). A cycle is a compiler bug and
panics with the query's name.

Inside one process, results and texts are compared as values. A text is hashed at most once, and only
when something asks for its name, so an edit hashes only the definition it changed. (Today the placeholder
stages ask for every definition's, on a cold build; real stages will compare their results.)

So an edit inside one body runs `parse_file` and `items` for the file (the list is unchanged: cut off)
and that definition's queries, and checks every other definition's memos without running them
(`an_edit_in_one_body_runs_only_that_definitions_queries`). The whole file is parsed again, most of
an edit's time (bench/README.md); reparsing one item alone is the next step if profiles
call for it. `model_random_edits_give_what_a_cold_build_gives` checks, after random edits that break
and repair the syntax, that every result and its name equal a fresh database's. No real query reads
another definition yet, so it also asks a test-only one (`src/query/probe.rs`) that reads the definitions
its words name, in any file: its dependencies cross files and change from run to run.

## The shared cache (#13)

**The hash** is `StableHasher`'s: BLAKE3, 256 bits, the same on every host. It has to be
cryptographic, because a build of a stranger's branch puts their text into the cache every worktree
shares: with a weaker hash they could make two definitions with one name, and one's code would be served for
the other. The hash first written here was one, and two such definitions took under a second to find
(`regression_an_edit_between_two_texts_that_once_collided_is_seen`). Each write is framed by its type and
length, and each use has its own domain. The crate's `pure` feature needs no C compiler.

**A result's name** is `Db::content_key`: the compiler's build, the query kind, the definition's key (its
path, namespace, name and `nth`) and the fingerprint of everything the query read, in order. No index,
pointer or absolute path goes in, so two worktrees with the same sources name their results alike (tested).

- **The compiler's build** is a hash of its own executable, because the version is the same for every
  development build. The file is opened when the first `Db` is made and read when a name is first asked for,
  so the edit loop doesn't pay for it. If it can't be read, `content_key` is an error and nothing is shared.
- **A front-end result** (parse, resolve, type check) is named only by what it reads, so all targets share
  it. One that does read something of the target has that as a dependency, like a file's text.
- **An artifact** (machine code, GPU code, debug data) will also be named by what it is made for. This is the
  owner's choice in #35, not merged yet; none of it is built:
  - the back end,
  - the CPU or GPU features,
  - the instance's arguments, by a stable hash: `f<i64>` and `f<u64>` are two artifacts of one definition,
  - the artifact's kind,
  - the `Target` record: architecture, OS, device or simulator, minimum OS, SDK, page size, object format
    and CPU features.

  These belong to the query's own key, not to an input of the whole `Db`: one build holds several targets at
  once, and switching between them must not run everything again. `content_key` takes a `ResultKey`, an enum
  that may grow, so an artifact is a new variant that can't be made without these fields. Until then
  `codegen`, a placeholder, can't be named at all.

**Entries.** Results to store implement `Persist` (bytes out, the same value back). An entry ends with a
hash of its kind and bytes, so a truncated, extended, damaged or mistaken one is refused. A definition's
syntax is stored as its text, since parsing it again costs less than reading a tree; a file's parse and
items are not stored at all.

Options and plugin hashes join the name as inputs, like a file's text. Plugins and compile-time functions
run in an interpreter of rok's MIR inside the compiler (docs/design.md): such a query reads the MIR of the
function and its arguments, and the plugin's hash, so its result is named by them.

## Monitoring (#15)

Each query kind has counters, always on: hits (already checked this revision), checked (verified
without running), runs and cut-offs. One run in `DEFAULT_SAMPLE_EVERY` (64) of each kind is timed with
`Instant`, inclusive of the queries it calls, and `QueryStats::estimated_time` scales it up.
`Db::stats` is what `rok build` will print per phase. The cost is measured in bench/README.md.

## Open

Left for the next change, before real queries are built on this:

- **Parallel queries across definitions** (docs/design.md). `Query::execute` takes `&mut Db`, so one query
  runs at a time.
- **Looking a result up before running its query.** `content_key` brings the result up to date first, so it
  names what to write and saves no work. A lookup needs a name made without a run (the build, the kind and
  the definition's key) that leads to the list of what an earlier run read, checked in order.
- **Removing a file**, and a dependency on the set of files: a query that looks for a name in every file and
  finds none must run again when a file is added.
- **Freeing definitions.** A renamed definition's row and memos stay for as long as the `Db` does.
