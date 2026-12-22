# rok

> rok is a small language that looks like Rust and compiles to native code. This page is all you need to write programs in its first subset. If it doesn't mention something, rok doesn't have it, even if Rust does.

The compiler is unfinished. This describes the language it is being built to accept first.

### An example

```rok
struct Stats {
    count: i64,
    largest: i64,
}

// A slice doesn't know its length yet, so it is passed too.
fn stats(xs: &[i64], length: i64) -> Stats {
    let mut largest = xs[0];
    let mut i = 1;
    while i < length {
        if xs[i] > largest {
            largest = xs[i];
        }
        i += 1;
    }
    Stats { count: length, largest: largest }
}

fn fill(xs: &mut [i64], length: i64) {
    let mut i = 0;
    while i < length {
        xs[i] = i * i % 7;
        i += 1;
    }
}

fn add_one(x: &mut i64) {
    *x += 1;
}

fn main() {
    let xs: &mut [i64] = alloc_array(10);
    fill(xs, 10);
    let s = stats(xs, 10);
    let mut n = if s.largest > 5 { s.largest } else { 0 };
    add_one(&mut n);
    let small = [3, 1, 2];
    let first_even = loop {
        if n % 2 == 0 {
            break n;
        }
        n += small[1];
    };
    print("the first even number:");
    print_i64(first_even);
}
```

### Definitions

- A file holds only `fn` and `struct` definitions, in any order. The program starts at `fn main()`, which can return an `i64` to exit with.
- All files of a program share one set of names. There are no imports.
- Every parameter, field and result has a type. A function that returns nothing has no `->`.
- Comments are `//` and `/* */`, which nest.
- These words can't be names: {{keywords}}

### Types

{{types}}
- a struct: `Point { x: 1, y: 2 }` gives every field; `Point { x, y }` takes variables of those names
- `[T; 8]`: an array. Its length is a number written out. Values: `[1, 2, 3]`, `[0; 8]`
- `&[T]`, `&mut [T]`: a slice. `&a` of an array can be passed as one
- `&T`, `&mut T`: a reference, only as a parameter, a result or a variable: never in a struct, an array or another reference

Inside a function a `let` can leave out the type. A plain number is then an `i64`, whatever later lines do with it: write `let mut i = 0u64;` to compare `i` with a `u64`.

### Statements and values

- `let` and expressions end with `;`. The last expression of a block, without `;`, is the block's value.
- A variable that changes is `let mut x`, a parameter that changes `mut x: i64`. A second `let x` hides the first.
- Conditions are `bool`s, without parentheses, and bodies always have braces.
- `if` gives a value when it has an `else`. `loop` gives the value of its `break x;`. `while` gives none.
- An index is an `i64` or a `u64`.
- Use what a function returns. To ignore it, write `let _ = f();`.
- To go on using a struct or an array after a call, pass `&x`.
- `.` and `[]` read through a reference. Operators don't: write `*x + 1`.
- Strings are literals only, on one line, with the escapes `\n \r \t \0 \\ \" \x41 \u{1F600}`.
- Overflow, division by zero, a shift by 64 or more and an index out of bounds stop the program, in every build.
- Everything runs from left to right as written.

### Operators, tightest first

Calls, `[]` and `.` bind tighter than these.

{{operators}}

Both sides have the same type. Arithmetic, shifts and `<` take integers; `==`, `!=`, `&`, `|`, `^` and `!` integers or `bool`s; `&&` and `||` `bool`s; `-x` an `i64`.

### Built-in functions

{{functions}}

### Not in rok

- `for`, ranges, `match`, `enum`, tuples, closures, methods, `impl`, traits, generics, lifetimes, macros (`print`, not `println!`)
- `use`, `mod`, `pub`, `const`, `static`, attributes, `unsafe`, `async`
- `as` (write `i64(x)`), `++`, `.len()` (pass the length), `usize`, `i32`, floating-point numbers, `char`, `String`, `Vec`, `Box`, `Option`
- values in strings: print text and numbers with separate calls

### Error codes

{{errors}}

## Documentation

- [Language reference](docs/reference/language.md): the tokens and the whole grammar
- [Error codes](docs/reference/errors.md): a page for each, with a wrong and a right example
- [Formatting](docs/fmt.md): the one layout of `rok fmt`
