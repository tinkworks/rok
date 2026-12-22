# rok fmt

`rok fmt` prints the lossless syntax tree ([syntax.md](syntax.md)) in one layout. There are no options:
two files with the same tokens and comments format to the same text whatever their spacing, but for
the blank lines kept and on which line a comment was (below). The compiler still builds
unformatted code ([design.md](design.md), goal 10).

```bash
rok fmt src/                 # rewrite the .rok files under src/ and list the ones it changed
rok fmt --check tests/fixtures  # change nothing; list the files that aren't formatted
```

Exit codes: 0 all formatted; 1 `--check` found a file that isn't; 2 usage; 3 a file has syntax errors;
4 no `.rok` file under the paths, or a file or directory that can't be read, isn't UTF-8 or can't be written.
With several, the highest: after an error the other files are still formatted. A directory is searched for
`.rok` files; hidden directories and symlinks in it are skipped, so a file behind a symlink is formatted only
where it is, or by naming the link. A file named on the command line is formatted whatever its extension.
A file named twice is formatted once. Of many syntax errors only the first are shown, unless `--all-errors` is given
([cli.md](cli.md), Limits).

## Writing a file

`rok fix` writes the same way. The new text goes to a new file in the same directory, which then takes the old one's name, so a write that
fails leaves the file as it was.

- A symlink stays, and the file it points to is formatted. A hard link is broken: the file's other names
  keep the old text.
- The permissions are kept; a read-only file is an error and stays as it is.
- Extended attributes, such as a Finder tag on macOS, are lost: std can't read them, and what else could
  takes `unsafe` or another dependency.
- The temporary file, `.rok-fmt-<process>-<n>.tmp`, never replaces or follows anything that has its name
  already. A run that is killed can leave its own. A later run that writes a file in that directory removes
  it, if it is a regular file with such a name, last written over an hour ago.
- A file edited between reading and replacing it is an error, and the edit stays. The check is just before
  the rename: an edit in the instant between the two would still be lost. If the file holds the formatted
  text by then, another run was first, and that is no error.
- The new file isn't flushed to the disk before it is renamed, so after a loss of power within seconds the file may be empty or
  cut. Flushing takes 6 ms a file: `rok fmt` on 1,000 small files took 5.9 to 6.3 s with `File::sync_all` before the rename and
  0.18 to 0.24 s without (Apple M3 Max, macOS 26.6, three runs each of a release build, 2026-12-22, load average 13).

A byte-order mark (U+FEFF) at the start of a file is removed, so there is still one way to write a file.

## Layout

- **Indent** 4 spaces, never tabs. Lines end in `\n`, with no trailing spaces; the file ends in one
  `\n`, and an empty file stays empty. The inside of a block comment is the exception (below).
- **Width 100**, counted in characters, not columns: a double-width character or an emoji counts as one,
  and a combining mark as one more. A line that is wider is broken where it can be. 100 is rustfmt's
  default and leaves room for two files side by side; this repository's Rust uses 140 (`rustfmt.toml`),
  but rok code is indented by blocks more than by long signatures. A comment at the end of a line isn't
  counted.
- **Braces** open on the line of what they belong to (`fn f() {`, `if x {`, `} else {`) and close on a
  line of their own. An empty block or struct is `{}`. After a condition or a header whose last line is
  indented, the `{` is on a line of its own, to set the block apart from it.
- **One per line:** items, statements, the value at the end of a block, a struct's fields, an enum's cases, with a comma after the last, and the
  arms of a `when`.
- **Items** are one blank line apart. Elsewhere a run of blank lines becomes one, and none follows a `{`
  or precedes a `}`.
- **Strings** are printed as they are written, never changed or split over lines.
- **Spaces** around binary and assignment operators, `->` and `=`; after `,`, `:` and the `;` of
  `[T; n]`; none inside `()` and `[]`, after a prefix operator or around `.`. Two tokens that would lex
  as others when joined keep a space: `& &x`, `- -x`, `t.0 .1`.
- **An `if` used as a value** is one line if it fits: `let x = if a { 1 } else { 2 };`. Each of its two blocks
  must be one expression, and not another `if`; one with an `else if` always takes lines, and so does an
  `if` that is a statement or the value of a block.

### Breaking a line

Whatever fits on one line, up to the next place the line may break, is on one line. What doesn't is broken
from the outside in, and where the author broke it doesn't matter. The rules are rustfmt's, but simpler:

- **Lists** (arguments, parameters, array elements, a struct literal's fields): each element gets a line, one
  level deeper, with a trailing comma, and the closing bracket a line of its own. A list on one line has
  no trailing comma. A list with a block that takes lines in it, or a comment that ends a line, is always broken.
- **Lists of short values** are filled: as many on each line as fit. An array or a call's arguments, if
  every element is a literal of at most 26 columns or a name of at most 10 (rustfmt's limit for both),
  perhaps after prefix operators, which count, and has no comment inside it. 26 fits any 64-bit integer
  without a suffix, in decimal with `_` every three digits or in hexadecimal with `_` every two or more: one of
  those shouldn't put each of the others on its own line. With a suffix the longest don't fit:
  `18_446_744_073_709_551_615u64` is 29 columns. A comment that ends
  a line ends it here too, so the rows of a table stay as they were marked, and an element with a label
  ([below](#comments)) starts one. An array of arrays isn't filled, so a matrix keeps a row a line:

  ```rok
  fn f() {
      let primes = [
          2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89,
          97, 101, 103, 107,
      ];
      let identity = [
          [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
          [0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
          [0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
      ];
      let limits = [
          1_000_000, 10_000_000, 100_000_000, // small
          0xffff_ffff, 18446744073709551615, // large
      ];
  }
  ```

- **Operators:** a line break before each operator of one precedence (`a + b - c`), one level deeper. An
  operand that binds tighter is broken only if it doesn't fit on its own line, a level deeper again.
- **Chains** of two or more `.`: a line break before each, one level deeper, but not after a first name of up
  to 4 columns: `list.items` stays together. With a single `.`, the call's arguments are broken instead,
  unless what is before them doesn't fit.
- **Values** after `=`, an assignment operator or a field's `:` go on the next line, one level deeper, if they
  fit there whole; otherwise they start on the line of the `=` and are broken by the rules above.
- **`[x; n]`** and `[T; n]` break before the length, if it doesn't fit.
- No break that would leave what follows no further left: `a + …` keeps a first operand of up to 3 columns,
  and one of 4 if what follows fits.

```rok
fn f() -> i64 {
    let total = first_long_condition_name * weight_of_first
        + second_long_condition_name * weight_of_second
        + third_value;
    if first_long_condition_name && second_long_condition_name
        || third_long_condition(both, some, arguments) && fourth
    {
        list.items
            .filter(first_argument_value)
            .map(second_argument_value)
            .fold(third_argument_value, 12)
            .finish_it();
    }
    let color = if index_of_the_cell % number_of_colors == 0 {
        palette_first[index_of_the_cell]
    } else {
        palette_other[3]
    };
    let result =
        compute_something(first_argument_value + 1, second_argument_value, third_argument_value, 4);
}
```

An enum's case is one line if it fits, and else its parts are broken as a list. **In a `when`** every arm starts a line, and:

- **Patterns** joined with `|` are filled, as short values are: a new line begins with `|`, one level deeper.
- **`if` and its condition** stay on the patterns' last line if they fit there whole. If not, they go on lines of their own, one level deeper.
- **The value** after `->` is laid out as one after `=`: it goes on the next line, one level deeper, only if it fits there whole. A block's `{` stays with
  the `->`, or stands on a line of its own if the line of the `->` is indented deeper than the arm.

```rok
enum Token {
    Number(value: i64, base: i64),
    Plus,
    Minus,
}

fn weight(token: Token, limit: i64) -> i64 {
    when token {
        Number(value, 10) if value < limit -> value
        Number(value, _) -> {
            print("another base");
            value * 2
        }
        Plus | Minus | Star | Slash | Percent | Less | LessEqual | Greater | GreaterEqual | Equal
            | NotEqual | And | Or -> 2
        Name(first_letter, number_of_letters)
            if first_letter == underscore && number_of_letters > the_longest_name_allowed -> 3
        else ->
            the_weight_of_what_is_left(limit, first_argument_value, second_argument_value, 12345)
    }
}
```

What has none of these places, such as a long name alone in `()` or `[]`, a long type or a long comment, is
left long.

## Comments

Every comment is kept, in order and byte for byte, but for two things:

- a line comment loses the spaces, tabs and carriage returns at its end; a no-break space or any other
  character stays;
- in a block comment, a carriage return just before a line break goes, so CRLF becomes LF. Nothing else
  changes: spaces at the ends of its lines stay, and its lines are not indented again.

Where they go:

- **A label**, a block comment with code after it on its line, goes with that code if that starts a
  statement, an item, a field or a list's element: in front of it, on the same line. Wherever a line is
  broken, it is before the label, never between the two. `/* why */ let x = 1;` stays one line, and so
  `let a = 1; /* why */ let b = 2;` puts the comment in front of `let b`: one rule for statements and
  arguments, and a comment never moves from what it was written next to. A block comment of several lines
  goes on lines of its own above that code.

  ```rok
  fn f() {
      /* why */ let x = 1;
      draw_text(
          /* title */ first_argument_value_here,
          /* bold */ true,
          /* italic */ false, // for now
          /* size */ twelve_points_or_the_size_the_user_has_set,
      );
  }
  ```

- Anywhere else, in an expression, a type or a header, a block comment that starts a line and has code
  after it on that line keeps that code: the line starts with the two together. One of several lines
  stays above the code.

  ```rok
  fn f() {
      let area = (
          /* width */ w + 2)
          /* height */ * h;
  }
  ```

- Any other comment on a line of its own stays on its own line, indented as the code after it (inside a
  block, as the block's contents), with a blank line before it kept.
- Any other comment after code on the same line stays after it, one space apart, or none after a `(` or
  `[` if it is a block comment. So a comment with nothing after it on its line stays with what comes before,
  even in a list: `a, /* c */` and then `b` on the next line. A line comment ends the line, and what it is
  in is broken there; a block comment that ends one breaks only a list, between two elements or before the first.
- Before a `,` or `;` a block comment stays, on that line: `g(a /* c */, b)`. A line comment has to go after
  it, since it would comment the `,` out: `a // c` with the `,` on the next line becomes `a, // c`.
- When a line comment ends a line in the middle of an expression or a type, the rest goes on one level deeper:

  ```rok
  fn f() {
      let x = a // c
          + b;
  }
  ```

## Files with errors

A file with any syntax error is left exactly as it is: `rok fmt` prints the errors and exits 3. Formatting
only around errors would move tokens the parser couldn't place, and an editor's format-on-save would
then rewrite code the user is in the middle of typing. The language server can format a file again once
it parses.

## What formatting keeps

Tested in `src/fmt/props.rs` over the generated programs of `src/testgen.rs`, with short names, with
names long enough to break lines and comments of every kind, and damaged, and over lists of 1 to 300
elements: short ones, tables with comments and long numbers, and arguments with labels (`ROK_FMT_CASES=200000 cargo test --release --lib fmt` for a long run):

- `fmt(fmt(x)) == fmt(x)`;
- the tokens are the same, but for a list's trailing comma, and so is the tree: an arm still begins where it did;
- no definition's hash changes ([query.md](query.md) leaves out trivia and that comma), and after formatting
  no definition is resolved, checked (types and borrows), lowered to MIR or compiled again, by the query engine's
  own counts;
- the result is the same on any number of threads;
- the comments are the same, in the same order, but for the two changes above;
- without comments, the result is the same whatever spaces and line breaks were between the tokens, but for those that end an arm;
- a label is on the line of its element, and one that started a line anywhere is on that of its code;
- a comment that ended a line is on that of what was before it;
- a line of a filled list has no room for the next element, unless a comment ends it or a label starts the next;
- no line over the width has a place left where it could break;
- the result parses without an error, and a file with errors is refused, not changed.

Speed, on [bench](../bench/README.md#format)'s 100,000-line program: `rok fmt` parses and formats a large file on
all the cores there are. The goal (#26) is both in at most 1.5 times the parse on one thread, and is met on two threads
or more: 1.0 times on two, 0.4 on eight, when those cores are free (2026-12-22). On one thread it is 1.75 to 1.86.
