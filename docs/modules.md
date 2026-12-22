# rok: modules, projects and calls by name

A design; nothing of it is built. It covers folders as modules, `pub` and `rok.toml` (#108), named arguments and default values (#118), and the parts of a
dev build that are optimized (#122).

Each rule is marked: **owner** (decided 2026-12-21), **ours** (we chose; easy to change, or it only refuses something that can be allowed later) or **open**
(a [question for the owner](#questions-for-the-owner); the text describes our recommendation).

## The rules: folders

```text
notes/                 the project: the folder with rok.toml
  rok.toml
  main.rok             the module of the project folder itself
  text.rok             the same module
  net/http/get.rok     the module net.http
  net/http/parse.rok   the same module
```

```rok
// main.rok
use net.http;

fn main() -> i64 {
    let answer = http.get(80);
    status(answer)                      // from text.rok: nothing to declare
}

// net/http/get.rok
pub struct Response { pub code: i64, retries: i64 }

pub fn get(port: i64) -> Response {
    Response { code: first_line(port), retries: 0 }     // from parse.rok
}
```

1. **A folder is a module.** All `.rok` files directly in it share their names. A folder inside it is another module, with no special rights: `net.http`
   sees no more of `net` than anyone. *Owner; no special rights: ours.*
2. **`use net.http;` names a folder,** always from the project folder, never relative to the file. So moving the file that has the line never changes it.
   *Open (question 1): the form. Question 2: where paths start.*
3. **What the folder has is written after its last part:** `http.get(80)`, `http.Response { … }`, `r: &http.Response`. A single name can't be brought in,
   and there is no `*`. *Open (question 1).*
4. **`use db.util as db_util;`** gives another word, needed when two folders end in the same one. *Ours.*
5. **`use` lines come first in a file,** and hold for that file: a file that writes `http.` needs the line. **But a word means the same folder in every file
   of a module.** `use net.http;` in one file and `use web.http;` in the next is an error that asks for `as`. So a definition keeps its meaning when it
   moves to another file. *Ours.*
6. **An unused `use` is an error,** as an unused variable is, and `rok fix` removes it. A `use` that is missing is one too, and the fix adds it if one
   folder of the program fits. *Owner: reported and fixed. An error, not a warning: ours, after the owner's "always an error" for variables.*
7. **Names that clash.** A variable hides a folder's word, as it hides a function. A `use` whose word is also a function or a type of the module, or a
   built-in type, is an error with `as` as its fix. Two definitions of one name in one folder are an error in the second, by path and then by order, as
   today. *Ours.*
8. **Folders may use each other in a circle.** Only what has no meaning is an error: a struct that contains itself, through however many folders. Projects
   may not use each other in a circle. *Open (question 3).*
9. **No re-exports.** `pub use` is refused with a message of its own. *Ours; can be added.*
10. **A folder's name has to be a rok name to be used:** `my-tool` can hold a program, but `use` can't name it. Upper and lower case count, even on a disk
    that ignores them. Hidden folders, symbolic links, `build` and `rok-failures` are never modules. *Ours.*

### `pub`

1. **Everything is private to its folder unless marked `pub`:** functions, structs, enums, traits, macros. *Owner.*
2. **A field too.** From other folders a private field can't be read, written, or given in a literal. So a struct with one is made only by its own folder,
   which can keep it right. *Open (question 4).*
3. The variants of a `pub` enum and the methods of a `pub` trait are as visible as it is. A method in an `impl` block has its own `pub`. *Ours; #104, #105
   and #109 have to agree.*
4. **A `pub` signature may name only `pub` types.** Else a caller would hold something it can't name. *Ours.*
5. `pub` means "for the whole project". There is no level between private and that. What *other* projects see is a separate list, later
   ([below](#other-projects)). *Ours.*

Privacy doesn't hide size. A private field added to a struct changes how it is passed, and at 65 bytes it is no longer copied by itself, which can be an
error in another folder. The message says which field is private and that `.copy()` is the way out.

### Programs, files and tests

1. **A folder with a `fn main` is a program,** and a project may have any number. The project folder's program is named by `rok.toml`, any other by its
   folder. `rok run tools/import` runs `main` of that folder. *Open (question 5).*
2. **`main` is never `pub`,** nothing can call it, and a folder has at most one. The folder's other names work as in any. *Ours.*
3. **In a project, a file stands for its folder:** `rok run main.rok` sees `text.rok`. In Go, `go run main.go` compiles that file alone, and a function in
   the file beside it isn't found. *Ours.*
4. **Without `rok.toml`** the paths given make one program, as [cli.md](cli.md) says, and `use` starts at the folder that was given, or the file's. *Owner:
   it still builds.*
5. **Tests are beside the code,** in any file of the folder, and see its private names. A folder of tests is an ordinary module and sees what is `pub`. A
   `use` needed only by a test is used. *Ours; #17 decides how a test is written.*
6. **`impl Trait for Type`** has to be in the folder of the trait or of the type. rok reads only the folders a program uses (below), so one anywhere else
   would change what a program means by being read or not. *Ours; it answers #109's question: "foreign" means another module.*

### `rok.toml`

```toml
name = "notes"
version = "0.1.0"
optimize = ["net.codec"]
```

- **Every key can be left out,** and an empty file is right: it marks the project folder. The program is then named after the folder, which differs between
  worktrees, so `rok` suggests a `name`. *Owner: small, with a name and a version. The rest: ours.*
- **An unknown key is an error** with "did you mean": a typo in `optimize` must not just make a program slow. *Ours.*
- **It is found** by going up from the path given, or from where rok runs, to the first folder that has one, but not past a folder with `.git`. A folder
  below with its own `rok.toml` is another project and no module of this one. *Ours.*
- **No code, no commands and no conditions** in it, ever. It is TOML with strings, lists of strings and one level of tables; the rest is refused. *Ours.*
- With it, `build/` is in the project folder, wherever `rok build` runs. *The owner left the place open until there is a project file.*

### Other projects

A package registry is not planned ([design.md](design.md)). What has to be right **now**, because names, keys and symbols depend on it:

- **The first part of a `use` is a folder of this project or the name of another project:** `use json.reader;`. If both exist, the `use` is an error. `std`
  is always the standard library.
- **A project's identity is the `name` in its own `rok.toml`,** the same whoever uses it, so two users of `json` have the same `json.Value`. Two different
  projects of one name in one program are an error.
- **A definition's key has room for the project** (below).

**Later,** without changing a program: a table `[dependencies]` with paths, versions, a lock file, a store to fetch from, and `exports`, a list of the
folders whose `pub` names other projects see. That list is why `pub` needs no second level.

## The rules: calls

```rok
fn connect(host: &str, port: i64 = 443, timeout: i64 = default_timeout()) -> i64 { … }

connect(host)                       // port 443, then default_timeout() runs
connect(host, timeout: 30)
connect(timeout: slow(), host: host)   // slow() runs first
```

1. **Every parameter can be named,** in functions and methods, but `self`. Unnamed arguments come first and fill parameters in order; named ones follow in
   any order. *Owner.* Built-ins and conversions such as `u64(x)` take no names. *Ours.*
2. **Arguments run as written, left to right,** then the defaults that are needed, in the parameters' order. Borrowing follows the same order
   ([types.md](types.md), rule 6). *Owner for the written ones; ours for defaults.*
3. **A default runs at each call that leaves the argument out,** never once for all. It means what it means where the function is: it may use private names
   of that folder. *Ours, as in Swift and Kotlin.*
4. **A default can't use another parameter,** can't fail, and can't need a capability: nothing at the call would show it. *Refusal.* Kotlin allows earlier
   parameters (`len: Int = b.size`) [K1]; in rok that is `len: i64? = none` until it is allowed.
5. **Parameters with defaults come last.** *Refusal.* Swift's guide advises the same order [S1].
6. **A default for a reference** can only be a text literal: any other value would be gone before the call. *Refusal.*
7. **`_port`, unused on purpose, is named `port:`** at the call, so using it later breaks no caller. *Ours.*
8. **Traits:** a call through a trait uses the trait's names and defaults, and an `impl` can't write defaults of its own. Kotlin does the same for
   overridden methods [K1]. A function kept in a variable has neither names nor defaults: its type doesn't have them. *Ours.*
9. **Renaming a parameter breaks callers that name it.** That is the price of names, and why they are part of the signature. *Owner.*

## The rules: optimized parts of a dev build

1. **Libraries, `std` included, and the folders in `optimize`** are compiled by Cranelift (#115) in a dev build. *Owner.* A folder in the list stands for
   those below it too. *Ours.*
2. **They still check for overflow.** A dev build then stops at the same places whether a folder is listed or not. That costs speed: 23% in the Levenshtein
   row in Rust (386 and 475 ms), and four times in a sum of `i64`s ([bench](../bench/README.md)). *Ours; the owner may object.*
3. **An optimized function takes code in from other optimized parts only,** never from the code being edited. So an edit outside never recompiles inside. A
   generic is the exception: see [below](#optimized-parts). *Ours.*
4. **The first build waits** for the optimized parts, and says so. There is no slow version in the meantime. *Owner: no swapping while a program runs.*

## What an edit makes again

A query that runs and gives the same answer as before stops what reads it.

| Edit | What runs again |
|---|---|
| A body | that definition |
| A definition moves to another file of its folder, or a file gets another name | the two files' `use` check. No definition: the program has the same bytes |
| A `use` is added | the file's check, and definitions that looked for that word |
| `pub` is put before a function | its own check, and the names of the definitions in other folders that use it, which come out the same |
| `pub` is put before a field | the struct's signature and the check of its users. No machine code |
| A definition moves to another folder | it, and what uses it |
| A folder gets another name | what uses the folder, and what in it uses other folders. The rest is found in the cache |
| A parameter gets another name | the function, and the check of its callers. No machine code of theirs |
| A default's literal changes | the function's check, and the MIR and code of the calls that leave it out |
| A default's expression changes | the function's check, and the default. No call |
| `version` in `rok.toml` | nothing |
| `optimize` in `rok.toml` | the machine code of the folders added or removed, or nothing if the cache has it |

## At each stage

### Syntax and tree

```text
file       = use* item*
use        = 'use' path ('as' ident)? ';'
path       = ident ('.' ident)*
item       = 'pub'? (fn | struct | …)
param      = 'mut'? ident ':' type ('=' expr)?
field      = 'pub'? ident ':' type
type       = ident ('.' ident)? | …
call       = '(' (arg (',' arg)* ','?)? ')'
arg        = (ident ':')? expr
literal    = ident ('.' ident)? '{' … '}'          still not in a condition: `if a.b {` opens the body
```

- **`use` has to join the words to be reserved** before milestone 1 ends. design.md's list has `pub` and not `use`. `as` is special only in a `use`.
  `http.get(80)` parses as today, as a field that is called; the names decide.

- **Pieces:** a line that begins with `pub fn`, `pub struct` and so on becomes a cut, but not one with `pub` and a field's name. `use` is no cut. An item
  then starts at its `pub`.
- **`rok fmt`** sorts the `use` lines, with comments staying at theirs. A call that doesn't fit on its line and has a named argument gets a line for each;
  it is never filled, as lists of short values are.

### The keys of definitions

Today a definition is named by its file, so moving it makes everything again. The key becomes

```text
project, folder, type, namespace, name, nth, part
```

- **project** is empty for one's own; **type** is there for a method (#105); **part** is `Default(parameter)` for a default.
- **`nth`** counts equal names in the folder, by path and then by order: 0 in every program without an error.
- **The file is no part of it.** A row knows its file, to show places, and no query can read that, as with `start` today.
- **In a sync,** files that changed give and take rows of their folder together, so a definition cut from one file and pasted into another keeps its `DefId`
  and its memos. The short way for an edit in a body (`in_step`) stays.
- **The linker gets functions in the order of their keys,** not of the files, so a move changes no byte of the program.

New inputs, each a row that changes only when its own answer does:

| Input | Says |
|---|---|
| `name(folder, word)` | the definitions of that name; for readers in the folder. Takes the place of `name(word)` |
| `public(folder, word)` | the same with whether each is `pub`; for readers elsewhere, and rule 4 of `pub` |
| `alias(folder, word)` | which folder the word stands for in this one, from the `use` lines of its files |
| `module(path)` | whether there is such a folder |
| `setting(key)` | one key of `rok.toml` |

**One query more, `file_check(file)`,** reads the file's `use` lines and which words each of its definitions used, a small result that comes from `resolve`.
It reports what is missing, unused, unknown or clashing. **A definition doesn't read whether its own file has the line.** So a program with a missing `use`
still checks everywhere else, and one mistake is one error. `resolve` asks `alias` only for the first word of `x.y` where `x` is no variable, so code within
a folder reads nothing new.

### Names in the cache

A stored result names other definitions, so a path in it ties it to a place. Two rules keep most free of it:

1. **A definition's own folder is written "own",** in its key, in what it read and in its result. Whoever loads the result puts in the folder it loads for.
2. **Before the first read outside its folder, a query reads its own folder's path.** So from there on its name has the path.

The second is needed because folders may use each other in a circle. Say `a` and `b` are copies, each with a `struct T` and a function `f` that gives a `T`
to `http.take`, which wants `a.T`. Everything `f` reads is the same in both. Without the path, `b` would get the "right" that was stored for `a`, for code
that is wrong. A test has to hold exactly this case.

What it gives: a function that uses only its own folder is found in the cache after the folder is renamed, and in another program with the same folder.
Functions of one name in two folders start at one entry, and the first answer tells them apart. This saves little while compiling is as fast as now: 100,000
lines from nothing take 28 ms as a whole process (#135). It pays for functions compiled by Cranelift, and for libraries. So it comes last below.

### Reading the files

`rok build` reads the program's folder, then the folders its `use` lines name, and so on, each round on all threads. It never lists the whole project.
`rok check` without a path reads all of it.

100,000 lines in files of equal size, ten in a folder, one thread, files already in memory (Apple M3 Max, macOS, 2026-12-22 03:14 UTC, load 11 to 14, a
program that isn't in the tree; medians of 41, the middle of three runs):

| Files | List the folders | Read | Ask each file's time |
|---|---|---|---|

| 100 | 0.14 ms | 0.73 ms | 0.09 ms |
| 1,000 | 1.4 ms | 7.2 ms | 1.1 ms |
| 10,000 | 18 ms | 111 ms | 15 ms |

So a file costs about 7 to 11 µs and a folder 14 to 18, whatever is in it. A program of 1,000 files costs 9 ms of an edit's 20 on one thread, and listing a
repository of 10,000 files to build a small tool would cost more than building it.

### Types and signatures

- **A signature gets** each parameter's name and whether it has a default, each field's `pub`, and nothing of what the default is.
- **A default is a definition of its own,** cut out in the sync like an item: `connect(port)`, a function without parameters that returns the parameter's
  type. It has its own form, names, check and MIR through the queries that exist. An error in it is reported there. The `connect` around it is checked again
  when it changes, since its text did, and comes out the same.
- **`default_value(default)`** says what a call has to do: write a constant (a number, perhaps with `-`, `true`, `false`, text, `none`, a variant without
  parts), or call the default's function. Lowering a call reads it, and type checking doesn't.
- The typed body lists a call's arguments in the order they run, each with its parameter's number. A default is checked once, for all types, so it can't
  depend on which `T` a generic gets (#109).

### Borrow checking, MIR, layout

Borrow checking takes the arguments in the order they run, and a default's value ends with the call: no new rule. **MIR needs no new operation.** The values
are made in the order written, and `call` lists them in the parameters' order. So a call whose names are in the parameters' order gives the MIR, and the
bytes, of the same call without names.

### Machine code and symbols

- **A symbol** is the folder's path, a dot and the name: `net/http.get`, `net/http.Response.parse` for a method, `net/http.connect(port)` for a default,
  `json:reader.next` in another project, and just `main` in the project folder. No name in rok can hold `/`, `:` or `(`, so none are alike. A name in the
  project folder that starts with `_` keeps the `rok.` that #135 puts before it.
- **A function's own name is in its code,** for the message when it stops. That would tie its bytes to the folder. So the stored `Object` refers to "own
  name", and the text is made when it goes into a program.
- **A default that isn't a constant costs a call** in a dev build, about 1.3 ns, as in `fib(35)`: 38 ms for 30 million calls. A release build can inline it.

### Optimized parts

- **The code's key names** the back end and, apart from it, whether overflow is checked. Both follow from the definition's project and folder, and are part
  of the key of `codegen`, never an input of everything. So another folder in `optimize` leaves the rest as it is, and a program can hold both kinds.
- **Calls across** use one convention, the one in [codegen.md](codegen.md): numbers widened to 64 bits by whoever makes them, a frame record in every
  function. **One part of it doesn't fit:** a function that can fail leaves its exit's number in x8, and Cranelift 0.134 returns values in x0 to x7 and v0
  to v7 only (`isa/aarch64/abi.rs`). The number has to move to a register both can use, best before #107 and #115 are built.
- **Panics, stack traces and the sampler** use the same runtime functions and frame pointers.
- **A generic of an optimized part** is specialized for the types it is used with. If one is from the code being edited, a change to that type recompiles it
  with the slower back end. Our proposal to #109: specialize only for types of optimized parts and built-in ones, and use the version with tables, itself
  optimized, for the others, until it is measured.
- **`items.each(|x| …)`** in code being edited is fused there, by `quick`. Listing a library doesn't make that loop fast; listing the folder does.

### Errors

New codes, numbered in `R01xx` for names and `R02xx` for calls when they are built, because other branches add codes now. Each has a fix but those marked –.
"Did you mean" offers only names that the reader may use, and a private name is reported as private, not as unknown.

| Error | Fix |
|---|---|
| no folder has this path | the closest one |
| a `use` isn't needed | remove it |
| `http` is used without its `use` in this file | add the line, if only one folder fits |
| one word stands for two folders, or for a folder and a definition | add `as` |
| a name or a field is private to its folder, or a `pub` signature names a private type | put `pub` before it |
| `main` is `pub`, or is called; projects use each other in a circle | remove `pub`; –; –, with the whole circle, one `use` a line |
| no parameter has this name; an argument is given twice, or missing (`R0204` today) | the closest one; –; –, with its name and type |
| an unnamed argument follows a named one | add its name |
| a default uses a parameter, can fail or needs a capability | – |
| a parameter without a default follows one with | move it, if nothing calls the function |
| `::`, `import`, `pub(crate)`, `pub use`, `use a.{b, c}` | the rok form, where there is one |

### Debugger, language server, other tools

- **Breakpoints and stack traces** use the symbol's form, `net/http.get`. A debugger looks a definition's file up when it shows it.
- **Optimized functions** have a mark in their artifact. The debugger shows "optimized" at the frame, "not available" for a variable it can't find, never a
  wrong value, and says that removing the folder from `optimize` shows all.
- **The language server** completes `http.` with the folder's `pub` names, writes the `use` line, changes those lines when a folder is renamed in the
  editor, and shows a call's parameter names. For `pub`, `rok fix` has to edit another file than the one with the error (#29).

## What it costs

Checking reads one input more for each word before a dot, which isn't measured: the bench program has no folders, so the step that builds this has to show
that a cold check of it doesn't get slower. An edit in a signature checks each caller again, at about 1.4 µs each on one thread
([bench](../bench/README.md)). A signature holds a name for each parameter. While running nothing costs more, but a default that isn't a constant.

## What others do, where it changed a choice

- **Circles.** Go refuses them between packages [G1]. rok doesn't need that to compile fast, because it compiles definitions. And Rust programs have them:
  counting which folders of `src` use each other, tests and the root left out, 8 of 9 crates have at least one circle (tokio 1.55, hyper 1.13, h2 0.4,
  rustls 0.23, clap_builder 4.6, regex-automata 0.4, sqlx-core 0.9 and cranelift-codegen 0.134; not serde 1.0). In rok's own compiler `check`,
  `codegen/quick`, `lower`, `mir` and `query` form one. (2026-12-22, by a script that reads `crate::` and `super::` paths, so roughly.) Refusing them would
  mean reworking the tools rok wants to port, and itself.
- **Folder names at each use** and unused imports as errors are Go's rules [G1].

[G1]: https://go.dev/ref/spec#Import_declarations
[K1]: https://kotlinlang.org/docs/functions.html
[S1]: https://docs.swift.org/swift-book/documentation/the-swift-programming-language/functions/

## The order to build it in

Each is one pull request. 1, 2, 3 and 7 can start at once; 1 and 7 both change the parser, in different functions.

| | What | Files | Needs |
|---|---|---|---|
| 1 | `use`, `pub` and dotted names parse and format; the checker says "not yet" | `src/syntax/`, `src/fmt.rs`, `src/testgen.rs`, docs/syntax.md, docs/fmt.md | |
| 2 | Keys without files, all files in one folder's row for now: moving a definition runs nothing | `src/query/{db,names,store,mir,codegen}.rs`, `src/check/persist.rs`, docs/query.md | #135 merged |
| 3 | A reader for `rok.toml`, and finding the project | `src/project.rs` (new) | |
| 4 | Folders: `alias`, `public`, `module`, `file_check`, private names and fields | `src/check/{resolve,signature,checker,code}.rs`, `src/check/uses.rs` (new), `src/query/{db,names,queries}.rs`, docs/types.md | 1, 2 |
| 5 | The commands: programs by folder, reading by `use`, `build/` in the project | `src/cli/{program,input,output}.rs`, docs/cli.md | 3, 4 |
| 6 | Symbols with folders, and code that doesn't hold its own name | `src/query/codegen.rs`, `src/codegen/quick/object.rs`, docs/link.md | 4 |
| 7 | Named arguments and `= value` parse and format | `src/syntax/parser.rs`, `src/fmt.rs` | |
| 8 | Named arguments are checked and lowered | `src/check/{signature,checker,code}.rs`, `src/lower/` | 7 |
| 9 | Defaults as definitions, and `default_value` | `src/query/{db,queries,mir}.rs`, `src/check/`, `src/lower/` | 2, 8 |
| 10 | "Own" in stored names | `src/query/{store,hash}.rs`, `src/check/persist.rs`, `src/mir/persist.rs` | 4, 6, #99 |
| 11 | `optimize`, and both back ends in one program | `src/query/codegen.rs`, `src/project.rs`, `src/codegen/` | 3, 6, #115 |

**Tests worth naming.** In 2, moving random definitions between files in one sync runs no query and gives the same bytes. In 4, random programs split over
folders mean the same as in one folder, with every name `pub` and dotted. In 9, counted, a changed literal lowers only the calls that leave it out, and a
call with names in order has the same MIR as one without. In 10, the two copies above, and that a renamed folder's functions are found.

## What the neighbors have to agree with

- **#104, enums:** in `when`, a bare `Cash` is a variant of the value's type, whichever folder that is from. Elsewhere it is `pay.Payment.Cash`.
- **#105, methods:** `impl User` is in `User`'s folder, and a method is keyed by its type. **#109, generics:** "foreign" is another module (rule 6 of
  [programs](#programs-files-and-tests)); which generics are specialized in optimized parts.
- **#113, capabilities:** `Fs`, `Net` and `Out` are built-in names that need no `use`. What a program may do is in `main`, not in `rok.toml`.
- **#107 and #115:** the exit's number leaves x8.
- **#30, macros:** a name in a macro means what it means in the macro's folder, private ones too. The list of modules trusted with assembly is a key like `optimize`.

## Questions for the owner

**1. How does code use something from another folder?** It is in nearly every file, so it can't change later.
- (a) *Name the folder at the top and write it at each use* **(recommended)**: `use net.http;`, then `http.get(80)`. Every line says where a name is from.
  Costs some repetition: `http.Response` in each signature.
- (b) *As (a), and single names too*: `use net.http { Response };`, then `Response`. Shorter lines, but two ways to write one thing. Can be added later.
- (c) *No line at the top*: `net.http.get(80)` in full each time. Nothing to keep tidy, but long.

**2. Where do folder names start?** `rok.toml` is in `notes/`.
- (a) *In the folder with `rok.toml`* **(recommended)**: `notes/net/http` is `net.http`. No rule to learn; code sits beside `docs/`.
- (b) *In `src/`*: `notes/src/net/http` is `net.http`, as Rust programmers expect. Tidier, but one folder deeper, and code outside `src/` needs another rule.

**3. May two folders use each other?** Say `orders` uses `users`, and `users` uses `orders`.
- (a) *Yes, within one project* **(recommended)**: it costs no compile time in rok. 8 of 9 Rust libraries we looked at do it, and so does rok's compiler.
- (b) *No, as in Go*: an error that shows the circle. Programs stay in layers, but people have to move code to a third folder to go on. Allowing it later
  breaks nothing; forbidding it later would.

**4. Are the fields of a `pub` struct visible to other folders?**
- (a) *Only those marked `pub`* **(recommended)**: `pub struct User { pub name: String, visits: i64 }`. The same rule as everywhere, and a folder can
  protect what it relies on. Costs a word on each open field.
- (b) *All, unless marked `private`*: shorter for plain data, but a forgotten word opens something that others then use.
- (c) *All, always*: simplest, but nothing can be protected.

**5. How does a project have several programs?**
- (a) *Any folder with a `main` is a program* **(recommended)**: `rok run tools/import`. Nothing to write down, but each small example needs a folder of its
  own.
- (b) *They are listed in `rok.toml`*: one place to look, and one more thing to keep right.
- (c) *Each file in `bin/` is a program*, as in Rust: good for many small ones, but files in that folder don't share names, unlike all others.
