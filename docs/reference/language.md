# rok: language reference

<!-- Made by src/explain/reference.rs: don't edit. tests/reference.rs says how to make it again. -->

The first subset of rok. [llms.txt](../../llms.txt) has the rules in prose, and [errors.md](errors.md) the errors.
A word, a token or a string that the grammar below doesn't use is there for a later version: it is an error now, mostly
[R0026](../errors/R0026.md) or [R0060](../errors/R0060.md). So is what the grammar marks as read and not checked.

## Keywords

`break` `const` `continue` `dyn` `else` `enum` `extern` `false` `fn` `for` `if` `impl` `in` `let` `loop` `move` `mut` `none` `pub` `return` `Self` `self` `struct` `throw` `throws` `trait` `true` `type` `use` `when` `where` `while` `with`

## Punctuation

```text
! % & ( ) * + , - . / : ; < = > ? [ ] ^ { | } != %= && &= *= += -= -> .. /= << <= == >= >> ^= |= || <<= >>=
```

## Operators

Those that bind tightest first. Calls, `[]` and `.` bind tighter than all of them.

1. before a value: `!` `&` `*` `-`
2. `%` `*` `/`
3. `+` `-`
4. `<<` `>>`
5. `&`
6. `^`
7. `|`
8. `!=` `<` `<=` `==` `>` `>=`
9. `&&`
10. `||`
11. `%=` `&=` `*=` `+=` `-=` `/=` `<<=` `=` `>>=` `^=` `|=`, grouped from the right

## Built-in types

- `i64`: an integer from -2^63 to 2^63 - 1
- `u64`: an integer from 0 to 2^64 - 1
- `bool`: `true` or `false`

## Built-in functions

- `x.len()`: the length of an array or a slice, an `i64`
- `x.copy()`: a copy of a number, a `bool`, an array or a struct, not of a slice
- `print("text")`: writes a string literal and a line break
- `print_i64(x)`: writes an `i64` and a line break
- `debug(x)`: writes an integer, a `bool` or a string and its place to the error output; not for release builds
- `alloc_array(n)`: makes a `&mut [T]` of `n` elements, each 0 or `false`; `T` comes from the `let`'s type, else `i64`
- `i64(x)`: converts a `u64`; the program stops if it doesn't fit
- `u64(x)`: converts an `i64`; the program stops if it doesn't fit

## Tokens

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

## Grammar

`?` is optional, `*` is any number, `( )` groups.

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
