# rok: the query core

The compiler is a set of memoised queries over one workspace (`src/query/`, #4). An edit recomputes
what read something that changed, and stops where a result comes out the same. Salsa's red-green
design [O1], our own implementation.

## Keys

- **Inputs:** a file's text, set by `Db::set_source` with a path relative to the workspace. Setting the
  same text again is no edit.
- **Definitions** are the keys of per-definition queries: each top-level `fn` or `struct`, named by its
  file, namespace (value or type), name and `nth`, how many items of that name and namespace came
  before it in the file. `DefId` and `FileId` are indices into one `Db`; nothing outside it stores
  them. A definition removed and put back gets its old `DefId`.
- **The definition table** is written by the `items` query: one row per definition, with its span and
  the hash of its text. A row is an input of its own: an edit in one body changes one row, and moving
  an item changes its span but not its hash.

## Queries

| Query | Key | Reads | Result, and what its fingerprint covers |
|---|---|---|---|
| `parse_file` | file | the text | the tree; the text's hash |
| `items` | file | `parse_file`, the text | the definitions in order; their keys only |
| `def_parse` | definition | its row | its text and the tree of that text alone (offsets from the item's start); the text's hash |
| `resolve`, `type_check`, `codegen` | definition | the stage before | placeholders: a hash of the input, until #4's later steps replace them |

The placeholders read only their own definition. Name resolution will read the names in scope and
type checking the signatures it calls; once iteration is fused, codegen reads the bodies of the
callees it pulls in (docs/design.md). Dependencies are whatever a query reads through `Db`, so each of
these is one more `get`, and editing a callee's body then runs its fused callers' codegen.

## Invalidation

Every input change makes a new revision. A memo keeps its result, a 128-bit fingerprint of it, what it
read in order, the revision it was last checked in and the revision its fingerprint last changed in.
Asked again in a new revision, a memo checks each dependency, bringing it up to date first, and runs
again only if one changed since it was last checked. A run whose fingerprint equals the old one keeps
the old change revision, so what reads it doesn't run (early cutoff). A cycle is a compiler bug and
panics with the query's name.

So an edit inside one body runs `parse_file` and `items` for the file (the list is unchanged: cut off)
and that definition's queries, and checks every other definition's memos without running them
(`an_edit_in_one_body_runs_only_that_definitions_queries`). The whole file is parsed again: 4.2 ms
on the 100k-line program (bench/README.md); reparsing one item alone is the next step if profiles
call for it. `model_random_edits_give_what_a_cold_build_gives` checks, after random edits that break
and repair the syntax, that every result equals a fresh database's.

## The shared cache (#13)

Hashes are `StableHasher`'s, the same on every host and in every run, pinned by known answers. A
per-definition result's name in a store is `Db::content_key`: the compiler's version, the query
kind, the definition's key (its relative path, namespace, name and `nth`) and the fingerprint of
every dependency in order. No index, pointer or absolute path goes in, so two worktrees with the same
sources name their results alike (tested). For a definition's parse, that is the hash of its own
text; further down, the hashes of the results it read.

Results to store implement `Persist` (bytes out, the same value back). A definition's syntax is
stored as its text, since parsing it again costs less than reading a tree; a file's parse and items
are not stored at all. To look a result up before running it, the store keeps the dependency list of
the run that made it: checking those dependencies gives the content key. The target, options and
plugin hashes join the key as inputs, like a file's text. Plugins and compile-time functions run in
an interpreter of rok's MIR inside the compiler (docs/design.md): such a query reads the MIR of the
function and its arguments, and the plugin's hash, so its result is named by them.

## Monitoring (#15)

Each query kind has counters, always on: hits (already checked this revision), checked (verified
without running), runs and cut-offs. One run in `DEFAULT_SAMPLE_EVERY` (64) of each kind is timed with
`Instant`, inclusive of the queries it calls, and `QueryStats::estimated_time` scales it up.
`Db::stats` is what `rok build` will print per phase. The cost is measured in bench/README.md.
