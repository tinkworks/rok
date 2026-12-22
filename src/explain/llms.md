# rok

> rok is a small language that looks like Rust and compiles to native code. This page is all you need to write programs in its first subset. If it doesn't mention something, rok doesn't have it, even if Rust does.

The compiler is unfinished. This describes the language it is being built to accept first.

### An example

```rok
struct Stats {
    count: i64,
    largest: i64,
}

fn stats(xs: &[i64]) -> Stats {
    let mut largest = xs[0];
    let mut i = 1;
    while i < xs.len() {
        if xs[i] > largest {
            largest = xs[i];
        }
        i += 1;
    }
    Stats { count: xs.len(), largest: largest }
}

fn fill(xs: &mut [i64]) {
    let mut i = 0;
    while i < xs.len() {
        xs[i] = i * i % 7;
        i += 1;
    }
}

fn add_one(x: &mut i64) {
    *x += 1;
}

fn main() {
    let xs: &mut [i64] = alloc_array(10);
    fill(xs);
    let s = stats(xs);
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

- A file holds only `fn` and `struct` definitions, in any order. The program starts at `fn main()`, which can return an `i64` to exit with, from 0 to 255: any other number stops the program with an error.
- All files of a program share one set of names. There are no imports.
- Every parameter, field and result has a type. A function that returns nothing has no `->`.
- Between the signature and the `{`, `requires a > 0` and then `ensures result > a`, each with one condition, are a contract. Nothing checks it yet.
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
- A value that nothing uses is an error: write `let _ = f();` to ignore one.
- A variable or a parameter that nothing reads is always an error: remove it, or name it `_x`.
- `.` and `[]` read through a reference. Operators don't: write `*x + 1`.
- Strings are literals only, on one line, with the escapes `\n \r \t \0 \\ \" \x41 \u{1F600}`.
- Division by zero and an index out of bounds stop the program in every build. Overflow and a shift by 64 or more stop it in a dev build and in `rok test`; in a release build overflow wraps around.
- Everything runs from left to right as written.

### Values and references

- Numbers, `bool`s, and structs and arrays of up to 64 bytes (8 `i64`s) are copied by themselves. A larger one is moved when it is passed, returned or assigned, and its variable is then empty: pass `&x`, or `x.copy()`.
- A large value can't be moved out of a field, an element or a reference: use `&rows[i]` or `rows[i].copy()`.
- A variable needs a value on every way that leads to its use.
- `&mut x` needs `let mut x`. It is written in the call, `add_one(&mut n)`; a variable that is a `&mut` already is passed as it is, `fill(xs)`.
- Until the last use of a reference, what it refers to can't be changed, and behind a `&mut` it can't be read either. Two fields are apart, two elements of an array aren't: pass the array and the indexes.
- A call's other arguments may read what it changes: `f(&mut x, x)`, `f(&mut xs, xs.len() - 1)`. They can't change it or keep a `&` to it: write `let v = g(&mut x);` and then `f(&mut x, v)`.
- `xs.len()` works while an element of `xs` is borrowed.
- A function returns only references that come from its reference parameters, never one to its own variable or its `alloc_array`.

### Operators, tightest first

Calls, `[]` and `.` bind tighter than these.

{{operators}}

Both sides have the same type, except of a shift. Arithmetic, shifts and `<` take integers; `==`, `!=`, `&`, `|`, `^` and `!` integers or `bool`s; `&&` and `||` `bool`s; `-x` an `i64`.

### Built-in functions

{{functions}}

### Not in rok

- `for`, ranges, `match`, `enum`, tuples, closures, methods of your own, `impl`, traits, generics, lifetimes, macros (`print`, not `println!`)
- `use`, `mod`, `pub`, `const`, `static`, attributes, `unsafe`, `async`
- `as` (write `i64(x)`), `++`, `usize`, `i32`, floating-point numbers, `char`, `String`, `Vec`, `Box`, `Option`
- values in strings: print text and numbers with separate calls

### Error codes

{{errors}}

## Documentation

- [Language reference](docs/reference/language.md): the tokens and the whole grammar
- [Error codes](docs/reference/errors.md): a page for each, with a wrong and a right example
- [Formatting](docs/fmt.md): the one layout of `rok fmt`
