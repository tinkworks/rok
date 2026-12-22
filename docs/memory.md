# rok: memory and text

A design, nothing of it built: values that own memory and when they are dropped, `Box`, `Vec`, `Map` and the allocator under them (#111), and `String`, slices
of text and `f"…"` (#112). Each rule is the **owner's**, **ours** (the owner can change it), **open** (a question at the end; the text follows our
recommendation) or a **refusal** (an error now that can be allowed later without breaking a program). Generics, `Show`, `Copy` and `Seq` are those of the
generics design (#109).

```rok
fn count_words(text: &str) -> Map<String, i64> {
    let mut counts: Map<String, i64> = Map.new();
    text.split_spaces().each(|word| *counts.at_or(word, 0) += 1);
    counts                                      // moved out: nothing is copied or dropped
}

fn main() {
    let text = "one two one";
    let counts = count_words(text);
    counts.each(|word, n| print(f"{word}: {n}"));       // one: 2, then two: 1, on every run
}                                               // `counts` is dropped here, with the words in it
```

## The main choices

| Question | Answer |
|---|---|
| When is a value dropped? | At a point the compiler knows, always. No hidden flags are kept while the program runs |
| Which allocator? | One of our own: pages for each size and thread. 1.4 to 2.4 times as fast as macOS's in our programs |
| Which map? | One that keeps the order entries were added in, with a fast keyed hash and a guard against attacks |
| What is text? | UTF-8, always. Positions are bytes, and a cut inside a character stops the program |
| What does `f"…"` cost? | One allocation for a new text, none when it goes into another text or is printed |

## When a value is dropped

A type **owns** memory if it is a `Box`, `Vec`, `Map` or `String`, has a field or a case that owns, or is a library type that has something to give back, such
as an open file. To drop a value is to free what it owns.

1. **At the end of its scope** (*design.md's*). Variables go in the reverse of the order they were made; fields, elements and entries in the order they have
   (*ours, as in Rust*).
2. **A moved value isn't dropped.** `let b = a;`, `f(a)`, `return a` and `Card { owner: a }` hand it on, and the new owner drops it. A parameter taken by value
   belongs to the function that was called.
3. **If only one way gives a value away, the other ways drop it where they meet** (*open 1*):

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
9. **Only the library can say what else a drop does** (*refusal*): close a file, leave a lock, count down an `Rc`. It can't fail, wait or need a capability.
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
many ways out, `quick` can share their tails.

## The types

| Type | Words | Holds |
|---|---|---|
| `Box<T>` | 1 | an address, never 0, so `Box<T>?` is one word too (#104) |
| `Vec<T>` | 3 | address, never 0 even when empty, length, room |
| `String` | 3 | as a `Vec<u8>`. Room 0 with a length: the bytes are the program's own and are never written or freed |
| `Map<K, V>` | 8 | a list of entries, the table that finds them, and which hash it uses |
| `&str`, `&[T]` | 2 | address and length; borrowed |

- None allocates while empty. All four are moved, never copied by themselves (*owner's*). `x.copy()` copies everything in them, if what they hold can be copied.
- `Vec` and `Map` are written in rok, in the library's one trusted module. So it is `src/mir`'s new operations that need care, and everything above them is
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
too large for 64 bits is the same stop. For sizes that a stranger chooses, `items.reserve(n)?` fails with `MemoryError.Full` instead. Linux usually promises
more memory than it has and ends the program later, without a message; no language can change that from inside. (Not in this design: `Rc`, `Arc` and a sorted
map.)

## The map

**Entries come out in the order they went in** (*open 2*). A new value for a known key keeps its place; one that was removed and added again goes to the end.
Python and Kotlin's `mutableMapOf` do this. Rust's differs on every run, and [Go's](https://go.dev/blog/maps) may differ on every loop. For rok it means that
the same input gives the same output, which its cache, its tests and its compile-time functions need, and it leaves the hash free to differ on every run.

**Layout** (*ours, can change*). Entries lie side by side in a list. Beside it, a table in groups of eight: a byte for each place with 7 bits of the hash,
looked at eight at a time, and the entry's number in four bytes. It is full at 7 of 8. Each entry's hash is kept in four bytes, so growing asks for no key
again. `remove` leaves a hole, and the holes go when the table is next made. A map holds at most 2^32 entries.

**Hash** (*ours, can change*). One wide multiplication for each 16 bytes, folded, with two secret numbers that a program draws when it starts. foldhash works
like this and says honestly that it is only "minimally DoS-resistant" ([foldhash](https://github.com/orlp/foldhash)): someone who learns the secret can make
keys that collide. So:

- **The guard.** If a new key has to look at more than 64 groups, that map takes a new secret and SipHash-1-3, the hash Rust uses, and builds its table again.
  34 groups was the longest search in 40 full tables of a million places, so honest keys don't meet it. The order of entries doesn't change, so nobody can tell
  but by the time.
- A compile-time function has a fixed secret, so that the same input takes the same steps.

Time for one entry in ns, with names of 2 to 22 bytes as keys and a number as the value. "Fast" is the hash above:

| Map | Keys | Insert | Find | Miss | Remove, insert | Visit | Bytes |
|---|---|---|---|---|---|---|---|
| Rust's, SipHash | 10,000 names | 81.4 | 23.4 | 16.7 | 37.2 | 1.40 | 54 |
| Rust's, fast | | 47.2 | 11.6 | 4.7 | 28.2 | 1.44 | 54 |
| **in order, fast, guarded** | | 45.5 | 17.3 | 9.4 | 28.3 | 0.39 | 67 |
| Rust's, SipHash | 1,000,000 names | 133.9 | 139.6 | 61.6 | 69.4 | 2.31 | 69 |
| Rust's, fast | | 84.8 | 71.3 | 21.8 | 54.9 | 2.27 | 69 |
| **in order, fast, guarded** | | 61.9 | 122.1 | 32.6 | 39.8 | 0.46 | 48 |

- **Order costs time in searches:** 1.3 to 2.4 times that of Rust's table with the same hash, since an entry is one step further away. Inserting takes about as
  long, and visiting a large map 4 to 5 times as fast. Against Rust's default, SipHash, all of it is faster. It takes a quarter to a half more memory at 10,000
  entries, less at a million.
- **The guard costs next to nothing.** 20,000 numbers made to collide, by someone who knows the secret, take 48 ms to insert without it and 0.4 ms with it.
- Tried and dropped: one table of 8-byte places with half the hash in each. It found a number among a million in 20 ns instead of 32, but a miss took 24 instead
  of 10, removing cost up to three times as much, and maps of 100 entries were 1.6 times as large.

**Keys** need `Key`, which builds on `Equal` and feeds the value to the hash. Until a struct can ask for one (macros, #30), its `impl` is written by hand.
Floats have none, since NaN isn't equal to itself. A `Map<String, V>` is asked with a `&str`: `Key` has one associated type, what a key is looked up by.
`map.at_or(key, 0)` gives a `&mut V` and adds a copy of the key if it is missing, so counting is one search. `counts.each(|word, n| …)` is a method of `Map`
itself; `entries()` starts a chain, of a small view with `key` and `value`. A `Set<K>` is the same without values.

### The way to hashbrown's speed

The owner, 2026-12-22: "Eventually we need to make hashbrown into a rok stdlib or a library". hashbrown is the table inside Rust's `HashMap`, so the rows
"Rust's, fast" are hashbrown with our hash, and they are the mark to reach. `HashMap`'s time divided by our map's, so above 1 ours is faster:

| Entries | Insert | Find | Miss | Remove, insert | Visit |
|---|---|---|---|---|---|
| 100 numbers; names | 0.8; 0.9 | 0.7; 0.8 | 0.9; 0.6 | 0.6; 0.9 | 2.0; 1.4 |
| 10,000 numbers; names | 1.0; 1.0 | 0.5; 0.7 | 0.7; 0.5 | 1.0; 1.0 | 5.1; 3.7 |
| 1,000,000 numbers; names | 0.9; 1.4 | 0.4; 0.6 | 0.5; 0.7 | 0.7; 1.4 | 7.9; 4.9 |

1. **`Table<T>`, written in rok,** in the library's trusted module: hashbrown's idea, with the values in the table itself and no order. We write it from the
   published design and don't translate its code ([inspiration.md](inspiration.md)). It is public, for whoever needs the fastest search and no order.
2. **`Map` is a list of entries and a `Table` of their numbers,** so all work on the table's speed is in one place. The step from the table to the entry is the
   price of order.
3. **The marks,** on the workloads above, a rok release build against Rust's `-O3` with the same hash: `Table` within 10% of hashbrown on every operation, then
   no slower. `Map` within the ratios above at first. Looking at a group with SIMD (#44) is the step after.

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
   allow. **Where a `String` is needed it becomes one by itself, without allocating** (*open 3*): it points at the program's own bytes until it is changed.

   ```rok
   struct User { name: String }
   let mut ann = User { name: "Ann" };      // nothing is allocated
   ann.name.push("e");                      // now it is: 4 bytes, with room for more
   ```

   A `&str` that isn't written there needs `text.copy()`, which allocates.
3. **There is no plain length** (*open 4*). `text.len()` is an error that names the three answers:

   | You want | Write | For `"né👩‍🚀"` | Costs |
   |---|---|---|---|
   | bytes, to store or send | `text.bytes().len()` | 14 | nothing |
   | characters, as Unicode counts | `text.chars().count()` | 5 | reads all of it |
   | what a person sees as one | `text.letters().count()` | 3 | reads all of it, by Unicode's tables |

   `text.is_empty()` needs no such choice. `bytes()` is a `&[u8]`, so it has everything a slice has. `chars()` and `letters()` give one after another. Only a
   program that uses `letters()` contains its tables, and a newer Unicode may count differently.
4. **A position is a number of bytes, an `i64`.** `find` gives one. `text[a..b]` is the piece between two, for the cost of a comparison at each end: 1.2 ns,
   against 0.5 for a slice of bytes. **It stops the program if a position is inside a character** (*open 5*), as one past the end does. `text[i]` alone is an
   error that suggests `bytes()[i]`.
5. **To cut without positions:** `first_chars(n)` and `first_letters(n)` give at most so many, never half of one. `cut(":")` gives what is before and after the
   first `:`, or `none`; `strip_start("v")`, `strip_end("\n")` and `trim()` take pieces off the ends.
6. **One character is a `char`,** written `'a'`, in four bytes. Where a `u8` is needed `'a'` is one, as `1` is whatever integer is needed. So `bytes[i] == ':'`
   works; `'é'` there is an error. (*Ours.*)
7. **Equal means the same bytes.** `é` can be written as one character or two, and those differ. `<` goes by bytes, which is the order of the characters'
   numbers, not a dictionary's. `lower()` and `upper()` follow Unicode, and `lower_ascii()` changes only A to Z.
8. **Bytes become text only through a check:** `String.from_utf8(bytes)?` fails with `TextError.NotText(position)`; `String.lossy(&bytes)` puts `�` for what is
   wrong. The check took 19 ns a KiB for ASCII and 600 ns for a mix of Polish and Japanese. A path is text, and #113 says what happens to a name that isn't
   UTF-8.

**What tools need** (*names ours*): `split(",")`, `lines()` and `split_spaces()` give one piece after another; `find`, `find_last`, `contains`, `starts_with`,
`replace_all`, `repeat`; `names.join(", ")`; `i64.parse(text)?`, which fails with `NumberError` and takes neither spaces nor `_`. Pieces are borrowed. A list of
them would be a list of views, which borrow.md refuses for now, so there is one view for the common case, the line and where each field ends: `let row =
line.fields(",");`, then `i64.parse(row[2])?`.

### Values in text

1. **`f"Hello, {name}"`** (*owner's*). In the braces stands any expression, texts included: `f"{names.join(", ")}"`. `{{` and `}}` are braces (*ours*). It ends
   on its line, like every text. The braces hold no comment.
2. **What can stand there** has the trait `Show`, `trait Show { fn show(&self, out: &mut String); }`. Numbers, `bool`, `char` and texts have it. It writes at
   the end of `out` and gives nothing back, so nothing is made only to be copied.
3. **How a number looks is a function, not a code** (*open 6*): `f"{price.fixed(2)}"`, `f"{name.pad_right(20)}|{n.hex()}"`. These give small views that have
   `Show`, so they allocate nothing. A `:` after the expression is reserved.
4. **Where a `String` is needed,** one is made: room for the fixed text, 20 bytes for each integer and the length of each text, so usually one allocation.
   **Where a `&str` is needed,** as in `Fs.read_text(f"{folder}/a.txt")`, a `String` is made and lent until the statement ends. **Where a function takes
   anything with `Show`,** as `print`, `out.push(…)` and `debug` do, no text is made for it.
5. **First every value, then the writing** (the owner's left to right). The expressions in the braces are worked out from left to right, all of them; only then
   is the call made, and it writes the pieces one after another. So in `out.push(f"{a}{load()?}")` a failure leaves `out` as it was, and in `print(f"a {g()}")`
   what `g` prints comes first. `show` can't fail. The values are lent until the call returns, so `out.push(f"{out}")` is `R0306`.
6. **`print` needs a text to write into:** each thread keeps one, empties it into the output with one write, and uses it again. A `debug` inside a `show`, which
   may find it in use, makes one of its own.
7. **Private and `secret`:** a text made with a private value is private, through the marks every type has. A `secret` in `f"…"` is an error (#60, #65).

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
  in brackets, or in parentheses as the start of a chain: `(0..n).each(|i| …)`. `for` and `in` are reserved (question 7). `f` and `'` have meant an error so
  far, so no program changes.
- **Types.** `Box`, `Vec`, `Map`, `String`, `str` and `char` are names the library defines; the checker knows `str`, `char` and that a literal fits a `String`.
- **Signatures.** Whether a struct owns, and whether it has a drop of its own, follow from its fields and are in its signature's hash. An edit in the body of
  `Vec.push` changes no signature: it makes that code again, once for each shape in use, and that of functions it was fused into. A struct that begins to own
  makes borrow checking, lowering and code again for each function that holds one by value.
- **Queries.** `drop_of` (a type's shape) makes the drop function from signatures alone. `borrow_check` gains the list of drops. No query reads another
  definition's body for any of this, so one function is still checked by itself.
- **Debugger.** A drop has the source mark of the `}` or the `return` that causes it, and "step" goes over it. Lists, maps and texts are shown by what they
  hold; a `secret` never. In the editor, a hint at a branch shows rule 3's early drops.
- **Errors** (`R07…`, but for the borrow checker's): moving out of an element suggests `remove`, `swap` or `replace`; a value without `Show`, the `impl` to
  write; a list of borrowed texts, `fields` or `.copy()`.
- **Compile time, not measured:** one look at `owns` for a type that doesn't. Else a list the borrow checker already knows, and an operation for each drop. We
  propose a limit of 5% more for checking and lowering 100,000 lines with a `String` in a tenth of the functions (step 3).
- **Run time:** no flags and no headers. Dropping everything at the end of the tool above took 0.4% of its time, so `main` gets no special case.

## The order to build it in

Small pull requests. Those in one row can be done side by side.

| | What | Files | Needs |
|---|---|---|---|
| 1a | `drop`, moves out of fields and the rule at `dead`, in MIR: validator, text, interpreter | `src/mir/{mod,validate,interp,print,parse}.rs` | |
| 1b | `Raw<T>`, `alloc`, `grow`, `free` in MIR and interpreter; `quick` calls the runtime, which calls `malloc` | `src/mir/heap.rs`, new; `src/codegen/{quick,arm64/runtime.rs}` | |
| 1c | Lexer and parser: `f"…"`, `'a'`, `a..b`; `rok fmt` | `src/syntax`, `src/fmt.rs`, `docs/syntax.md` | question 6 |
| 2 | `owns` in signatures; the borrow checker's list of drops; early ends | `src/check/{signature,structs}.rs`, `src/borrow` | question 1 |
| 3 | Lowering writes drops: scopes, exits, temporaries, assignments. With `Box` alone, by a built-in | `src/lower/drops.rs`, new | 1a, 1b, 2 |
| 4a | `&str` and `char` as types; `bytes()`, `find`, cutting, comparing | `src/check/types.rs`, the library | 1c, questions 4, 5 |
| 4b | `drop_of`, and drops of deep structures by a list of work | `src/query/drops.rs`, new | 3 |
| 5a | `Vec`, and lending it as a slice | the library, `src/check/checker.rs` | 4b, generics (#109) |
| 5b | `String`, literals that become one, `String.from_utf8` | the library, `src/check/literal.rs` | 4a, 5a, question 3 |
| 6a | `Table<T>`, against hashbrown; then `Map` and `Set`, with the hash and the guard | the library | 5a, traits, question 2 |
| 6b | `Show`, `f"…"` | `src/check/text.rs`, `src/lower/text.rs`, new; the library | 5b, traits |
| 7 | `split`, `lines`, `fields`, `join`, `parse`, `letters` | the library | 5b, closures (#110), views (#120) |
| 8 | Our allocator, in place of `malloc` | the runtime's `unsafe` module | 5a; optimized by #115 |

**Tests.** Generated programs that move, drop, fail and leave loops everywhere run in the interpreter, which finds each leak, second free and use after a free
(1a on). `Vec` and `Map` run beside a plain list as a model, with every order of insert, remove and grow. The allocator runs under a model with several threads,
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

## Questions for the owner

1. **`if archive { store(log); } else { print("kept"); } work();` gives `log` away in one branch only. When does the other branch drop it?**
   - (a) **At the end of that branch, before `work()`. Recommended:** what happens is visible in the code, and costs nothing. If `log` is an open file, it
     closes earlier than a Rust programmer expects.
   - (b) At the end of the function, as in Rust: the program keeps a hidden yes-or-no for each such value, and checks it at the end.
   - (c) An error: write `drop(log)` in the other branch. Nothing is hidden, but it is a line to write every time.
2. **In which order does a map give its entries?** Programs come to rely on whatever it is.
   - (a) **The order they were added. Recommended;** as in Python. The same on every run. Finding one entry takes 1.3 to 2.4 times as long as in (b), and going
     through a large map about a quarter.
   - (b) None promised, and different on every run, as in Rust: faster to search, but output changes from run to run unless you sort.
   - (c) Sorted by key: always tidy, but searching a large map is slower (not measured), and keys need an order.
3. **`User { name: "Ann" }`, where `name` is a `String`: may one write just that?**
   - (a) **Yes. Recommended:** the text in the program is used as it is, so nothing is copied until it changes.
   - (b) No: `"Ann".copy()`, as Rust's `"Ann".to_string()`. Every new text shows, but almost every struct with a text in it needs one.
4. **What is `text.len()`?** `"né👩‍🚀"` has 14 bytes, 5 characters and 3 signs that a person sees.
   - (a) **An error that shows the three ways to ask. Recommended:** no one gets the wrong number by accident. It could become (b) later without breaking a
     program.
   - (b) Bytes, as in Rust and Go: short and fast, and wrong for "at most 20 characters".
   - (c) What a person sees, as in Swift: what beginners expect, but it reads the whole text each time.
5. **`text[0..10]` cuts through the middle of an `é`. What happens?**
   - (a) **The program stops and says where, as for a position past the end. Recommended;** as in Rust. `first_chars(10)` never does that.
   - (b) The cut moves to the start of the character: never stops, but two pieces may no longer add up, and nobody notices.
   - (c) Every cut gives a value that may be missing: safest, and every cut needs an `else`.
6. **How does one say "two decimals" in a text?**
   - (a) **`f"{price.fixed(2)}"`. Recommended:** ordinary functions, which the editor can list and you can write yourself. (b) can still be added.
   - (b) `f"{price:.2}"`, as in Rust and Python: short and widely known, but a second little language to learn.
7. **Is there a `for` loop?** You chose `each` as the normal way through a list. Rust programmers, and language models, write `for` without thinking.
   - (a) **No. Recommended:** one way to write it, `users.each(|user| { … })`, and `(0..10).each(|i| { … })` to count. `break`, `continue`, `return` and `?`
     work in both. `for` is a reserved word whose error shows the `each` to write, so (b) can still be added. What it can't do is give away a variable from
     outside, as a closure can't.
   - (b) Yes, `for user in users { … }`, as a second way to write the same `each`: familiar, but every list can then be gone through in two ways.
