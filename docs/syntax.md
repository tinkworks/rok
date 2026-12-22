# rok: syntax of the milestone-1 subset

The lexer and parser in `src/syntax/` read the subset that [design.md](design.md) lists for the first
milestone: `i64`, `u64` and `bool`, `let` and `let mut`, functions and recursion, `if`, `while` and
`loop`, structs passed by value, fixed arrays and slices, `&` and `&mut` parameters. `print_i64` and
`alloc_array` are ordinary calls to names the resolver knows, and `f64` literals lex already, for
`nbody`. String literals parse too, for hello world (#76). [types.md](types.md) says what all of it means. Types such as `i64` are
names too: the parser doesn't tell them from a struct's name.

## Tokens

The input is UTF-8 text (`&str`). Every byte of that text is in exactly one token or in the trivia
(whitespace and comments) between two tokens. Trivia is not stored as tokens: it is the gap between one
token's span and the next, so the tokens and their gaps give the text back. `Tokens::trivia_before`
gives a token's gap and `trivia` splits it into whitespace and comments. A file that isn't UTF-8 never
reaches the lexer: what happens to one is not decided yet.

```text
whitespace    = (' ' | '\t' | '\n' | '\r')+
line_comment  = '//' (any byte but '\n')*
block_comment = '/*' (block_comment | any)* '*/'        nested, as in Rust; unclosed runs to the end
ident         = (letter | '_') (letter | digit | '_')*    unless it is a keyword
int           = digit (digit | '_')* suffix?  |  '0' ('x' | 'o' | 'b') (letter | digit | '_')*
float         = digit (digit | '_')* '.' digit (digit | '_')* suffix?
suffix        = (letter | digit | '_')+                  such as `i64`, judged by the type checker
string        = '"' (escape | any character but '"', '\', '\n' and '\r')* '"'
escape        = '\' ('n' | 'r' | 't' | '0' | '\' | '"')  |  '\x' hex hex  |  '\u{' hex+ '}'     one to six hex digits
keyword       = break continue else false fn if let loop mut return struct true while
punctuation   = ( ) { } [ ] , ; : . -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %=
                & && &= | || |= ^ ^= !
```

Operators are read greedily: `a<<=b` is `a`, `<<=`, `b`. Any other character, a non-ASCII one
included, is an error token of one character.

How the lexer is fast, in [bench](../bench/README.md): it first marks, 64 bytes at a time, which bytes
can be in a word and which are whitespace, in a loop the compiler vectorizes; from those it makes a bit
for every byte a token starts at. It then takes the tokens bit by bit, so that no token waits on the
one before it and whitespace costs nothing. Each token's kind and length come from its first eight bytes
without a branch: a table of the first two bytes for punctuation, the word mask for a word's length and
a perfect hash for keywords. Comments, strings, floats, shifts and errors are rare and read byte by byte.

### Strings

Choices, close to Rust's, that the owner can still change:

- A string is UTF-8 text in double quotes. `//` and `/*` in one are text, and a quote in a comment starts
  no string.
- The escapes are `\n`, `\r`, `\t`, `\0`, `\\`, `\"`, `\x` with two hex digits up to `7F`, so that a string
  is always UTF-8, and `\u{…}` with one to six hex digits, for any character: not a surrogate and not
  above `10FFFF`. Unlike in Rust, `\'` is not one and `\u{…}` takes no `_`.
- A string ends on its line. There is no raw line break in one, and no `\` at the end of a line to go
  on with the next. An unfinished string is one token up to the line's end (`\n` or `\r`), so a missing
  quote can't swallow the rest of the file, and a file can be split at a line without cutting a string.
- A plain string has no values in it: `{` and `}` are text. `f"Hello, {name}"` is to be the string with
  values, later; how it treats private values is decided with logging (#65).
- So every name directly before a quote (`f"…"`, `r"…"`, `foo"…"`) is reserved, as in Rust's 2021 edition:
  one error, "reserved string prefix", over the name. The name and the string are one `Str` token, and the
  escapes in it are not judged. With a space or a comment between them they are a name and a string.
  `r#"…"#`, with any number of `#`, is reserved in the same way, on one line. An unfinished string after a
  name is only that, "unterminated string": in `print(abc");` it is the opening quote that is missing.
- A keyword is no prefix, unlike in Rust: `return"a"` is `return "a"`, and `rok fmt` puts the space in. No
  keyword can become a prefix, so there is nothing to reserve.
- The invisible characters that change the direction of text, U+202A to U+202E and U+2066 to U+2069, are
  errors in strings and comments, as with rustc's lints: they can make code look like something else.
  In a string, write the escape: `\u{202E}`.

The token keeps the literal's source text. `unescape` gives what it stands for, borrowed if there is no
escape. It has an answer for a literal with errors too: a bad escape stands for U+FFFD, and a prefix
for nothing.

## Grammar

`?` is optional, `*` is any number, `( )` groups. A comma-separated list may end with a comma.

```text
file       = item*
item       = fn | struct
fn         = 'fn' ident '(' (param (',' param)* ','?)? ')' ('->' type)? contract block
contract   = ('requires' cond)* ('ensures' cond)*       names anywhere else (contracts.md)
param      = 'mut'? ident ':' type
struct     = 'struct' ident '{' (field (',' field)* ','?)? '}'
field      = ident ':' type

type       = ident                         i64, u64, bool, a struct
           | '[' type ';' expr ']'         fixed array
           | '[' type ']'                  slice
           | ('&' | '&&') 'mut'? type      reference; `&&` is two

block      = '{' stmt* expr? '}'           the last expression without `;` is the block's value
stmt       = 'let' 'mut'? ident (':' type)? ('=' expr)? ';'
           | block_like ';'?               ends at its `}`, as in Rust
           | expr ';'
           | ';'
block_like = if | while | loop | block

expr       = assign
assign     = or (assign_op assign)?        right-associative
assign_op  = '=' | '+=' | '-=' | '*=' | '/=' | '%=' | '&=' | '|=' | '^=' | '<<=' | '>>='
or         = and ('||' and)*
and        = cmp ('&&' cmp)*
cmp        = bitor (('==' | '!=' | '<' | '<=' | '>' | '>=') bitor)*
bitor      = bitxor ('|' bitxor)*
bitxor     = bitand ('^' bitand)*
bitand     = shift ('&' shift)*
shift      = sum (('<<' | '>>') sum)*
sum        = product (('+' | '-') product)*
product    = prefix (('*' | '/' | '%') prefix)*
prefix     = ('-' | '!' | '*') prefix
           | ('&' | '&&') 'mut'? prefix
           | postfix
postfix    = atom ('(' (expr (',' expr)* ','?)? ')' | '[' expr ']' | '.' (ident | int))*
atom       = int | float | string | 'true' | 'false'
           | ident
           | ident '{' (ident (':' expr)? (',' ident (':' expr)?)* ','?)? '}'    struct literal
           | '(' expr ')'
           | '[' (expr (',' expr)* ','?)? ']'
           | '[' expr ';' expr ']'
           | block_like
           | 'break' expr? | 'continue' | 'return' expr?
if         = 'if' cond block ('else' (if | block))?
while      = 'while' cond block
loop       = 'loop' block
cond       = expr, without a struct literal outside parentheses: `if x {` opens the body;
             in a contract it doesn't start with `{` either
```

Left-associative operators chain in a loop, not by recursion, and so does `else if`: a long chain
can't overflow the stack. Nesting is limited to 256 levels of expressions, types and blocks together;
past that the next token is an error, not a crash.

## Errors

The parser never stops. At an error it records a diagnostic and goes on:

- A missing token (`;`, `)`, a name) is reported and not invented: the tree has no node for it.
- An unfinished string is an error over the whole token, and a bad escape one over the escape; both stay
  `Str` tokens, so the parser sees a literal.
- Right after an unfinished string, a missing `,`, `;`, `)`, `]`, `{` or `}` of the same statement is no
  error: the string may have swallowed it. If the string's line ends in `;`, so does the statement, and
  the statement takes no `,`, `)`, `]` or `}` of the next line, which starts a new one, unless it starts
  with an operator, `(` or `[`: those can still go on with a call or a list around the string. A block's
  missing `}` is still an error. So a missing closing quote is usually one error, but not always: a
  swallowed `{`, as in `if g("abc) {`, or a line without its `;` can give more.
- The parser records no error at a string with a name before its quote: it has its own.
- A token that can't start what is expected goes into an `Error` node. Between items, everything up
  to the next `fn` or `struct` is one `Error` node.
- A block that is still open at `fn`, `struct` or the end of the file ends there, with one error.
- In a contract, tokens that belong to no clause go into one `Error` node, up to the body, a `->` or the next item.
  A `requires` after an `ensures`, or a `->` after a clause, is one error and is parsed all the same.
- Lists stop at a token that belongs to their parent: a parameter list at `{`, `}` or `;`.

So every token is in the tree whatever the input, and printing the tree gives the text back.

## The tree

A parse gives a `Tree` of three flat arrays:

- **tokens**: a kind (one byte) and a span (two `u32`) for each token; trivia is the gap between two
  spans, so the tree is lossless without storing it;
- **nodes**: 16 bytes each, a kind, the range of tokens it covers and the index of the first node of
  its subtree, stored in **postorder**: children before their parent, the root (`File`) last;
- **diagnostics**: a span and a message.

A node's span is from its first token to its last, so trivia between nodes belongs to the parent.
Children are found by walking back from the node: its last child is the node before it, and each
child's subtree start is the next one back. Nothing points anywhere else, so the tree is a few
flat vectors, has no lifetimes and can be stored or compared as it is.

**Why flat and postorder, not a green/red tree.** A green/red tree (Roslyn, rust-analyzer's rowan)
allocates each node and shares unchanged subtrees between versions of a file. Its sharing pays when
the tree itself is the thing kept across edits. Here the incremental queries of #4 are keyed by
definitions, not nodes: an edit re-lexes and reparses the file (about 42 ns a line, measured in
[bench](../bench/README.md)), each top-level item (`Tree::items`) is cut out by its span, and a
query's input is the item's text or a hash of its tokens. Two parses of an unchanged item give
the same subtree, its offsets shifted by the text before it, so the query layer can compare them and
skip what didn't change, without the tree sharing memory. What that needs from the tree is cheap to build, compact and deterministic:

- **Postorder** lets an operator wrap the operand already parsed (`a` then `+ b`) by pushing one
  node, with no moving or patching; a preorder array would have to insert before the operand.
- **`NodeId`** is an index, stable for a parse and the same for the same text. Ids shift when the
  text before them changes, so a query that must survive an edit keys on the item (its name and
  span), not on a `NodeId`.
- **Spans** are byte offsets into the file, from token offsets, so a diagnostic or a definition's
  position is two loads.

## In pieces

`parse` uses the caller's thread. `parse_on` (`src/syntax/pieces.rs`) may use up to as many as the caller
allows, and gives the same tree, spans and diagnostics for any number:

- **Cuts.** The text is cut into pieces of about the same length, one a thread, each at a line
  that begins with `fn` or `struct`. A text gets a second thread from 64 KiB on, so a piece is about 32 KiB
  or more, but the next such line can make one shorter. Only a block comment runs past the end of a line, so such a
  line starts an item unless it is in one. A keyword elsewhere in a line is never a cut: it may be in a
  line comment or a string. A token added later that can hold a raw line break needs a check of its own.
- **Guess, then check.** Every piece is lexed and parsed at once, as if its cut were good. Its last token
  is the next piece's keyword, seen but not taken, so an open block ends there with the same error. A cut is
  bad only if the piece before it ends in an open comment, or if its parser, 256 levels deep, takes the
  keyword as an error. Both are known when that piece is done. What the parser drops after an unfinished
  string needs no check: it looks back at one token, and an item starts by taking its keyword.
- **Join.** The caller's thread adds the pieces in order: it copies the arrays and adds an offset to spans
  and indexes, since nothing in them points outside the piece. A piece with a bad cut is parsed again, up to
  the first cut after the comment; if that isn't clean either, to the end of the text. So a byte is read at
  most five times, whatever the text: the search for cuts is one of them.
- **Memory.** Joining copies, so the peak is about twice that of one thread: 1.0 GB against 0.53 for a
  47 MB program on 4 threads (2026-12-21, Apple M3 Max).
- **When the grammar grows.** A rule that takes `fn` or `struct` anywhere but at the top level (nested
  functions, `impl` blocks, attributes, macros) needs a check like the one at 256 levels, and a case in the
  tests. No rule may look past an item's keyword; `nth` asserts it. None may look back past
  one either: the piece doesn't have what is before it.

**One item again.** The same rule would let an edit parse one item and keep the rest: parse the text from
the edited item's keyword to the next item's as a piece, and if its end is clean, put its tokens and nodes
in place of the old ones and shift those after it. This is not built. The arrays are flat, so the shift
still touches everything after the edit, about what a join costs (0.4 ms for 100,000 lines), but only
the item is lexed and parsed.

## Tests

- `src/syntax/mod.rs` `tests`: precedence, associativity, struct literals in conditions, `else if`,
  recovery, spans, nesting of 100,000 levels and chains of 100,000 links.
- `src/syntax/mod.rs` `contracts`: clauses, their words as names, each misplaced clause as one error, and the
  examples of [contracts.md](contracts.md). The generated programs of `props` have contracts too.
- `src/syntax/string.rs` `tests`: each rule and error of strings with its span, and every short literal,
  damaged ones included, against a second reading of the rules that shares no code.
- `src/syntax/mod.rs` `props`, from fixed seeds with no dependency: generated programs in the subset
  parse without an error and print back byte for byte; random pieces of the language, random bytes
  (decoded as UTF-8 first, invalid sequences replaced) and damaged programs print back byte for byte, keep the tree's shape and never panic.
  The lexer gives what `scan` gives byte by byte, on the same texts and at every edge of a 64-byte block.
- Pieces, `src/syntax/pieces.rs` `tests` and `props`: cuts forced at every byte of a text and at random ones, in
  comments and tokens too, give the tree of one piece, for up to 16 pieces of generated and damaged programs,
  random pieces and random bytes. `cargo test --release a_million -- --ignored` runs 1.2 million cases, 820,000 of them with pieces to join.
- Work, counted in bytes read and not in time: `the_work_grows_with_the_text`, in the lexer and in the pieces,
  on open comments, 100,000 open brackets, one huge item and the like.
