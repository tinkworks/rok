# rok: modules, projects and calls by name

A design. Built so far: step C1 of [the order](#the-order-to-build-it-in), `src/project/`, which reads `rok.toml` and finds a project's files. No command
uses it yet. It covers folders as modules, `pub` and `rok.toml` (#108), named arguments and default values (#118), and the parts of a
dev build that are optimized (#122).

Each rule is marked: **owner** (decided 2026-12-21 and 22), or **ours** (we chose; easy to change, or it only refuses something that can be allowed later).

## The rules: folders

```text
notes/                     the project: the folder with rok.toml
  rok.toml
  src/main.rok             the program notes
  src/text.rok             the same module as main.rok
  src/net/http/get.rok     the module net.http
  src/net/http/parse.rok   the same module
  src/bin/import.rok       a program of its own, import
```

```rok
// src/main.rok
use net.http;

fn main() -> i64 {
    let answer = http.get(80);
    status(answer)                      // from text.rok: nothing to declare
}

// src/net/http/get.rok
pub struct Response { pub code: i64, retries: i64 }

pub fn get(port: i64) -> Response {
    Response { code: first_line(port), retries: 0 }     // from parse.rok
}
```

1. **A folder is a module.** All `.rok` files directly in it share their names. A folder inside it is another module, with no special rights: `net.http`
   sees no more of `net` than anyone. *Owner, 2026-12-22.*
2. **`use net.http;` names a folder,** always from `src/`, never relative to the file: `src/net/http` is `net.http`. So moving the file that has the line
   never changes it. The files directly in `src/` have no folder name, so no other folder and no program in `src/bin/` can use them: what is shared goes in
   a folder. *Owner; the last part follows from it.*
3. **What the folder has is written after its last part:** `http.get(80)`, `http.Response { … }`, `r: &http.Response`. A single name can't be brought in,
   and there is no `*`. *Owner: "Name the folder, write it each time".*
4. **`use db.util as db_util;`** gives another word, needed when two folders end in the same one. *Ours.*
5. **`use` lines come first in a file,** and hold for that file: a file that writes `http.` needs the line. **But a word means the same folder in every file
   of a module.** `use net.http;` in one file and `use web.http;` in the next is an error that asks for `as`. So a definition keeps its meaning when it
   moves to another file. *Ours.*
6. **An unused `use` is an error,** as an unused variable is, and `rok fix` removes it. A `use` that is missing is one too, and the fix adds it if one
   folder of the program fits. *Owner: reported and fixed. An error, not a warning: ours, after the owner's "always an error" for variables.*
7. **Names that clash.** A variable hides a folder's word, as it hides a function. A `use` whose word is also a function or a type of the module, or a
   built-in type, is an error with `as` as its fix. Two definitions of one name in one folder are an error in the second, by path and then by order, as
   today. *Ours.*
8. **Folders may use each other in a circle.** Only what has no meaning is an error: a struct that contains itself, through however many folders. rok can
   show the circles. *Owner.* Projects may not use each other in a circle. *Ours.*
9. **No re-exports.** `pub use` is refused with a message of its own. *Ours; can be added.*
10. **A folder's name has to be a rok name:** `use` can't name `my-tool`, though a project may be called so ([below](#roktoml)). Upper and lower case count, even on a disk that ignores them. Hidden folders
    and symbolic links are never modules. *Ours.*
11. **Between items there are only definitions:** a file has no values at its top, and none that change. Constants come with #31. *Ours.*

### `pub`

1. **Everything is private to its folder unless marked `pub`:** functions, structs, enums, traits, macros. *Owner.*
2. **A field too.** From other folders a private field can't be read, written, or given in a literal. So a struct with one is made only by its own folder,
   which can keep it right. *Owner.* Printing by itself leaves it out in other folders and writes `..` for it ([generics.md](generics.md)).
3. The cases of a `pub` enum and the methods of a `pub` trait are as visible as it is. A method in an `impl` block has its own `pub`. *Ours (#104, #105, #109).*
4. **A `pub` signature may name only `pub` types.** Else a caller would hold something it can't name. *Ours.*
5. `pub` means "for the whole project". There is no level between private and that. What *other* projects see is a separate list, later
   ([below](#other-projects)). *Ours.*

Privacy doesn't hide size. A private field added to a struct changes how it is passed, and at 65 bytes it is no longer copied by itself, which can be an
error in another folder. The message says which field is private and that `.copy()` is the way out.

### Programs, files and tests

1. **`src/main.rok` is the project's program,** named by `rok.toml`, **and each file in `src/bin/` is a program of its own,** named after the file. *Owner.*
   The first is a module with the other files directly in `src/`; `main` may be in any of them. *Ours.*
2. **A file in `src/bin/` shares no names,** not with the file beside it nor with `src/`: it is a module alone, and reaches the folders by `use`. `src/bin/`
   has no folders in it, and nothing can `use bin`. Its files may have any name, such as `my-tool.rok`; two programs of one name are an error. *Ours.*
3. **`main` is never `pub`,** nothing can call it, and one in any other folder is an error that says to move it to `src/bin/`. `rok run` runs the project's
   program and `rok run src/bin/import.rok` that one; `rok build` without a path builds all. **A file elsewhere in `src/` stands for its module:** `rok run
   src/main.rok` sees `text.rok`, which `go run main.go` in Go wouldn't. *Ours.*
4. **Without `rok.toml`** the paths given make one program, as [cli.md](cli.md) says, and `use` starts at the folder that was given, or the file's. No
   `src/` is needed, and `bin` means nothing special. *Owner: it still builds. The rest: ours.*
5. **Tests are beside the code,** in any file of the folder, and see its private names. A folder of tests in `src/` is an ordinary module and sees what is
   `pub`. A `use` needed only by a test is used. *Ours; #17 decides how a test is written.*
6. **`impl Trait for Type`** has to be in the folder of the trait or of the type. rok reads only the folders a program uses (below), so one anywhere else
   would change what a program means by being read or not. The type is the one before its `<`: for `Vec<User>` it is `Vec`. A trait's methods need no `use`.
   *Owner; generics.md (#109) has the details.*

### `rok.toml`

```toml
name = "notes"
version = "0.1.0"
optimize = ["net.codec"]          # src/net/codec
native = ["json"]                 # a library that may call code that isn't rok
```

- **Every key can be left out,** and an empty file is right: it marks the project folder. The program is then named after the folder, which differs between
  worktrees, so `rok` suggests a `name`. *Owner: small, with a name and a version. The rest: ours.*
- **A project may be named `my-tool`,** and code imports it as `my_tool`, as in Rust. *Owner, 2026-12-22.* Wherever the name is a file or a command, and in
  messages, it stays `my-tool`: the program is `build/my-tool`. *Ours.*
- **An unknown key is an error** with "did you mean": a typo in `optimize` must not just make a program slow. *Ours.*
- **`native` names the libraries that may call code that isn't rok.** The project's own code always may (capabilities.md, #113). *Owner; its name: ours.*
- **It is found** by going up from the path given, or from where rok runs, to the first folder that has one, but not past a folder with `.git`. A folder
  below with its own `rok.toml` is another project and no module of this one. *Ours.*
- **No code, no commands and no conditions** in it, ever. It is TOML with strings, lists of strings and one level of tables; the rest is refused. *Ours.*
- With it, `build/` is in the project folder, wherever `rok build` runs. *The owner left the place open until there is a project file.*

What the reader of the file adds to this. *All of it ours:*

- **Values:** `name` is a rok name of at most 100 characters and not `std`, but it may have `-` in it, one at a time and neither first nor last. So with `_`
  for each `-` it is what a `use` can write. `native` has libraries by their own `name`, with the `-`, and no two that a `use` would write the same way, such
  as `my-json` and `my_json`. `version` is three numbers, `0.1.0`, with nothing after them. A folder in `optimize` has to have code, in
  it or below it. The files directly in `src/` can't be named there, and neither can `bin` or `std`. `native` may not name the project itself, with `-` or `_`. That a library
  in it exists can't be checked before there are dependencies.
- **A key given twice, or an entry twice in one list,** is an error.
- **Writing:** a text is in `"`, on one line and without escapes. Quoted and dotted keys, texts in `'` or `"""`, control characters, and
  those that change the direction of text are refused. Others that nobody can see, such as U+200B, can stand only in a comment.
  There are no tables until `[dependencies]` comes.
- **The file itself** has to be a file, not a symbolic link, of at most 64 KiB. If anything called `rok.toml` is wrong, that is an error: rok doesn't go on
  to a folder above.

**Which files belong to a project.** *Ours, but for the rules above:*

- **Where a path really is** decides its project: a link to a file or a folder is followed first, and then rok goes up. Below `src/` no link is followed, so
  there are no circles, and `src` itself may not be one.
- **A folder below `src/` with its own `.git`** is left out, as one with a `rok.toml` is: going up from there wouldn't reach this project. Projects elsewhere
  below the folder, outside `src/`, aren't looked for, since they can't have files of this one.
- **Hidden files** are left out like hidden folders: `._get.rok` is what macOS writes beside `get.rok` on some disks. `rok fmt` and `rok check` do take them
  when they search a folder.
- **A folder whose name isn't a rok name** is an error if there is a rok file in it or below it, and may be there otherwise. So is `src/std`, a folder in
  `src/bin/`, and a project without `src/`.
- **Two rok files or two folders in one place whose names differ only in letter case** are an error, since macOS and Windows take them for one. So are
  `Rok.toml` and `Src` where the disk finds them under the right names. `src/Main.rok` isn't `src/main.rok`, on any disk.
- **The project has a program of its own only if there is a `src/main.rok`.** With `src/bin/main.rok` beside it there are two, `notes` and `main`. They
  clash only if the names are equal, letter case aside: `my-tool` and `my_tool` are two files on every disk, and nothing can `use` a program.
- **A folder that can't be read,** or a rok file whose name isn't UTF-8, is an error, and the rest is still listed.

### Other projects

A package registry is not planned ([design.md](design.md)). What has to be right **now**, because names, keys and symbols depend on it:

- **The first part of a `use` is a folder of this project or the name of another project,** with `_` for each `-`: `use json.reader;`. If both exist, the `use` is an error. `std`
  is always the standard library ([library.md](library.md)).
- **A project's identity is the `name` in its own `rok.toml`,** the same whoever uses it, so two users of `json` have the same `json.Value`. Two different
  projects of one name in one program are an error. So are two whose names differ only in `-` and `_`: a `use` couldn't tell them apart. *Ours.*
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
   any order. *Owner: names and defaults. The order: ours (#118).* Built-ins and conversions such as `u64(x)` take no names. *Ours.*
2. **Arguments run as written, left to right,** then the defaults that are needed, in the parameters' order. Borrowing follows the same order
   ([types.md](types.md), rule 6). *Owner for the written ones; ours for defaults.*
3. **A default runs at each call that leaves the argument out,** never once for all. It means what it means where the function is: it may use private names
   of that folder. *Ours, as in Swift and Kotlin.*
4. **A default can't use another parameter,** can't throw, and can't need a capability: nothing at the call would show it. *Refusal.* Kotlin allows earlier
   parameters (`len: Int = b.size`) [K1]; in rok that is `len: i64? = none` until it is allowed.
5. **Parameters with defaults come last.** *Refusal.* Swift's guide advises the same order [S1].
6. **A default for a reference** can only be a text literal: any other value would be gone before the call. *Refusal.*
7. **`_port`, unused on purpose, is named `port:`** at the call, so using it later breaks no caller. *Ours.*
8. **Traits:** a call through a trait uses the trait's names and defaults, and an `impl` can't write defaults of its own. Kotlin does the same for
   overridden methods [K1]. A function kept in a variable has neither names nor defaults: its type doesn't have them. *Ours.*
9. **Renaming a parameter breaks callers that name it.** That is the price of names, and why they are part of the signature. *As design.md says.*

## The rules: optimized parts of a dev build

1. **Libraries, `std` included, and the folders in `optimize`** are compiled by Cranelift (#115) in a dev build. *Owner.* A folder in the list stands for
   those below it too. *Ours.*
2. **They still check for overflow.** A dev build then stops at the same places whether a folder is listed or not. That costs speed: 23% in the Levenshtein
   row in Rust (386 and 475 ms), and four times in a sum of `i64`s ([bench](../bench/README.md)). *Ours; the owner may object.*
3. **An optimized function takes code in from other optimized parts only,** never from the code being edited. So an edit outside never recompiles inside.
   *Ours.*
4. **An instance of a generic with a type from the code being edited is compiled by `quick`,** any other of an optimized part by Cranelift. So a field added
   to `User` sends no `Vec<User>` through the slow back end. *Ours.*
5. **The first build waits** for the optimized parts, and says so. There is no slow version in the meantime. *Ours; #122 records that the owner chose this
   over swapping code while a program runs.*

## What an edit makes again

A query that runs and gives the same answer as before stops what reads it.

| Edit | What runs again |
|---|---|
| A body | that definition, and the code of every function that fuses it. For a generic, each shape it is used with |
| A struct begins to own memory, or gets a field | its signature; the check of its users, and borrow checking, MIR and code of those that hold one by value, instances such as `Vec<User>` included |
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
type       = ident ('.' ident)* args? | …            args: `<A, B>` (#109)
call       = '(' (arg (',' arg)* ','?)? ')'
arg        = (ident ':')? expr
pattern    = ident ('.' ident)* …                    at most three parts: `pay.Payment.Cash` (#104)
literal    = ident ('.' ident)* '{' … '}'          still not in a condition: `if a.b {` opens the body
```

- **`use` has to be reserved** before milestone 1 ends, in the one pull request that reserves all words. `as` is special only in a `use`. `http.get(80)`
  parses as today, as a field that is called; the names decide.
- **Pieces:** a line that begins with `pub fn`, `pub struct` and so on becomes a cut, but not one with `pub` and a field's name. `use` is no cut. An item
  then starts at its `pub`. An `fn` or `pub fn` at the start of a line inside an `impl` or `trait` is a bad cut, and needs the check that
  [syntax.md](syntax.md) asks for, with a test: the tree must not depend on the number of threads.
- **`rok fmt`** sorts the `use` lines, with comments staying at theirs. A call that doesn't fit on its line and has a named argument gets a line for each;
  it is never filled, as lists of short values are.

### The keys of definitions

A definition is named by its folder and not by its file (built in #161, with all files as one folder), so moving it makes nothing again. With folders and
methods the key becomes

```text
project, folder, type, trait, namespace, name, nth, part
```

- **project** is empty for one's own; **type** and **trait** are there for a method (#105, #109), each with its own project and folder, so `show` of two
  traits on one type are two keys. **folder** is `bin/import` for a program in `src/bin/`; **part** is `Default(parameter)` for a default.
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

`rok build` reads the program's module, then the folders its `use` lines name, and so on, each round on all threads. It never lists the whole project. `rok
check` without a path reads all of it.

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
- **`default_value(default)`** says what a call has to do: write a constant (a number, perhaps with `-`, `true`, `false`, text, `none`, a case without
  parts), or call the default's function. Lowering a call reads it, and type checking doesn't.
- The typed body lists a call's arguments in the order they run, each with its parameter's number. A default is checked once, for all types, so it can't
  depend on which `T` a generic gets (#109).

### Borrow checking, MIR, layout

Borrow checking takes the arguments in the order they run, and a default's value ends with the call: no new rule. **MIR needs no new operation.** The values
are made in the order written, and `call` lists them in the parameters' order. So a call whose names are in the parameters' order gives the MIR, and the
bytes, of the same call without names.

### Machine code and symbols

- **A symbol** is the folder's path, a dot and the name: `net/http.get`, `net/http.Response.parse` for a method, `net/http.Response[text.Show].show` for a
  trait's, wherever the `impl` stands, `net/http.connect(port)` for a default, `json:reader.next` in another project, `bin/import.main`, and just `main` for
  what is directly in `src/`. No name in rok can hold `/`, `:`, `[` or `(`, so none are alike. A name directly in `src/` that starts with `_` keeps the
  `rok.` that #135 puts before it.
- **A function's own name is in its code,** for the message when it stops. That would tie its bytes to the folder. So the stored `Object` refers to "own
  name", and the text is made when it goes into a program.
- **A default that isn't a constant costs a call** in a dev build, about 1.3 ns, as in `fib(35)`: 38 ms for 30 million calls. A release build can inline it.

### Optimized parts

- **The code's key names** the back end and, apart from it, whether overflow is checked. Both follow from the definition's project and folder, and are part
  of the key of `codegen`, never an input of everything. So another folder in `optimize` leaves the rest as it is, and a program can hold both kinds.
- **Calls across** use one convention, the one in [codegen.md](codegen.md): numbers widened to 64 bits by whoever makes them, a frame record in every
  function. **One part of it doesn't fit:** a function that can throw leaves its exit's number in x8, and Cranelift 0.134 returns values in x0 to x7 and v0
  to v7 only (`isa/aarch64/abi.rs`). **It moves to x2** (proposed): a result takes x0 and x1 at most, and Cranelift can return three numbers. Best before
  anything uses exits.
- **Panics, stack traces and the sampler** use the same runtime functions and frame pointers.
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
| `main` is `pub`, is called, or is outside `src/` and `src/bin/`; projects use each other in a circle | remove `pub`; –; –; –, with the whole circle, one `use` a line |
| no parameter has this name; an argument is given twice, or missing (`R0204` today) | the closest one; –; –, with its name and type |
| an unnamed argument follows a named one | add its name |
| a default uses a parameter, can throw or needs a capability | – |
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

Five designs are built together, in one order: ten lanes, agreed in the review of #136, #140, #141, #142 and #143. These are the pull requests of this
document and what they wait for. Inside a lane, steps go one after the other.

| | What | Files under `src/` | Waits for |
|---|---|---|---|
| A1, A2 | All words and code ranges at once; then the parser and `rok fmt` split into files | `syntax/`, `fmt/` | #126, #125 |
| A3 | `use`, `pub`, and the items of the other designs; cuts | `syntax/parser/items.rs`, `syntax/pieces.rs`, `fmt/items.rs` | A2 |
| A4, A5, A6 | Defaults on the first line; dotted types; named arguments | `syntax/parser/{first_line,types,exprs}.rs`, `fmt/` | A2 |
| C1 | A reader for `rok.toml`; finding the project, `src/` and `src/bin/` | `project.rs` (new) | |
| C2 | Keys with the trait. Without files, and all in one folder for now, they are built: moving a definition runs nothing | `query/{db,names,store,mir,codegen}.rs`, `check/persist.rs` | |
| B3 | Folders: `alias`, `public`, `module`, `file_check`, private names and fields | `check/{resolve,signature,uses}.rs`, `query/{db,names,queries}.rs` | A3, A5, C2, B2 (the checker split) |
| C4 | The commands: programs, reading by `use`, `build/` in the project | `cli/{program,input,output}.rs` | B3, C1 |
| C5 | Symbols with folders, and code that doesn't hold its own name | `query/codegen.rs`, `codegen/quick/object.rs` | C3 (methods as definitions) |
| F1 | The exit's number moves from x8 to x2 | `codegen/quick/{convention,call,region}.rs` | |
| B8 | Named arguments are checked; then defaults as definitions, and `default_value` | `check/signature.rs`, `check/checker/calls.rs`, `query/queries.rs` | B7 (generics without bounds) |
| D6 | Named arguments and defaults are lowered | `lower/calls.rs` | B8 |
| C8 | "Own" in stored names; then `optimize`, and both back ends in one program | `query/{store,hash,codegen}.rs`, `mir/persist.rs` | C6 (instances), #115 |

C1 and F1 can start at once. **Tests worth naming.** In C2, moving random definitions between files in one sync runs no query and gives the same bytes, and an `impl` added above another
renumbers nothing. In B3, random programs split over folders mean the same as in one folder, with every name `pub` and dotted. In D6, counted, a changed
literal lowers only the calls that leave it out, and a call with names in order has the same MIR as one without. In C8, the two copies above, and that a
renamed folder's functions are found.

## What the neighbors have to agree with

- **#104, enums:** in `when`, a bare `Cash` is a case of the value's type, whichever folder that is from. Elsewhere it is `pay.Payment.Cash`.
- **#105, #109, methods and generics:** `impl User` is in the folder that defines `User`; an `impl` of a trait in the trait's or the type's. A method's key
  has both. Which back end an instance gets is rule 4 of [optimized parts](#the-rules-optimized-parts-of-a-dev-build).
- **#113, capabilities:** `Fs`, `Net` and `Out` are built-in names that need no `use`. What a program may do is in `main`, not in `rok.toml`.
- **#107 and #115:** the exit's number is in x2.
- **Error codes:** names in `R01`, calls in `R02`. The other designs have ranges of their own.
- **#30, macros:** a name in a macro means what it means in the macro's folder, private ones too. The list of modules trusted with assembly is a key like
  `optimize`.

**Error codes** of `rok.toml` and a project's folders are `R11`, listed in [reference/errors.md](reference/errors.md).

**Why rok reads `rok.toml` itself.** The file allows so little of TOML that a library would mostly read what has to be refused. The crate `toml` 1.2 (features
`parse` and `std`) brings five crates more, adds 102 KB to a small program of 340 KB, and 0.55 s to its build from nothing in the dev profile (0.21 to 0.76 s).
`toml_edit` 0.25 brings seven, 137 KB and 1.07 s (Apple M3 Max, 2026-12-22 11:31 UTC, load 13, two jobs, one build each). For a list without its `]`,
`toml` reports one error in the line below, a missing comma. rok points at the `[` and goes on with the next key.

## What the owner answered

2026-12-22. Nothing here is open.

| Question | Answer | Not chosen |
|---|---|---|
| How code uses another folder | `use net.http;`, then `http.get(80)` | single names too: can be added later; the full path each time |
| Where names start | in `src/` | in the folder with `rok.toml`, which we recommended |
| Several programs | each file in `src/bin/` | any folder with a `main`, which we recommended; a list in `rok.toml` |
| Folders that use each other | allowed inside one project, and rok can show the circles | an error, as in Go |
| Where `impl Trait for Type` stands | in the folder of the trait or of the type | anywhere in the project; anywhere |
| Who may call code that isn't rok | your project, and libraries that `rok.toml` names | anyone; only files listed as trusted |
| Fields of a `pub` struct | only those marked `pub` are visible | all; all but those marked `private` |
