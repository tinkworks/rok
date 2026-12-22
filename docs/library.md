# rok: how the standard library gets into a program

A design; nothing of it is built. What the library offers is in the documents on [modules](modules.md), generics (#109), memory (#111) and
capabilities (#113). Here is where its source lies, how it is compiled, and what it costs a program. Everything is **ours** and can still change, but for the
**question** at the end and what is marked as the owner's.

## Where it lies

1. **In rok's own repository, in `std/`,** as `.rok` files. It is a project named `std`, and each folder in it is a module, as in any other: `std/json/` is
   `std.json`. Its folders stand directly in `std/`, without `src/`. The files directly in
   `std/`, such as `std/map.rok`, are what the list in rule 6 leads to.
2. **The `rok` program carries it.** Building rok puts the files into the executable. So there is no folder to install or to find, a rok always has the library
   that fits it, and one copied file is a whole compiler. The price is the size of the text. `std/` joins what `build.rs` makes the compiler's mark from, so
   another library is another compiler ([cache.md](cache.md)), and no result of one is taken for the other's.
3. **To read it,** the debugger and "go to definition" write the file that they show into the cache's folder, read-only. Errors name it as `std/raw/vec.rok:12:5`.
   A `rok` that was built for development reads `std/` from the repository instead, so an edit there doesn't need rok built again.
4. **Nobody else can be `std`.** A `rok.toml` with that name is an error, and so is a folder `src/std`. That matters because the library may do more:
   - **Only `std/raw/` may use `Raw<T>`, `alloc`, `grow` and `free`** (memory.md). It holds `Box`, `Vec`, `Table` and what `String` stands on: this is the
     one trusted module, and the checker looks at the project and the folder in a definition's key, never at a path on the disk.
   - Only `std` may name the runtime's stubs, such as the one that opens a file (capabilities.md).

## What a program can name

5. **`use std.json;`, then `json.parse(text)`,** as with any project (*the form is the owner's*).
6. **A short list of names needs no `use`** (*open*): `Box`, `Vec`, `Map`, `Set`, `String`, `Range`, `Seq`, `Iterator`, `Sequence`, the traits `Equal`,
   `Ordered`, `Show`, `Key`, `Copy` and `Number`, functions such as `parse` and `print`, and the capabilities with their error types. The list says for each
   name which definition it is, since a folder can't re-export. It stands in one file in the compiler, and a test compares it with this text.
7. **A program's own definition wins over a name on that list,** so a new name there breaks no program. `i64`, `bool` and the other types that the compiler
   itself knows stay an error, as modules.md says.

## How it is compiled

8. **By the same queries as every other definition.** Its folders are read as those of a program: only when a `use`, or a name on the list, asks for them. A
   method that isn't called and a trait's impl that nobody looks for are never checked. `rok check` reports no errors in it: rok's own CI does that.
9. **Its results are in the shared cache** under the names that all results have. They hold no path of the program, so whatever one project compiled of it, every
   other one and every worktree of the same user finds. A new version of rok begins afresh.
10. **In a dev build it is optimized** (*owner*, #122). A generic function with a type from the code being edited is made by `quick`, any other once by
    Cranelift, for each shape. So the first program on a machine that uses `Map<String, i64>` waits for it, and none after that.
11. **rok ships no compiled code of it at first.** If that first wait is too long, CI can ship a pack of the cache with each release: the names are the same, so
    nothing else changes. That is to be measured when `Map` is there.
12. **Compile-time functions and plugins** run its MIR in the interpreter, as they do any function's.

## What a program pays that uses none of it

- **In the program: nothing.** Only functions that `main` can reach are compiled and linked, of the library as of the program itself.
- **While compiling: a look at the list** for each name that the program doesn't define. The list is a table made when rok is built, with the folder and the
  file of each name, so no file of the library is parsed for it. Methods and impls are looked up by the type's name, and only the folder of a type that is used is read.
- **For scale:** the parser takes about 42 ns a line ([bench](../bench/README.md#parse)), so 10,000 lines read in full would add about 0.4 ms (estimated) to the 1.9 ms
  of a cold `rok build` of hello world. The limit we propose for a program without the library is 0.05 ms, measured by the step that builds this.

## The order to build it in

In the common order of this milestone (modules.md): first a step of lane C, after C1 and B3, which gives `std` its key, puts the files into `rok` and has the
list with one name on it, in `src/std.rs`, `build.rs` and `src/check/resolve.rs`. I1 (`Vec`) needs it. A test builds hello world and finds no function of the
library in it; another adds a definition to the library and sees that no result of a program that doesn't use it changes.

## Question for the owner

**Which names of the library work without a `use`?** Hard to change: taking a name away later breaks programs.

- (a) **A short, fixed list: lists, maps, text, the basic traits, and `Fs` and its like. Recommended.** Everything else is written `use std.json;`. Small
  programs need no first lines, and a reader has about thirty names to know.
- (b) None but `i64` and the like: every file writes `use std.map;` and `map.Map`. Nothing is hidden, but nearly every file begins with the same lines.
- (c) All of the library: nothing to write, but one can't see where a name comes from, and each new one can be confused with a program's own.
