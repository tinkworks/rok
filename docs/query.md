# rok: the query core

The compiler is a set of memoised queries over one workspace (`src/query/`, #4). An edit recomputes
what read something that changed, and stops where a result comes out the same. Salsa's red-green
design [O1], our own implementation.

## Edits, then queries

Work alternates between two phases, and the borrow checker keeps them apart:

1. **`Db::sync`** (`&mut Db`) takes the edits since the last one. It parses what changed in the files, on several
   threads if there are several, and updates the inputs below. If anything changed there is a new
   revision.
2. **`View`** (shared, `Copy`) is what it returns. Queries are asked of it, from any number of threads. No
   input changes while one exists, so a query reads inputs and finds memos without a lock.

So **every key is made in a sync**, but for names nobody has defined (below) and calls that run while compiling, which `Db::call` makes
between two views. What makes keys as it runs is a phase of its own: a plugin or macro that
generates definitions runs as queries, a sync adds their rows, and the queries after it see them; the
instances of generic functions are collected after type checking the same way. That costs a barrier per
phase, and gives indices and results that don't depend on which thread came first.

## Inputs

| Input | Key | Changes when |
|---|---|---|
| `files` | the workspace | a file is added or removed; the list is ordered by path |
| `parse_file` | file | its text does |
| `items` | file | the list of its definitions' keys does |
| `def_entry` | definition | its own text does |
| `name` | a name | a definition of that name, in any file, comes or goes |

- **A file** is set by `Db::set_source` with a path relative to the workspace, separated by `/` on every
  host, and removed by `Db::remove_source`. `./a.rok` and `a.rok` are one file; an absolute path, a `..`, a
  `\` or a drive is an error. Case, Unicode form and symbolic links are not resolved: the caller passes the
  name the directory lists. Setting the same text again is no edit, nor is one undone before the next sync.
- **A definition** is a top-level `fn` or `struct`, named by its folder, namespace (value or type), name and
  `nth`, how many items of that name and namespace come before it in the folder, by path and then by order: 0 for all in
  a program without an error. All files are one folder until folders are modules ([modules.md](modules.md)), and the folder in the
  key is empty. A method's key will also have a type and a trait ([generics.md](generics.md)), as a kind of key of its own.
- **Its file is no part of the key.** The definition's row knows the file and where the item starts there, and no
  query can read either: only `View::node_span`, `View::place_span` and `View::show` do, to show a place.
- An edit in one body changes one `def_entry`, and moving an item changes none, in its file or to another. So a file
  renamed, split in two or merged into another runs no query, if one sync sees both sides of it
  (`moving_definitions_between_files_runs_no_query_and_gives_the_same_bytes`). In a sync the files that changed first give up
  the rows of items that aren't where they were, and then each item takes the row of its name. A move seen in two syncs, with the
  definition gone in between, runs its queries again.
- **Two definitions of one name** in two files are an error in the second by path, whatever the order the files came in.
  When one comes or goes, those after it get other numbers, also in files that nobody edited.
- **A name** has a row of its own (`src/query/names.rs`), which lists its definitions. So a query depends on the names
  it looks for, found or not, and on no others: a function added in one file runs only the definitions that
  use its name (`a_function_added_elsewhere_runs_only_what_uses_its_name`). What the row says is how many definitions
  there are, and the keys follow from that. A name means the first of its definitions by
  path and then by order. The row keeps its last change when its last definition goes.
- **A name nobody defined** gets its row when a query first looks for it, the one key that isn't made in a sync. Its
  number depends on which thread was first, and stays inside the `Db`: a dependency is shown, hashed and stored
  by the name itself with its definitions
  (`names_nobody_defines_say_the_same_whichever_thread_was_first`). Only such a lookup takes a lock.
- **Indices.** `DefId` and `FileId` are indices into one `Db`; nothing outside it stores them. **One is never
  given to another definition or path**, because memos hold them and `Items` compares them: a list whose
  index had changed its meaning would pass for unchanged. A definition put back gets its old `DefId`.
- **What goes away.** When a definition or file is gone, the next sync drops its text and its memos. A query
  without a memo counts as changed, so whatever read it runs again. Its row (its name and empty memos)
  stays for as long as the `Db` does, one for each name ever seen; a long-lived process that wants that
  back starts a new `Db`, as the language server does ([lsp.md](lsp.md#memory)). The rows of names stay too: one for each name ever
  defined or looked for, so also for each that someone was in the middle of typing.

## Queries

| Query | Key | Reads | Result, and what a reader sees change |
|---|---|---|---|
| `def_form` | definition | its row | the tree of its text alone; its tokens |
| `def_parse` | definition | its row, `def_form` | the same tree with text and offsets (from the item's start); the text |
| `signature` | definition | `def_form`, the `name`s of types in it | the types its users see |
| `resolve` | definition | `def_form`, its own `name` and those it uses | what each name means |
| `type_check` | definition | `def_form`, `signature`, `resolve`, and the `signature` of what it uses | the typed body and what is wrong ([types.md](types.md)) |
| `borrow_check` | definition | `type_check`, the `signature` of the structs in it, and `def_form` to word an error | what is wrong with how it uses values and references ([borrow.md](borrow.md)) |
| `mir` | definition | `borrow_check`, `type_check`, and the `signature` of what it calls and of the structs it uses | its MIR, or why it has none ([mir.md](mir.md)) |
| `codegen` | definition | `mir` | its machine code, as an `Object` ([codegen.md](codegen.md)), or why it has none |
| `comptime` | a call | the `mir` of each function that runs | its value, or why it has none ([comptime.md](comptime.md)) |

**A signature is a query of its own**, so an edit in a body is cut off there and doesn't check its callers
again (`an_edit_in_a_body_does_not_check_its_callers_again`). Type checking a body may read any
definition's `signature` and never another's `type_check`. A signature is types: renaming a parameter changes
none, and an error in a body can't. Once iteration is fused, codegen reads
the bodies of the callees it pulls in (docs/design.md), and editing one runs its fused callers' codegen.

Dependencies are whatever a query reads through its `Cx`. None of these queries can lead back to itself, so
tests ask two more (`src/query/probe.rs`): the names of a file, and what a definition uses, which
crosses files, changes from run to run and forms cycles.

### The definition's hash, and places

**The hash is of the form**: the text of each token in order, and where each ends. A token's kind follows from its text. It leaves out what `rok fmt` may change
(#26, docs/fmt.md): whitespace, comments, and the comma after a list's last element. The
tree's shape follows from the tokens, so it isn't hashed, but for one thing: an arm of a `when` ends at a line break, so which tokens begin one is hashed too, in a
definition that has any. With a mistake in it every token that begins a line is. In a definition with a syntax error (one in a
comment is left out with the comment) every comma counts, since `f(,)` is not `f()`, and `rok fmt` leaves such a file alone. If rok gets tuples, the comma in
`(x,)` has a meaning and must count.

| Reads the form | Reads the exact text (`def_parse`) |
|---|---|
| `signature`, `resolve`, `type_check`, `borrow_check`, `codegen`, plugins' checks, anything stored under a name | what shows places or comments: debug line tables, documentation, a formatter |

**A result made from the form holds no byte offset.** `Form` doesn't offer one: the query wouldn't run
again when it moved. A diagnostic points at a `NodeId` of the definition's own tree. Formatting leaves the
nodes and their order as they are, so after a comment or a blank line the diagnostic is still right without
having been made again, and `View::place_span` finds its place in the file as it is now
(`formatting_runs_nothing_after_the_form_and_changes_no_name`). Syntax errors come with the file's parse, and
have exact spans. Debug line tables hold places, so they are an artifact apart from the code (#35).

## Invalidation

A memo keeps its result, what it read in order, the revision it was last checked in and the revision its
result last changed in. Asked again in a new revision, a memo checks each dependency, in the order read,
bringing it up to date first, and runs again only if one changed since it was last checked. A run whose
result equals the old one keeps the old change revision, so what reads it doesn't run (early cutoff).

The order matters. What a query reads next follows from what it was told so far, so checking in order and
stopping at the first change never brings up to date something that the query would not have asked for.

Inside one process, results and texts are compared as values. A text or form is hashed at most once, and only
when something asks for its name.

So an edit inside one body parses the items it touches, runs that definition's queries, and checks every other
definition's memos without running them (`an_edit_in_one_body_runs_only_that_definitions_queries`). The
file's tree is brought up to date by `Tree::update` ([syntax.md](syntax.md), "One item again"). It is changed in place, or in a
copy if a caller still holds it.

## Threads

`View::check` spreads definitions over `Db::set_threads` threads (every core unless told otherwise), 32 at a
time. The first thread starts the others once it has spent 100 µs on queries that ran: an edit in one body
leaves less than that, so it starts none and costs the same on any number of cores. They are
`std::thread::scope` threads; no dependency was added.

**A query runs once a revision.** The thread that brings one up to date claims it with one
compare-and-swap on the memo's state, which holds the revision it was last checked in or the thread that has it.
A result is published in a `OnceLock`, read without a lock, and put in place of the old memo at the next
sync. Another thread that needs a claimed query sleeps until it is done; only then is a lock taken.

**A cycle is a value, never a deadlock or a panic.** A thread waits for one query at a time, so before it
sleeps it follows who waits for whom. If that leads back to itself, the queries on the way are a cycle, on one
thread or across several. Each of them gets `Err(Cycle)` as its result, with the members in the order they read
each other from the least name, and reads nothing more. The thread that finds it tells its own queries; a
thread that waited for one of them wakes to a result that names its queries, and so on round. A query outside that reads a member gets the same
error from `Cx::get`: it can report it and go on, or pass it up with `?`.

**The results are the same for any number of threads and any order of asking**: values, names, dependency
lists and cycles. Queries are pure, and each reads one thing at a time. So at the point where nothing can go
on, every stuck query waits for exactly one other, whichever ran first, and each ring among them is a cycle
that any schedule finds. Its members stop there for good, and the rest go on with the answer. Counts of runs, checks
and cut-offs are the same too; which runs were timed, and the number of a new `Cx`, are not.

A query that panics (a bug in the compiler) lets go of its claims as it unwinds, and a thread that waited
runs the query itself.

**Not chosen:**

- **Running the stages as levels**, all signatures, then all bodies: no claims at all, but a query could read only
  earlier levels, and compile-time functions, fused callees and plugins read definitions of their own level.
- **Letting two threads compute the same result** and keeping the first: no waiting, and every cycle is seen by one
  thread alone. But a parse or a compile-time function that every thread wants first would run on every core.
- **A lock per memo:** every read would take it, and a wait inside one hides the cycle.
- **rayon or salsa:** a thread that waits in rayon takes other work, on top of the stack of the query that waits,
  which can then wait for itself. Salsa is the design here, with an API and dependencies far larger
  than this.

**Checked by:**

- `model_random_edits_give_what_a_cold_build_gives_1` to `_4`: random edits that break and repair the
  syntax, with files added and removed, on 1, 2 and 8 threads that all ask for everything at once, and with a store
  that other workspaces filled. Every result, name and dependency list equals a cold build's on one thread.
- `model_moves_of_names_that_repeat_give_what_a_cold_build_gives_1` to `_4`: the same for definitions that move between files,
  where names repeat. Both models are cut into four tests by their seeds, so that each stays far from the limit of 30 s (#138).
- `src/query/model.rs`: every order of the steps of claiming, waiting and waking, for up to three threads and four
  queries, in a model of the protocol: each query runs once, nobody is left asleep, and the results are
  the same. Any one query may also panic at any point. The checker
  also has to find each of six mistakes put into the model. It takes the place of TLA+ or loom:
  it needs no tool or dependency and runs with the other tests. It assumes that atomics are sequentially
  consistent, so it says nothing about the choice of `Acquire` and `Release`, which only pair the memo's
  publication with its state.

## The shared cache (#13)

**The hash** is `StableHasher`'s: BLAKE3, 256 bits, the same on every host. It has to be
cryptographic, because a build of a stranger's branch puts their text into the cache every worktree
shares: with a weaker hash they could make two definitions with one name, and one's code would be served for
the other. The hash first written here was one, and two such definitions took under a second to find
(`regression_an_edit_between_two_texts_that_once_collided_is_seen`). Each write is framed by its type and
length, and each use has its own domain. The crate's `pure` feature needs no C compiler.

**A result's name** is a chain:

```text
name 0     = hash(compiler's build, query kind, the key: folder, namespace, name, nth)
name i + 1 = hash(name i, what was read: kind and key, the fingerprint of what it said)
```

The name after the last read is the result's (`View::content_key`). No index, pointer or path of a file
goes in, so two worktrees with the same definitions name their results alike, also if they have them in other files
(`worktrees_with_other_files_share_results`). Results stored when keys had files can't be found: the name starts from the
compiler's build.

**Looking a result up before running its query.** Because what is read next follows from the answers so far, a
name decides the read after it. An entry is stored under the name at which its lookup found nothing, and
holds the rest of the reads, each with what it said, and the result. To look a query up:

1. Get the entry under name 0. None: run the query.
2. Bring what it read up to date, in order, making the next name from each answer.
3. All say what they said then: the entry's result is the query's, and its reads are the dependencies.
4. One says something else: get the entry under the name made with the new answer, and go on from there.

So a lookup takes one entry if nothing changed and one more for each answer that differs, however many variants
of a definition are stored, and an entry under a name is right whoever wrote it, so writers need no lock.
After an edit a memo is checked first, and the store is asked only if that fails. A list of whole traces under
name 0 was the alternative: it grows with every variant, and two writers must merge it.

- **`Store`** is the trait #13 implements: `get` and `put` of bytes by name. Only tests have one now, in memory.
- **Entries** end with a hash of their name, kind and bytes: one that was cut short, added to, damaged, of
  another kind or put under another name is a miss, and the run after it writes it again.
- **What is stored:** queries with a `Codec`, today `resolve`, `type_check`, `codegen` and the values of `comptime`. A definition's form isn't: parsing
  costs less than reading it. A member of a cycle isn't either.
- A result that holds a `DefId` must write the key's name, so `Persist` gets the `Db`.
- **The compiler's build** is a hash of its own executable, because the version is the same for every
  development build. The file is opened when the first `Db` is made and read when a name is first asked for,
  so the edit loop doesn't pay for it. If it can't be read, or is another build that took the place of the running one
  ([cache.md](cache.md), "Which compiler"), `content_key` is an error and nothing is shared.
- **A front-end result** (resolve, type check) is named only by what it reads, so all targets share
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
  that may grow, so an artifact is a new variant that can't be made without these fields. Until then `codegen` makes
  code for one target, `CODE_TARGET`, with one back end. Both are constants of the compiler, and so in the name by its build. A second
  of either must come with the key.

Options and plugin hashes join the name as inputs, like a file's text. Plugins and compile-time functions
run in an interpreter of rok's MIR inside the compiler (docs/design.md): such a query reads the MIR of the
function and its arguments, and the plugin's hash, so its result is named by them.

## Monitoring (#15)

Each query kind has counters, always on: hits (already checked this revision), checked (verified
without running), loaded (found in the store), runs and cut-offs. A thread counts its own and adds them up
when it is done. One run in `DEFAULT_SAMPLE_EVERY` (64) of each kind on each thread is timed with
`Instant`, inclusive of the queries it calls and of waiting for other threads, and
`QueryStats::estimated_time` scales it up. `Db::stats` is what `rok build` will print per phase. The cost is
measured in bench/README.md.

## Open

- **Depth.** A query that reads another runs it on the same stack, 8 MiB on every thread the engine starts. A chain
  of fused callees thousands deep would overflow it; a limit belongs in the query that follows such a chain.
