# rok: syntax of the milestone-1 subset

The lexer and parser in `src/syntax/` read the subset that [design.md](design.md) lists for the first
milestone, and forms of the next ones as they are built: `i64`, `u64` and `bool`, `let` and `let mut`, functions and recursion, `if`, `while` and
`loop`, structs passed by value, fixed arrays and slices, `&` and `&mut` parameters. `print_i64`, `debug` and
`alloc_array` are ordinary calls to names the resolver knows, and `f64` literals lex already, for
`nbody`. String literals parse too, for hello world (#76). [types.md](types.md) says what all of it means. Types such as `i64` are
names too: the parser doesn't tell them from a struct's name.

## Tokens

The input is UTF-8 text (`&str`). Every byte of that text is in exactly one token or in the trivia
(whitespace and comments) between two tokens. Trivia is not stored as tokens: it is the gap between one
token's span and the next, so the tokens and their gaps give the text back. `Tokens::trivia_before`
gives a token's gap and `trivia` splits it into whitespace and comments.

A file that isn't UTF-8 never reaches the lexer: `decode` takes its bytes and gives the text, or one error,
`R0001`, with the line, the column and the bytes that are no character. Every command reads files through it, and
so does the language server.

A byte-order mark (U+FEFF) at the start of a file is whitespace, since some editors on Windows write it, and `rok fmt`
removes it (the owner's decision, 2026-12-21), so that there is still one way to write a file. It is no column in an error's
place. Anywhere else it is a character that no token has.

```text
whitespace    = (' ' | '\t' | '\n' | '\r')+             and U+FEFF as a file's first character
line_comment  = '//' (any byte but '\n')*
block_comment = '/*' (block_comment | any)* '*/'        nested, as in Rust; unclosed runs to the end
ident         = (letter | '_') (letter | digit | '_')*    unless it is a keyword
int           = digit (digit | '_')* suffix?  |  '0' ('x' | 'o' | 'b') (letter | digit | '_')*
float         = digit (digit | '_')* '.' digit (digit | '_')* suffix?
suffix        = (letter | digit | '_')+                  such as `i64`, judged by the type checker
string        = '"' (escape | any character but '"', '\', '\n' and '\r')* '"'
escape        = '\' ('n' | 'r' | 't' | '0' | '\' | '"')  |  '\x' hex hex  |  '\u{' hex+ '}'     one to six hex digits
char          = "'" (escape | "\'" | any character but "'", '\', '\n' and '\r') "'"
fstring       = 'f"' text ('{' token* '}' text)* '"'          several tokens, on one line
text          = (escape | '{{' | '}}' | any character but '"', '\', '{', '}', '\n' and '\r')*
keyword       = break continue else enum false fn if let loop mut return struct true while
                and the reserved words
punctuation   = ( ) { } [ ] , ; : . .. -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %=
                & && &= | || |= ^ ^= ! ?
```

Operators are read greedily: `a<<=b` is `a`, `<<=`, `b`, and `0..n` is `0`, `..`, `n`. Any other character, a non-ASCII one
included, is an error token of one character, but a run of `#` is one token.

How the lexer is fast, in [bench](../bench/README.md): it first marks, 64 bytes at a time, which bytes
can be in a word and which are whitespace, in a loop the compiler vectorizes; from those it makes a bit
for every byte a token starts at. It then takes the tokens bit by bit, so that no token waits on the
one before it and whitespace costs nothing. Each token's kind and length come from its first eight bytes
without a branch: a table of the first two bytes for punctuation, the word mask for a word's length and
a perfect hash for keywords. Comments, strings, characters, floats, shifts and errors are rare and read byte by byte.

### Words

Every word that the next steps need is a keyword or a plain name now, so that no later step changes the lexer.

- **Reserved**, beside the keywords above: `const` `dyn` `extern` `for` `impl` `in` `move`
  `none` `pub` `self` `Self` `throw` `throws` `trait` `type` `use` `when` `where` `with`. Each is a token of its own
  kind (`Kind::is_reserved`), and the grammar uses `none` and `when` already. As a name it is one error, `R0026`, that says so and suggests another one, such as `type_`;
  the parser goes on as if it were the name. A keyword from above gives the same error where only a name can be meant, as
  in `let true = 1`. `enum`, `fn` and `struct` never do: they start an item, wherever they stand.
- **Special only in their place**, and names anywhere else: `as` `ensures` `framework` `kernel` `macro` `model` `needs`
  `ok` `old` `op` `check` `property` `requires` `result` `secret` `view`. The lexer gives an `Ident`, and the parser asks
  for its text where the word can stand, with the next token if it needs it: `kernel` before `fn`, `view` before
  `struct`, `enum`, `trait` or `type`, `secret` before a type, and `macro`, `property` and `model` before a name, where
  an item is expected.
- **After `->`,** `needs`, `requires` and `ensures` start a clause if something other than the body or another clause
  follows: `-> requires a > 0 {` is an error about the missing type. `-> requires {` and `-> secret requires a {` name
  a type. So a type may have any of these names.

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
- A plain string has no values in it: `{` and `}` are text. `f"Hello, {name}"` is the string with values, below.
- Every other name directly before a quote (`r"…"`, `foo"…"`) is reserved, as in Rust's 2021 edition:
  one error, "reserved string prefix", over the name. The name and the string are one `Str` token, and the
  escapes in it are not judged. With a space or a comment between them they are a name and a string.
  `r#"…"#` and `f#"…"#`, with any number of `#`, are reserved in the same way, on one line, and so is `#"…"#` with no name,
  as in `return#"a"#`: the error is over the `#`s. An unfinished string after a
  name is only that, "unterminated string": in `print(abc");` it is the opening quote that is missing.
- A keyword is no prefix, unlike in Rust: `return"a"` is `return "a"`, and `rok fmt` puts the space in. No
  keyword can become a prefix, so there is nothing to reserve.
- The invisible characters that change the direction of text, U+202A to U+202E and U+2066 to U+2069, are
  errors in strings and comments, as with rustc's lints: they can make code look like something else.
  In a string, write the escape: `\u{202E}`.

**Characters.** `'a'` is one token, `Char`, with one character or one escape between its quotes, and `\'` for a quote.
`''` and `'some text'` are one token and one error each, `R0015`. Without a closing quote on the line, only the
first character, or the word it is in, goes with the quote, so `don't` takes little with it.

**Strings with values.** `f"a {x} b"` is several tokens: `f"a {`, those of the value, and `} b"`; between two values
there is one such as `}, {`. Their kinds are `FStrStart`, `FStrMid` and `FStrEnd`, and a string without a value is one
`FStr`. A parser that is at a start reads an expression, then a middle and an expression again, or an end.

- `{{` and `}}` are braces in the text. A `}` alone is an error, `R0016`. Escapes are those of a plain string.
- A value may be any expression, with strings and with strings with values in it: `f"{names.join(", ")}"`. The lexer counts
  the open braces, and only inside such a string; more than 256 are one error, over the rest of the line.
- It ends on its line, as every string does, values included. So nothing that begins a line is inside of one, and a file
  can be cut there. An unfinished one is one error, also if it is the `}` that is missing: in `f"{x"` the last quote starts a
  string. The error is over all of it, and the last token has the kind that it seemed to be.
- No item starts in the braces, whatever stands there: the parser skips such a string whole when it recovers, since what
  is behind an `fn` in one isn't lexed as it would be behind an item's.
- A comment in the braces is an error, `R0016`, and a token: it could hide the closing quote.

The token keeps the literal's source text. `unescape` gives what it stands for, borrowed if there is no
escape. It has an answer for a literal with errors too: a bad escape stands for U+FFFD, and a prefix
for nothing.

## Grammar

What isn't built yet is not in it: "Not built yet", below. What stands behind `read, not checked` is a tree, and one
`R0060`.

`?` is optional, `*` is any number, `( )` groups. A comma-separated list may end with a comma.

```text
file       = item*
item       = fn | struct | enum
fn         = 'fn' ident '(' (param (',' param)* ','?)? ')' ('->' type)? contract block
contract   = ('requires' cond)* ('ensures' cond)*       names anywhere else (contracts.md)
param      = 'mut'? ident ':' type
struct     = 'struct' ident '{' (field (',' field)* ','?)? '}'
field      = ident ':' type
enum       = 'enum' ident '{' (case (',' case)* ','?)? '}'                 read, not checked: R0060
case       = ident ('(' (field (',' field)* ','?)? ')')?

type       = ident                         i64, u64, bool, a struct
           | '[' type ';' expr ']'         fixed array
           | '[' type ']'                  slice
           | ('&' | '&&') 'mut'? type      reference; `&&` is two

block      = '{' stmt* expr? '}'           the last expression without `;` is the block's value
stmt       = 'let' 'mut'? ident (':' type)? ('=' expr)? ';'
           | block_like ';'?               ends at its `}`, as in Rust
           | expr ';'
           | ';'
block_like = if | while | loop | when | block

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
if         = 'if' (cond | iflet) block ('else' (if | block))?       no `else` that has a `->` behind it
while      = 'while' (cond | iflet) block
iflet      = 'let' 'mut'? ident '=' cond                       read, not checked: R0060; no `&&`, `||` or `=` outside brackets
loop       = 'loop' block
cond       = expr, without a struct literal outside parentheses: `if x {` opens the body;
             in a contract it doesn't start with `{` either

when       = 'when' cond? '{' arm* '}'                         read, not checked: R0060
arm        = patterns ('if' expr)? '->' expr                   each on a new line, but the first and an `else`
           | expr '->' expr                                    in a `when` without a value
           | 'else' '->' expr                                  the last
patterns   = pattern ('|' pattern)*
pattern    = '_'                                               not alone in an arm: that is `else`
           | ident                                             a case, if it has a capital first letter, or a new name
           | (ident '.')* ident '(' (patterns (',' patterns)* ','?)? ')'      a case with parts
           | ident ('.' ident)+                                a case
           | '(' patterns ')'
           | '-'? int | 'true' | 'false' | 'none'
```

**Where an arm ends.** A line break means nothing in rok but between the arms of a `when`. There, outside of brackets that the arm
opened, a `(`, a `[` or a `{` that begins a line doesn't go on with what is before it, so it begins the next arm: `A -> f` and on the
next line `(b) -> 1` are two arms. An operator or a `.` that begins a line does go on, so no arm may begin with one, and `(-1) -> …`
needs its parentheses. The `if` and the condition of an arm hold no assignment. In a `when` without a value that isn't a statement, the
end of a block or the value of an arm, a missing `else` is an error of the parser; in these it is none if the `when` gives nothing, which only the
checker will know.

Left-associative operators chain in a loop, not by recursion, and so does `else if`: a long chain
can't overflow the stack. Nesting is limited to 256 levels of expressions, types and blocks together;
past that the next token is an error, not a crash.

## Errors

Every error has a code, `R0001` to `R0099`, that keeps its meaning for ever, a title for the code and a
message. They are one table, `src/syntax/code.rs`, and the lexer and the parser can only report what is in it.
The type checker's codes start at `R0101`.

| Codes | About |
|---|---|
| `R0001`, `R0003` to `R0005` | the file, its characters and its comments |
| `R0010` to `R0016` | strings and characters |
| `R0020` to `R0025` | an item, a name, a type, a statement, an expression or a list's element is expected |
| `R0026` | a reserved word is used as a name |
| `R0030` to `R0034` | punctuation that is missing |
| `R0040`, `R0041` | a struct literal in a condition; code nested too deeply |
| `R0042` to `R0044` | an arm of a `when`; `match`, which rok doesn't have; an `if let` |
| `R0050` to `R0052` | contracts |
| `R0060` | a form that isn't built yet |

The other ranges, as the designs give them, so that branches side by side don't take the same number:

| Codes | About | Design |
|---|---|---|
| `R01` | names: modules, `use`, `pub` | [modules.md](modules.md) |
| `R02` | types and calls, named arguments included | [types.md](types.md), [modules.md](modules.md) |
| `R03` | borrowing and moves | [borrow.md](borrow.md) |
| `R04` | cases, missing values and failures | [cases.md](cases.md) |
| `R05` | capabilities | [capabilities.md](capabilities.md) |
| `R06` | generics, traits and closures | [generics.md](generics.md) |
| `R07` | secrets and logging | [secrets.md](secrets.md) |
| `R08` | kernels | [gpu.md](gpu.md) |
| `R0901` | a mistake in the compiler | |
| `R10` | memory and text | [memory.md](memory.md) |
| `R11` | projects: `rok.toml` and folders | [modules.md](modules.md) |

The parser never stops. At an error it records a diagnostic and goes on:

- One token has at most one error of the parser, the first. What else is missing before the same token, as
  each bracket still open where an item ends, is most likely the same mistake.
- A character no token has gets the lexer's error and none of the parser's. Where a type, an expression or a
  list's element is expected, it is passed over.
- A list that something ends which can't be an element misses its bracket, not a `,`.
- `if x == S { a: 1 } { … }`: a name, `{`, a name and `:` in a condition can only be a struct literal. It is
  parsed as one, with an error that says to put parentheses around it. `S {}` and `S { a }` can't be told from
  a body, and are read as one.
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
  to the next `fn`, `struct` or `enum` is one `Error` node.
- A block that is still open at `fn`, `struct`, `enum` or the end of the file ends there, with one error.
- In an arm, what is wrong goes up to its `->` or the end of its line, with whatever is in brackets opened there. `=>` counts as `->`.
- `match x { … }` as a statement, the value of a `let` or the value of an arm is one error, and one `Error` node up to its `}`. `match` is a name anywhere else.
- In a contract, tokens that belong to no clause go into one `Error` node, up to the body, a `->` or the next item.
  A `requires` after an `ensures`, or a `->` after a clause, is one error and is parsed all the same.
- Lists stop at a token that belongs to their parent: a parameter list at `{`, `}` or `;`.

So every token is in the tree whatever the input, and printing the tree gives the text back.

### Not built yet

A form that the designs have and the parser doesn't is one error, `R0060`, at the word or token that starts it, and an
`Error` node over the form. What is around it is parsed as ever. If a file of a program has this error, `rok check` reports
only the errors of syntax, in all of the program's files, and as text says so at the end; `rok fix` changes nothing. Such a
form may define names, and without them others would seem to be missing. `rok fmt` leaves the file alone, as with every
error of syntax.

**Read, not checked.** An `enum`, a `when` and an `if let` have nodes of their own, `Kind::is_unchecked`, and the parser has no error
for them, so `rok fmt` formats them. `Tree::errors` is what the other commands show: `Tree::diagnostics`, the mistakes, and one
`R0060` at the first word of each such form that is in no other. One with a mistake in it, or right behind it, has only the mistake's error, and one
in an `Error` node none. What isn't read yet and stands in such a form is the same one error. `Tree::has_unbuilt` says whether there is any,
also where a mistake hides it.

Not read yet:

- **Items**: `trait`, `impl`, `extern`, `use`, `const`, `type`, `macro`, `property`, `model`, and an item after `pub`,
  `view`, `kernel` or `extern`. One node, from its first word to the end of its block or its `;`, or up to the next item if it
  has neither. An item in a block belongs to the block's node: braces are counted.
- **On a function's first line**: `throws`, `needs` and `where`, up to the next contract or the body; `self`, `&self`
  and `&mut self`.
- **Types**: `T?`, `(T)` as in `(&i64)?`, `dyn T`, `impl T`, `Self`, `secret T`, and `fn (…)`, unless the `fn` begins a
  line. That one always starts an item, since nobody may look past the keyword a piece ends with.
- **Expressions**: `f"…"`, `'a'`, `none`, `self`, `Self`, `for` and `with` with their block, `throw`, `a..b` with
  either end left out, `x?`, `name!(…)`, and closures, which `|` or `||` starts where an expression can. So `|` and `||`
  right after `return` or `break` start a closure and are no longer an "or".

Forms with no new word or token keep the errors they had: type arguments (`Vec<T>`), `x else y`, named
arguments and default values. The step that builds a form takes its case out of the parser's functions named `unbuilt_…`.

A tree keeps its first 10,000 diagnostics about code and its first 10,000 about comments, in the order of where they
start, and `Tree::omitted` counts the rest, so that a wrong file can't leave millions in memory. They are apart so that
a comment never hides an error in the code after it. While a file is parsed there are more. This limit is only about
memory: how many are shown is for the commands ([cli.md](cli.md)), and is less. What they count as left out includes
`omitted`.

## The tree

A parse gives a `Tree` of three flat arrays:

- **tokens**: a kind (one byte) and a span (two `u32`) for each token; trivia is the gap between two
  spans, so the tree is lossless without storing it;
- **nodes**: 16 bytes each, a kind, the range of tokens it covers and the index of the first node of
  its subtree, stored in **postorder**: children before their parent, the root (`File`) last;
- **diagnostics**: a code, a span and a message;
- and whether it has a form that is read and not checked, so that a tree without one is never searched for it.

A node's span is from its first token to its last, so trivia between nodes belongs to the parent.
Children are found by walking back from the node: its last child is the node before it, and each
child's subtree start is the next one back. Nothing points anywhere else, so the tree is a few
flat vectors, has no lifetimes and can be stored or compared as it is.

**Why flat and postorder, not a green/red tree.** A green/red tree (Roslyn, rust-analyzer's rowan)
allocates each node and shares unchanged subtrees between versions of a file. Its sharing pays when
the tree itself is the thing kept across edits. Here the incremental queries of #4 are keyed by
definitions, not nodes: an edit re-lexes and reparses the file (about 42 ns a line, measured in
[bench](../bench/README.md)), each top-level item (`Tree::items`) is cut out by its span, and a
query's input is the item's text or a hash of its tokens. (`Tree::update`, below, parses only the edited items.) Two parses of an unchanged item give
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
  that begins with `fn`, `struct` or `enum`. A text gets a second thread from 64 KiB on, so a piece is about 32 KiB
  or more, but the next such line can make one shorter. Only a block comment runs past the end of a line, so such a
  line starts an item unless it is in one. A keyword elsewhere in a line is never a cut: it may be in a
  line comment or a string. A token added later that can hold a raw line break needs a check of its own.
- **Guess, then check.** Every piece is lexed and parsed at once, as if its cut were good. Its last token
  is the next piece's keyword, seen but not taken, so an open block ends there with the same error. A cut is
  bad only if the piece before it ends in an open comment, or if its parser takes the keyword: 256 levels deep, as an
  error; after `pub`, `view`, `kernel` or `extern` alone on the line before, as part of the item that they began; or in the
  open block of an item such as `impl`, where an `fn` may begin a line. All are known when that piece is done. What the parser drops after an unfinished
  string needs no check: it looks back at one token, and an item starts by taking its keyword.
- **Join.** The caller's thread adds the pieces in order: it copies the arrays and adds an offset to spans
  and indexes, since nothing in them points outside the piece. A piece with a bad cut is parsed again, up to
  the first cut after the comment; if that isn't clean either, to the end of the text. So a byte is read at
  most five times, whatever the text: the search for cuts is one of them.
- **Memory.** Joining copies, so the peak is about twice that of one thread: 1.0 GB against 0.53 for a
  47 MB program on 4 threads (2026-12-21, Apple M3 Max).
- **When the grammar grows.** A rule that takes `fn`, `struct` or `enum` anywhere but at the top level (nested
  functions, attributes, macros) needs a check like those, which set `overran`, and a case in the tests (`trouble`). No rule may look past an item's keyword; `nth` asserts it. None may look back past
  one either: the piece doesn't have what is before it.

## One item again

`Tree::update` makes the tree of a text the tree of the text after an edit, and gives what a full parse gives
(`src/syntax/edit.rs`). It lexes and parses only the items that the edit touches:

- **What changed** is found by comparing the two texts from both ends, so a caller has no range to get wrong.
- **From** the last item before the edit that begins a line, in both texts, and with the same keyword. What is
  before it looks no further than that keyword, so it stays, with the errors at the keyword.
- **To** the first such item behind the edit. What is from there on is the same text, and the lexer and the
  parser start afresh there if they get there between two items: the text between the two places is parsed as
  a piece, and the piece's two checks (no open comment, keyword not taken) say whether they do. If not, it is
  parsed again as a bad cut is: up to the first item after the comment, then to the end of the text.
- **The old tree** says what is an item, by its nodes. A keyword in an `Error` node, such as one 256 levels deep, after
  `pub` or in an `impl` block, isn't one. A step that gives these a node of their own has to tell `starts_item` in `edit.rs`.
- **In place**: the new tokens, nodes and diagnostics replace the old ones, and what is after them is shifted.
  That is the part that grows with the file, but it is a loop over flat arrays. An edit that leaves the number of
  tokens and nodes as it was shifts only the spans, and one that keeps the length nothing.
- A tree that left errors out is parsed whole, since nobody knows where they were.

What the grammar must keep for this is what the pieces need, above. How long it takes is in
[bench](../bench/README.md). `Db::sync` uses it ([query.md](query.md)).

## Tests

- `src/syntax/mod.rs` `tests`: precedence, associativity, struct literals in conditions, `else if`,
  recovery, spans, nesting of 100,000 levels and chains of 100,000 links.
- `src/syntax/mod.rs` `contracts`: clauses, their words as names, each misplaced clause as one error, and the
  examples of [contracts.md](contracts.md). The generated programs of `props` have contracts too.
- `src/syntax/mod.rs` `unbuilt`: every reserved word in every place of a name, every other special word as a name
  everywhere, each form that isn't built yet as one error that hides no other, and a word alone on the line before an item.
- `src/syntax/cases.rs`: the trees of enums, `when` and `if let`; where an arm ends; some 60 forms written as in another language, each one error at
  its place; `R0060` once for each outermost form and never beside a mistake in it. The generated programs with these forms (`src/testgen/cases.rs`) are in
  the tests of pieces and of edits too, and other space between their tokens gives the same tree, if the arms still begin their lines.
- `src/syntax/string.rs` `tests`: each rule and error of strings with its span, and every short literal,
  damaged ones included, against a second reading of the rules that shares no code.
- `src/syntax/mod.rs` `props`, from fixed seeds with no dependency: generated programs in the subset
  parse without an error and print back byte for byte; random pieces of the language, random bytes
  (decoded as UTF-8 first, invalid sequences replaced) and damaged programs print back byte for byte, keep the tree's shape and never panic.
  The lexer gives what `scan` gives byte by byte, on the same texts and at every edge of a 64-byte block.
- Pieces, `src/syntax/pieces.rs` `tests` and `props`: cuts forced at every byte of a text and at random ones, in
  comments and tokens too, give the tree of one piece, for up to 16 pieces of generated and damaged programs,
  random pieces and random bytes. `cargo test --release a_million -- --ignored` runs 1.2 million cases, 820,000 of them with pieces to join.
- Edits, `src/syntax/edit.rs` `tests` and `props`: after each of several edits in a row, at random places and near
  items' keywords, and at every byte of a short text, the tree is the one of a full parse, tokens, nodes and errors.
  Typing a program and deleting it again checks every prefix. The same `a_million` command runs a million edits.
- Work, counted in bytes read and not in time: `the_work_grows_with_the_text`, in the lexer and in the pieces,
  on open comments, 100,000 open brackets, one huge item and the like, and `an_edit_reads_only_the_items_it_touches`.
