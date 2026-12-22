# rok: memory and text

A design, nothing of it built: values that own memory and when they are dropped, `Box`, `Vec`, `Map` and the allocator under them (#111), and `String`, slices
of text and `f"…"` (#112). Each rule is the **owner's**, **ours** (the owner can change it) or a
**refusal** (an error now that can be allowed later without breaking a program). Generics, `Show`, `Copy` and `Seq` are those of the
generics design (#109).

```rok
fn count_words(text: &str) -> Map<String, i64> {
    let mut counts: Map<String, i64> = Map.new();
    for word in text.split_spaces() { *counts.at_or(word, 0) += 1; }
    counts                                      // moved out: nothing is copied or dropped
}

fn main() {
    let text = "one two one";
    let counts = count_words(text);
    counts.each(|word, n| print(f"{word}: {n}"));       // one: 2 and two: 1, in no fixed order
}                                               // `counts` is dropped here, with the words in it
```

## The main choices

| Question | Answer |
|---|---|
| When is a value dropped? | At a point the compiler knows, always. No hidden flags are kept while the program runs |
| Which allocator? | One of our own: pages for each size and thread. 1.4 to 2.4 times as fast as macOS's in programs like a compiler, a server and a tool |
| Which map? | hashbrown's design, without a fixed order, with a fast keyed hash and a guard against attacks |
| What is text? | UTF-8, always. Lengths and positions are bytes, and a cut inside a character stops the program |
| What does `f"…"` cost? | One allocation for a new text, none when it goes into another text or is printed |

## When a value is dropped

A type **owns** memory if it is a `Box`, `Vec`, `Map` or `String`, has a field or a case that owns, or is a library type that has something to give back, such
as an open file. To drop a value is to free what it owns.

1. **At the end of its scope** (*design.md's*). Variables go in the reverse of the order they were made; fields, elements and entries in the order they have
   (*ours, as in Rust*).
2. **A moved value isn't dropped.** `let b = a;`, `f(a)`, `return a` and `Card { owner: a }` hand it on, and the new owner drops it. A parameter taken by value
   belongs to the function that was called.
3. **If only one way gives a value away, the other ways drop it where they meet** (*ours*):

   ```rok
   let names = load();
   if archive { store(names); } else { print("kept"); }     // the `else` drops `names` at its end
   work();                                                  // `names` holds nothing, whichever way was taken
   ```

   Using `names` after the `if` is an error in Rust too, so nothing is lost. What differs is the time: Rust drops it at the end of the function, and keeps a
   hidden flag that says whether to. The same holds for `when`, for the `break`s of a loop, and for the end of a loop's body against its start.
4. **`x = v`** works out `v`, drops what `x` held, then writes. If `x` holds nothing on every way there, nothing is dropped.
5. **`return`, `break`, `continue` and `?`** first work out the value they carry, then drop what the blocks they leave still hold, innermost block first. So
   does a closure's `return` from the function around it, in each function that it leaves.
6. **A value that no variable holds** is dropped at the end of its statement, unless a `let` keeps it ([borrow.md](borrow.md)). `let _ = make();` drops at once.
   In `f(make(), read()?)`, the `?` drops what `make` gave.
7. **A field can be moved out of a variable** (*ours; refused until it is built*): after `let name = user.name;` the other fields can be used, `user` as a whole
   can't, and what is left is dropped where `user` would have been. Nothing can be moved out of an element, from behind a reference or out of a type with a drop
   of its own. For those there are `items.remove(i)`, `items.swap(i, j)` and `replace(&mut place, new)`, which gives the old value.
8. **A program that stops drops nothing.** The system takes the memory. What has to reach a disk must be written before; files have no hidden buffer for that
   reason (#113). A cancelled task doesn't stop: it leaves by ordinary returns and drops as usual.
9. **Only the library can say what else a drop does** (*refusal*): close a file, leave a lock, count down an `Rc`. It can't throw, wait or need a capability.
   `file.close()?` is for who wants to know whether it worked.
10. **A deep structure is dropped with little stack** (*ours*). A list of a million boxes overflows the stack in Rust, because each drop calls the next. Where a
    type contains itself, rok's drop puts the inner boxes on a list of work instead. So a task that drops a tree still has a stack of known size (#57). In which
    order such boxes go isn't promised. (`drop(x)` ends any value early.)

**Why no flags work here.** The borrow checker already knows at each point whether a variable may lack its value, and refuses to read it then. So where ways
meet, "may hold something" can always be turned into "holds nothing" by a drop on the ways that still do. Rust's designers looked at this and called it a
non-starter, because values were dropped earlier than people expected ([RFC 320](https://rust-lang.github.io/rfcs/0320-nonzeroing-dynamic-drop.html)). That
matters for guards, which hold a lock until they are dropped. rok has none: a lock takes a closure. What can be noticed is a file that closes earlier.

**One thing the borrow checker must add:** a drop where ways meet ends the value, so a reference made in the `else` above and used after the `if` is `R0307`,
with a note that says where the value was given away.

### In the MIR

| Operation | Does |
|---|---|
| `drop _1`, `drop _1.0` | drops what it holds, which it must; then it holds nothing |
| `_2 = move _1.0` | takes a field, or a case's part, out of a local |
| `%0 = alloc n to T`, `%1 = grow %0, n, m`, `free %0, n` | room for `n` values: a `Raw<T>`, one word. Only the library's module may use these |
| `_1.raw[%i]` | a step of a place: a slot of such room, not checked |

- **The rule that `validate` keeps:** at `dead _1`, a local whose type owns holds nothing. Where two ways meet, each owning local, or part of one, holds
  something on both or on neither. So a leak or a second drop is an invalid body, found by the one pass there is.
- **In a generic body a `T` counts as owning** (*ours*): the body is lowered once, for every type, so it says `drop` for each `T` it still has. Filled in with a
  type that doesn't own, that `drop` does nothing and makes no code. `validate` keeps the rule for the `T` as well.
- **Values never own** (as mir.md has it), `Box<T>?` included. So what `make` gave in `f(make(), read()?)` is in a local, and an exit can drop it.
- **Behind a reference there is never a hole.** `*r = v` and `items[i] = v` are `_3 = replace p, move _2` and `drop _3`.
- **Who decides:** `borrow_check` already has the state at the end of each branch, so it also gives a short list, "this branch drops these". Lowering writes
  them, and `validate` checks it without sharing code. Rules 5 and 6 are lowering's own, from the blocks it has open.
- **The interpreter** makes each `alloc` a buffer. It stops at a use after `free`, a second `free`, a slot that was never written, and what is left at the end.
  That is #111's model test, and the same programs run in it, in `quick` and in a release build.

**The code.** `drop` of a `Vec<i64>` is a test and a call of `free`. For other types it is a call of the type's drop function, which the compiler makes once for
each shape (#109 has "the function that drops it" in a shape). So dropping adds about two instructions for each value on each way out. If real programs show
many ways out, `quick` can share their tails. A `Raw<T>` is one register, as a reference is. A slot's address is that plus the index times the size of a `T`, as an
element's of a slice. `alloc`, `grow` and `free` call the runtime with sizes in bytes, and a size over 64 bits stops there as out of memory.

## The types

| Type | Words | Holds |
|---|---|---|
| `Box<T>` | 1 | an address, never 0, so `Box<T>?` is one word too (#104) |
| `Vec<T>` | 3 | address, never 0 even when empty, length, room |
| `String` | 3 | as a `Vec<u8>`. Room 0 with a length: the bytes are the program's own and are never written or freed |
| `Map<K, V>` | 4 | the table's address, its size, how many entries, and room left. A secret of its own, if it has one, lies with the table |
| `&str`, `&[T]` | 2 | address and length; borrowed |

- None allocates while empty. All four are moved, never copied by themselves (*owner's*). `x.copy()` copies everything in them, if what they hold can be copied.
- `Vec` and `Map` are written in rok, in the library's one trusted module (`std/raw/`, library.md, #108). So it is `src/mir`'s new operations that need care, and everything above them is
  ordinary code with ordinary tests.
- An address can't become a number, be compared by size or be printed.

**A `Vec` works as a slice** (*ours*). `&Vec<T>` is accepted as `&[T]`, `&mut Vec<T>` as `&mut [T]`, `&String` as `&str` and `&Box<T>` as `&T`. So `sort(&mut
items)`, `items.len()` and every method of a slice work on a `Vec`. `items[i]` and `items[a..b]` are those of the slice:

- The checker writes the same `Coerce` as for an array. In MIR it reads the address and the length, and `bounds` and `[%i]` follow as for any slice.
- `items[i]` is a place. It can be read, lent with `&` or `&mut`, and written: `items[i] = v` drops the old value. An element that isn't copied by itself can't
  be moved out (rule 7).
- The slice is lent from the index on. In `items[0] = next(&mut items)`, `next` could move the elements, so that is `R0306`.
- Only the library's types have `[]`: `Vec`, and `Fields` below. A `Map` has `get(key)`, which gives a `&V?`, since the key may not be there.
- `alloc_array` gives zeros, so it refuses every type that owns.

**Growing** (*ours*). A full `Vec` gets twice the room, at least 64 bytes, rounded up to what the allocator hands out anyway. Above 1 MiB it grows where it is
if the addresses after it are free. Growing by 1.5 took 40% longer for lists of 1,000 to a million numbers, and the same for 10 and 30 million. A list never
shrinks by itself: `shrink()` does that, and `Vec.with_room(n)` starts large. While a list grows, no reference into it can exist (rule 4 of borrow.md), so
moving it is safe.

**Out of memory** (*ours*). The program stops with `out of memory: 1073741824 bytes at node 57 of load`, in every build. Writing that allocates nothing. A size
too large for 64 bits is the same stop. For sizes that a stranger chooses, `items.reserve(n)?` throws `MemoryError.Full` instead. Linux usually promises
more memory than it has and ends the program later, without a message; no language can change that from inside. (Not in this design: `Rc`, `Arc` and a sorted
map.)

## The map

**A map has no fixed order** (*owner's, 2026-12-22*), as in Rust: what is printed or written from one should be sorted first. The rest is *ours*:

- **The hash's secret is drawn once, when the program starts,** and not for each map. So in one run a map that nobody changes gives the same order each time,
  and so do its `copy()` and two maps that were made by the same steps. Two equal maps made in other ways may differ, and the next run gives another.
- **In compile-time functions, compiler plugins and `rok test` the secret is fixed,** so what they give is the same every time, and can be kept in the cache.
- **Going through one map while filling another** meets the keys in the order of their hashes, which can crowd the new table. So the bits that choose a
  place depend on the table's size too. A test fills maps this way.
- **A map that keeps the order in which entries were added** comes later, as a type of its own.

**Layout** (*ours, can change*). hashbrown's idea, the table inside Rust's `HashMap`: the entries lie in the table itself. Beside them is a byte for each place
with 7 bits of the hash, looked at eight at a time. It is full at 7 of 8.

**Hash** (*ours, can change*). One wide multiplication for each 16 bytes, folded, with two secret numbers that a program draws when it starts. foldhash works
like this and says honestly that it is only "minimally DoS-resistant" ([foldhash](https://github.com/orlp/foldhash)): someone who learns the secret can make
keys that collide. So:

- **The guard.** If a new key has to look at more than 64 groups, that map changes to SipHash-1-3, the hash Rust uses, with a secret of its own made from the
  program's, and builds its table again. 34 groups was the longest search in 40 full tables of a million places, so honest keys don't meet it.

Measured before the owner's answer, to compare Rust's map with one that keeps the order. ns for one entry, with names of 2 to 22 bytes as keys and a number as
the value. "Fast" is the hash above, and **"Rust's, fast" is the mark for rok's map**:

| Map | Keys | Insert | Find | Miss | Remove, insert | Visit | Bytes |
|---|---|---|---|---|---|---|---|
| Rust's, SipHash | 10,000 names | 81.4 | 23.4 | 16.7 | 37.2 | 1.40 | 54 |
| Rust's, fast | | 47.2 | 11.6 | 4.7 | 28.2 | 1.44 | 54 |
| in order, fast, guarded | | 45.5 | 17.3 | 9.4 | 28.3 | 0.39 | 67 |
| Rust's, SipHash | 1,000,000 names | 133.9 | 139.6 | 61.6 | 69.4 | 2.31 | 69 |
| Rust's, fast | | 84.8 | 71.3 | 21.8 | 54.9 | 2.27 | 69 |
| in order, fast, guarded | | 61.9 | 122.1 | 32.6 | 39.8 | 0.46 | 48 |

- **Keeping the order costs time in searches:** 1.5 to 2 times that of Rust's table with the same hash, since an entry is one step further away. Inserting takes
  about as long, and visiting a large map a quarter to a fifth of the time. The type that keeps it will be a list of entries and a table of their numbers.
- **The guard costs next to nothing.** 20,000 numbers made to collide, by someone who knows the secret, took 48 ms to insert without it and 0.4 ms with it, in
  the map that keeps the order. It works on the bytes beside the places, which both have.

**Keys** need `Key`, which builds on `Equal` and feeds the value to the hash. A struct or an enum has it by itself if every part has it (*owner's;* #109).
Floats have none, since NaN isn't equal to itself. A `Map<String, V>` is asked with a `&str`: `Key` has one associated type, what a key is looked up by.
`map.at_or(key, 0)` gives a `&mut V` and adds a copy of the key if it is missing, so counting is one search. `counts.each(|word, n| …)` is a method of `Map`
itself; `entries()` starts a chain, of a small view with `key` and `value`. A `Set<K>` is the same without values.

### The way to hashbrown's speed

The owner, 2026-12-22: "Eventually we need to make hashbrown into a rok stdlib or a library".

1. **`Table<T>`, written in rok,** in the library's trusted module. We write it from the published design and don't translate its code
   ([inspiration.md](inspiration.md)). It is public, for whoever brings a hash of their own.
2. **`Map` is a `Table` of its entries,** and `Set` one of keys, so all work on speed is in one place.
3. **The marks,** on the workloads above and with 100 entries, a rok release build against Rust's `-O3` with the same hash: within 10% of hashbrown on every
   operation, then no slower. Looking at a group with SIMD (#44) is the step after.

## The allocator

**Rust programs were run on macOS's allocator, three of ours and, for comparison, mimalloc**:

- **lists:** each thread has a list of free blocks for each of 40 sizes. A block goes to the list of the thread that frees it, and long lists are shared through
  a lock. About 170 lines; memory never changes its size again.
- **pages:** pages of 64 KiB, each for one size and one thread, in segments of 4 MiB. A block that another thread frees goes back to its owner. Empty pages
  change size or go back to the system. About 390 lines; the idea is mimalloc's
  ([paper](https://www.microsoft.com/en-us/research/publication/mimalloc-free-list-sharding-in-action)), the code our own.
- **arena:** pages, and in each definition, request or line one arena, freed at once. What outlives it is copied out by hand.

The compiler parses 24,000 functions to trees of boxes, resolves names and keeps flat code, then does a twentieth again ten times. The server answers 400,000
requests a thread, with headers in a map, 20,000 sessions that stay, and messages to another thread. The tool reads 200,000 lines of JSON into trees and writes
them out. The last makes and drops binary trees.

| Milliseconds | macOS | lists | **pages** | arena | mimalloc 0.1.52 |
|---|---|---|---|---|---|
| compiler, 1 thread | 997 | 707 | **705** | 610 | 763 |
| compiler, 2 threads | 754 | 439 | **379** | 318 | 401 |
| server, 1 thread | 1,706 | 1,078 | **1,126** | 1,017 | 1,193 |
| server, 2 threads, twice the requests | 2,906 | 1,189 | **1,199** | 1,070 | 1,322 |
| tool | 167 | 108 | **115** | 100 | 116 |
| trees, 2 threads | 81 | 30 | **20** | 13 | 26 |

| MiB at the most, and when all was dropped | macOS | lists | **pages** | arena | mimalloc |
|---|---|---|---|---|---|
| compiler, 1 thread | 97, 48 | 92, 90 | **94, 2** | 95, 3 | 88, 88 |
| server, 2 threads | 47, 30 | 45, 41 | **45, 12** | 45, 12 | 42, 42 |
| tool | 34, 34 | 41, 7 | **41, 7** | 41, 7 | 42, 42 |

- **Lists and pages are within 6% of each other in the first three programs on one thread.** With two, pages is 14% faster in the compiler and a third faster in
  trees, probably because blocks of one thread don't mix with another's. Only pages can give memory back, since lists can't tell when a page is empty.
- mimalloc is general, takes blocks whose size nobody says, and by default gives memory back only after a delay, which these runs may not reach. So this says
  that a small allocator of our own is good enough, not that it is better.

**The choice** (*ours, can change: no program can tell*)**: pages.**

- **Three functions:** `alloc(size)`, `grow(address, old, new)`, `free(address, size)`. rok always knows the size, so a block needs no header. 40 sizes up to 32
  KiB, four for each doubling, all aligned to 16. Above that whole system pages; up to 1 MiB they are kept for reuse, 64 MiB at most.
- **It starts as the system's `malloc` and `free`,** behind the same three functions. That is a few lines, and `Box`, `Vec` and `Map` can be built and tested on
  it at once. Ours replaces it when #115 can optimize it: these numbers are of optimized code.
- **A thread that ends** leaves its pages to the next one, and whoever frees into them does the work meanwhile. rok may run inside another program whose threads
  come and go (design.md, 9), so this has to work without rok starting the thread.
- **`secret` values** (#60) are overwritten before they are freed, and before a list of them moves.
- **Arenas wait.** They saved another 10 to 16% of the time in the first three programs, but every value that stays has to be copied out, and a type would have
  to say which arena it is from. Positions in a `Vec` give a program most of it today: rok's own compiler works that way.

## Text

1. **`String` owns text and `&str` borrows it,** as in Rust. Both are always UTF-8 (*#112*). `&String` is accepted as `&str`. `str` has no size, so it is always
   behind a reference, like a slice.
2. **A text in the source is a `&str`,** and lasts as long as the program. So a function without parameters may return one, which rule 8 of borrow.md has to
   allow. **Where a `String` is needed it becomes one by itself, without allocating** (*owner's*): it points at the program's own bytes until it is changed.

   ```rok
   struct User { name: String }
   let mut ann = User { name: "Ann" };      // nothing is allocated
   ann.name.push("e");                      // now it is: 4 bytes, with room for more
   ```

   A `&str` that isn't written there needs `text.copy()`, which allocates.
3. **`text.len()` counts bytes** (*owner's*), as in Rust and Go. The other two have names of their own (*names ours*):

   | You want | Write | For `"né👩‍🚀"` | Costs |
   |---|---|---|---|
   | bytes, to store or send | `text.len()` | 14 | nothing |
   | characters, as Unicode counts | `text.chars().count()` | 5 | reads all of it |
   | what a person sees as one | `text.letters().count()` | 3 | reads all of it, by Unicode's tables |

   `bytes()` is a `&[u8]`, so it has everything a slice has. `chars()` and `letters()` give one after another. Only a
   program that uses `letters()` contains its tables, and a newer Unicode may count differently.
4. **A position is a number of bytes, an `i64`.** `find` gives one. `text[a..b]` is the piece between two, for the cost of a comparison at each end: 1.2 ns,
   against 0.5 for a slice of bytes. **It stops the program if a position is inside a character** (*owner's*), as one past the end does; `text.get(a..b)` gives `none` for both. `text[i]` alone is an
   error that suggests `bytes()[i]`.
5. **To cut without positions:** `first_chars(n)` and `first_letters(n)` give at most so many, never half of one. `cut(":")` gives what is before and after the
   first `:`, or `none`; `strip_start("v")`, `strip_end("\n")` and `trim()` take pieces off the ends.
6. **One character is a `char`,** written `'a'`, in four bytes. Where a `u8` is needed `'a'` is one, as `1` is whatever integer is needed. So `bytes[i] == ':'`
   works; `'é'` there is an error. (*The form is the owner's.*)
7. **Equal means the same bytes.** `é` can be written as one character or two, and those differ. `<` goes by bytes, which is the order of the characters'
   numbers, not a dictionary's. `lower()` and `upper()` follow Unicode, and `lower_ascii()` changes only A to Z.
8. **Bytes become text only through a check:** `String.from_utf8(bytes)?` throws `TextError.NotText(position: …)`; `String.lossy(&bytes)` puts `�` for what is
   wrong. The check took 19 ns a KiB for ASCII and 600 ns for a mix of Polish and Japanese. A path is text, and #113 says what happens to a name that isn't
   UTF-8.

**What tools need** (*names ours*): `split(",")`, `lines()` and `split_spaces()` give one piece after another; `find`, `find_last`, `contains`, `starts_with`,
`replace_all`, `repeat`; `names.join(", ")`; `parse<i64>(text)?`, which throws `NumberError` and takes neither spaces nor `_`. Pieces are borrowed. A list of
them would be a list of views, which borrow.md refuses for now, so there is one view for the common case, the line and where each field ends: `let row =
line.fields(",");`, then `parse<i64>(row[2])?`.

### Values in text

1. **`f"Hello, {name}"`** (*owner's*). In the braces stands any expression, texts included: `f"{names.join(", ")}"`. `{{` and `}}` are braces (*ours*). It ends
   on its line, like every text. The braces hold no comment.
2. **What can stand there** has the trait `Show`. Numbers, `bool`, `char` and texts have it, and a struct or an enum by itself if every part has it (*owner's;* #109
   has the rule and what it looks like). It writes at the end of `out` and gives nothing back, so nothing is made only to be copied:

   ```rok
   trait Show {
       fn show(&self, out: &mut String);
       fn show_part(&self, out: &mut String) { self.show(out); }    // inside a struct, a list…; `char` and texts add their quotes here
   }
   ```

3. **How a number looks is a function, not a code** (*owner's*): `f"{price.fixed(2)}"`, `f"{name.pad_right(20)}|{n.hex()}"`. These give small views that have
   `Show`, so they allocate nothing. A `:` after the expression is reserved.
4. **Where a `String` is needed,** one is made: room for the fixed text, 20 bytes for each integer and the length of each text, so usually one allocation.
   **Where a `&str` is needed,** as in `Fs.read_text(f"{folder}/a.txt")`, a `String` is made and lent until the statement ends. **Where a function takes
   anything with `Show`,** as `print`, `out.push(…)` and `debug` do, no text is made for it.
5. **First every value, then the writing** (the owner's left to right). The expressions in the braces are worked out from left to right, all of them; only then
   is the call made, and it writes the pieces one after another. So in `out.push(f"{a}{load()?}")` a failure leaves `out` as it was, and in `print(f"a {g()}")`
   what `g` prints comes first. `show` can't fail. The values are lent until the call returns, so `out.push(f"{out}")` is `R0306`.
6. **`print` needs a text to write into:** each thread keeps one, empties it into the output with one write, and uses it again. A `debug` inside a `show`, which
   may find it in use, makes one of its own.
7. **A `secret` in `f"…"` is an error,** and so is a struct that holds one, unless it has a `Show` of its own. What a log line hides is up to logging (#60, #65).

| `f"Hello, {name}: {id} is {age} years old"`, ns | As a new text | At the end of another |
|---|---|---|
| a text for each part, joined | 189 | |
| Rust's `format!`; made first, then copied | 72 | 77 |
| Rust's `write!` | | 42 |
| **as here** | **45** | **23** |
| as here, but the text starts without room | 141 | |

## What it means at each stage

- **Syntax.** `f"` starts pieces: `f"Hello, {`, `}: {`, `}"`, with ordinary tokens between them. The lexer keeps a stack of open braces, at most 256 deep, only
  inside such a text. An unfinished one ends at the line's end, so a file can still be split at lines. New nodes: `Interpolated`, `Char`, and the range `a..b`,
  which is a value of the type `Range` (#109): in brackets, as an argument, in a `for`, or in parentheses as the start of a chain. `f` and `'` have meant an error so
  far, so no program changes.
- **Types.** `Box`, `Vec`, `Map`, `String`, `str` and `char` are names the library defines; the checker knows `str`, `char` and that a literal fits a `String`.
- **Signatures.** Whether a struct owns, and whether it has a drop of its own, follow from its fields and are in its signature's hash. An edit in the body of
  `Vec.push` changes no signature: it makes that code again, once for each shape in use, and that of functions it was fused into. A struct that begins to own
  makes borrow checking, lowering and code again for each function that holds one by value.
- **Queries.** `drop_of` (a type's shape) makes the drop function from signatures alone. `borrow_check` gains the list of drops. No query reads another
  definition's body for any of this, so one function is still checked by itself.
- **Debugger.** A drop has the source mark of the `}` or the `return` that causes it, and "step" goes over it. Lists, maps and texts are shown by what they
  hold; a `secret` never. In the editor, a hint at a branch shows rule 3's early drops.
- **Errors** (`R10…`, but for the borrow checker's): moving out of an element suggests `remove`, `swap` or `replace`; a value without `Show`, the `impl` to
  write; a list of borrowed texts, `fields` or `.copy()`.
- **Compile time, not measured:** one look at `owns` for a type that doesn't. Else a list the borrow checker already knows, and an operation for each drop. We
  propose a limit of 5% more for checking and lowering 100,000 lines with a `String` in a tenth of the functions (step D4).
- **Run time:** no flags and no headers. Dropping everything at the end of the tool above took 0.4% of its time, so `main` gets no special case.

## The order to build it in

The milestone's designs share one order, with the lanes and letters of cases.md (#104): steps of one lane go one after the other, lanes side by side. These are
memory's steps. All of lane E edits the same files of `mir/`, so one at a time.

| | Pull request | Files, under `src/`, but for `std/` | Waits for |
|---|---|---|---|
| A1 | `f"`, `'a'` and `..` as tokens, with the words of the other designs | `syntax/{kind,lexer,string}.rs` | #126 |
| A6 | `f"…"`, `'a'` and `a..b` among the expressions; `rok fmt` | `syntax/parser/exprs.rs`, `fmt/exprs.rs` | A2 |
| E3 | `drop`, moves out of parts, the rule at `dead`: validator, text, interpreter | `mir/` | E2 (enums in MIR) |
| E4 | `Raw<T>`, `alloc`, `grow`, `free` in MIR and interpreter | `mir/heap.rs`, new, and `mir/` | E3 |
| G1 | The runtime's three functions, which call `malloc` and its like | `codegen/arm64/runtime.rs` | |
| F3 | `quick`: `drop` and the heap operations | `codegen/quick/heap.rs`, new | E4, G1 |
| D4 | `owns` in signatures; the borrow checker's list of drops, early ends; lowering writes drops. With `Box` alone, by a built-in | `check/{signature,structs}.rs`, `borrow/`, `lower/drops.rs`, new | D3 (`when`), F3 |
| C7 | `drop_of`, and drops of deep structures by a list of work | `query/drops.rs`, new | C6 (instances), D4 |
| I1 | `Vec`, and lending it as a slice | `std/raw/`, `check/checker/{methods,settle}.rs` | C7, F3, the library's place (library.md, #108) |
| I2 | `&str` and `char` as types, `bytes()`, `find`, cutting, comparing; then `String`, literals that become one, `from_utf8` | `std/text.rok`, `check/{types,literal}.rs`, `check/checker/literals.rs` | I1, A6 |
| I3 | `Show`, `f"…"` | `std/show.rok`, `check/checker/text.rs`, `lower/text.rs`, new | I2, B9 (traits) |
| J2 | `Table<T>`, against hashbrown; then `Map` and `Set`, with the hash and the guard | `std/raw/`, `std/map.rok` | I1, B9 |
| J4 | `split`, `lines`, `fields`, `join`, `parse`, `letters` | `std/split.rok` | I2, J3 (`Seq`) |
| G4 | Our allocator, in place of `malloc` | the runtime's `unsafe` module | I1; optimized by #115 |

**Tests.** Generated programs that move, drop, fail and leave loops everywhere run in the interpreter, which finds each leak, second free and use after a free
(E3 on). `Vec` and `Map` run beside a plain list as a model, with every order of insert, remove and grow. The allocator runs under a model with several threads,
and its blocks must never overlap. A program that asks for more than there is has to stop with the message.

## What we assume of the other designs

- **Generics (#109):** a shape names the drop function; code is made for each shape, so `Vec<i64>` is as fast in a dev build as if written by hand. `Copy` of a
  `Vec` is its impl.
- **Cases (#104):** `when payment { Card(number, bank) -> … }` moves the parts out of `payment`, and parts written `_` are dropped at the end of that case.
  `when &payment { … }` lends them. Drops where the cases meet follow rule 3. `Box<T>?` is one word. A type may contain itself through `Box`, `Vec` and `Map`.
- **Tasks (#57):** what a task takes with it is moved in and dropped by it. `String`, `Vec` and `Map` may go to another task if what they hold may.

## How it was measured

An Apple M3 Max (16 cores, 128 GiB), macOS, rustc 1.100.1, 2026-12-22 UTC, while other builds ran. Maps and text: 03:52 UTC, load 13 to 14, with
[bench/memory](../bench/README.md#memory-and-text). Allocators: 04:33 to 04:36 UTC, load 22 to 24, medians of 7 rounds in which they took turns, up to 2
threads, with `cd spike/memory && cargo run --release`. That is a workspace of its own, which rok's crate and CI don't build, since an allocator needs `unsafe`;
its tests check that no two blocks overlap. Memory is the process's physical footprint, so it runs on macOS only. Not measured: more than 2 threads, Linux, days
of running, and rok code, of which there is none yet.

## What the owner decided on 2026-12-22

Nothing is open. A map has no fixed order, and `text.len()` counts bytes: both against our recommendation. A literal becomes a `String` without a copy, a cut inside
a character stops the program, `'a'` and `{price.fixed(2)}` are right, and there is a `for`. That the other branch drops at its end (rule 3) is ours.
