# rok fmt

`rok fmt` prints the lossless syntax tree ([syntax.md](syntax.md)) in one layout. There are no options:
two files with the same tokens and comments format to the same text whatever their spacing, but for
the blank lines kept and whether a comment was on a line of its own (below). The compiler still builds
unformatted code ([design.md](design.md), goal 10).

```bash
rok fmt src/                 # rewrite the .rok files under src/ and list the ones it changed
rok fmt --check tests/fixtures  # change nothing; list the files that aren't formatted
```

Exit codes: 0 all formatted; 1 `--check` found a file that isn't; 2 usage; 3 a file has syntax errors;
4 no `.rok` file under the paths, or a file that can't be read, isn't UTF-8 or can't be written. With
several, the highest. A directory is searched for `.rok` files, hidden directories skipped; a file named
on the command line is formatted whatever its extension.

## Layout

- **Indent** 4 spaces, never tabs. Lines end in `\n`, with no trailing spaces; the file ends in one
  `\n`, and an empty file stays empty.
- **Width 100.** A list that doesn't fit in 100 columns is broken; nothing else is. 100 is rustfmt's
  default and leaves room for two files side by side; this repository's Rust uses 140
  (`rustfmt.toml`), but rok code is indented by blocks more than by long signatures.
- **Braces** open on the line of what they belong to (`fn f() {`, `if x {`, `} else {`) and close on a
  line of their own. An empty block or struct is `{}`.
- **One per line:** items, statements, the value at the end of a block and a struct's fields.
- **Items** are one blank line apart. Elsewhere a run of blank lines becomes one, and none follows a `{`
  or precedes a `}`.
- **Lists** (arguments, parameters, array elements, a struct literal's fields) stay on one line if the
  line fits, measured to the next place a line may break: `g(a, b)`, `P { x: 1, y: 2 }`. Otherwise
  each element gets a line, one level deeper, with a trailing comma, and the closing bracket a line of
  its own. A list on one line has no trailing comma. A list with a block that isn't empty, or a comment
  that ends a line, is always broken. An outer list breaks before an inner one.
- **Spaces** around binary and assignment operators, `->` and `=`; after `,`, `:` and the `;` of
  `[T; n]`; none inside `()` and `[]`, after a prefix operator or around `.`. Two tokens that would lex
  as others when joined keep a space: `& &x`, `- -x`, `t.0 .1`.
- **Long lines** that have no list to break, such as a long chain of `+`, are left long.

## Comments

Every comment is kept, and its text as written; a line comment loses its trailing spaces.

- A comment on a line of its own stays on its own line, indented as the code after it (inside a block,
  as the block's contents), with a blank line before it kept.
- A comment after code on the same line stays after it, one space apart. A line comment ends the line,
  and a list it is in is broken.
- A comment before a `,` or `;` goes after it: `g(a /* c */, b)` becomes `g(a, /* c */ b)`.
- Comments inside a type or an expression that isn't a list (`[i64 // c` …) stay where they are, and the
  code after a line comment starts the next line at the same level.

## Files with errors

A file with any syntax error is left exactly as it is: `rok fmt` prints the errors and exits 3. Formatting
only around errors would move tokens the parser couldn't place, and an editor's format-on-save would
then rewrite code the user is in the middle of typing. The language server can format a file again once
it parses.

## What formatting keeps

Tested in `src/fmt.rs` (`props`) over the generated programs of `src/testgen.rs`, with short names, with
names long enough to break lists, and damaged:

- `fmt(fmt(x)) == fmt(x)`;
- the tokens are the same, but for a list's trailing comma; so a definition's hash (#4) must leave out
  trivia and a trailing comma, and then formatting never changes it;
- the comments are the same, in the same order;
- the result parses without an error, and a file with errors is refused, not changed.

Speed: the 100,000-line program of [bench](../bench/README.md#format) formats in 1.4 times its parse time.
