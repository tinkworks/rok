# rok: syntax of the milestone-1 subset

The lexer and parser in `src/syntax/` read the subset that [design.md](design.md) lists for the first
milestone: `i64`, `u64` and `bool`, `let` and `let mut`, functions and recursion, `if`, `while` and
`loop`, structs passed by value, fixed arrays and slices, `&` and `&mut` parameters. `print_i64` and
`alloc_array` are ordinary calls to names the resolver knows, and `f64` literals lex already, for
`nbody`. Types such as `i64` are names too: the parser doesn't tell them from a struct's name.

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
keyword       = break continue else false fn if let loop mut return struct true while
punctuation   = ( ) { } [ ] , ; : . -> = == != < <= > >= << >> <<= >>= + - * / % += -= *= /= %=
                & && &= | || |= ^ ^= !
```

Operators are read greedily: `a<<=b` is `a`, `<<=`, `b`. Any other character, a non-ASCII one
included, is an error token of one character.

How the lexer is fast, in [bench](../bench/README.md): it first classifies 64 bytes at a time with the
CPU's vector instructions (NEON, AVX2 or SSE2, in `lexer/simd.rs`; a scalar loop elsewhere): which bytes
are in a word, whitespace, punctuation that is always one byte, or newlines. A token starts at the first
byte of a word and at every other byte that is not whitespace, and ends at the word's last byte or that
byte, so a mask of starts and one of ends give every span, taken bit by bit, so that no token waits on
the one before it and whitespace costs nothing. The few other bytes of a block are looked at one by one,
to join two-byte punctuation such as `==` and drop line comments. Each token's kind then comes from its
first eight bytes without a branch: a table of the first two bytes for punctuation and a perfect hash
for keywords. A block with a block comment, a shift, a float or an error is read byte by byte instead.

## Grammar

`?` is optional, `*` is any number, `( )` groups. A comma-separated list may end with a comma.

```text
file       = item*
item       = fn | struct
fn         = 'fn' ident '(' (param (',' param)* ','?)? ')' ('->' type)? block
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
atom       = int | float | 'true' | 'false'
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
cond       = expr, without a struct literal outside parentheses: `if x {` opens the body
```

Left-associative operators chain in a loop, not by recursion, and so does `else if`: a long chain
can't overflow the stack. Nesting is limited to 256 levels of expressions, types and blocks together;
past that the next token is an error, not a crash.

## Errors

The parser never stops. At an error it records a diagnostic and goes on:

- A missing token (`;`, `)`, a name) is reported and not invented: the tree has no node for it.
- A token that can't start what is expected goes into an `Error` node. Between items, everything up
  to the next `fn` or `struct` is one `Error` node.
- A block that is still open at `fn`, `struct` or the end of the file ends there, with one error.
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
the same subtree, its offsets shifted by the text before it, so the query layer can compare them and skip what didn't change, without the tree
sharing memory. What that needs from the tree is cheap to build, compact and deterministic:

- **Postorder** lets an operator wrap the operand already parsed (`a` then `+ b`) by pushing one
  node, with no moving or patching; a preorder array would have to insert before the operand.
- **`NodeId`** is an index, stable for a parse and the same for the same text. Ids shift when the
  text before them changes, so a query that must survive an edit keys on the item (its name and
  span), not on a `NodeId`.
- **Spans** are byte offsets into the file, from token offsets, so a diagnostic or a definition's
  position is two loads.

If profiles later show that a reparse of the whole file dominates an edit, an item can be reparsed
alone: items are independent, and the lexer can start at any item's first byte.

## Tests

- `src/syntax/mod.rs` `tests`: precedence, associativity, struct literals in conditions, `else if`,
  recovery, spans, nesting of 100,000 levels and chains of 100,000 links.
- `src/syntax/mod.rs` `props`, from fixed seeds with no dependency: generated programs in the subset
  parse without an error and print back byte for byte; random pieces of the language, random bytes
  (decoded as UTF-8 first, invalid sequences replaced) and damaged programs print back byte for byte, keep the tree's shape and never panic.
