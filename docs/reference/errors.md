# rok: error codes

<!-- Made by src/explain/reference.rs: don't edit. tests/reference.rs says how to make it again. -->

A code keeps its meaning for ever.

## Syntax

| Code | What is wrong |
|---|---|
| [R0001](../errors/R0001.md) | a character that rok has no use for |
| [R0002](../errors/R0002.md) | a block comment isn't closed |
| [R0003](../errors/R0003.md) | a string has no closing quote |
| [R0004](../errors/R0004.md) | an escape in a string is wrong |
| [R0005](../errors/R0005.md) | a name touches the start of a string |
| [R0006](../errors/R0006.md) | an invisible character changes the direction of text |
| [R0020](../errors/R0020.md) | code is nested too deeply |
| [R0021](../errors/R0021.md) | only `fn` and `struct` can be at the top of a file |
| [R0022](../errors/R0022.md) | a `;` is missing |
| [R0023](../errors/R0023.md) | a bracket isn't closed |
| [R0024](../errors/R0024.md) | a `,` is missing in a list |
| [R0025](../errors/R0025.md) | a `:` is missing between a name and its type |
| [R0026](../errors/R0026.md) | a `{` is missing |
| [R0027](../errors/R0027.md) | a name is missing |
| [R0028](../errors/R0028.md) | a type is missing |
| [R0029](../errors/R0029.md) | an expression is missing |
| [R0030](../errors/R0030.md) | a statement can't start like this |
| [R0031](../errors/R0031.md) | a function has no parameter list |

## Names

| Code | What is wrong |
|---|---|
| [R0101](../errors/R0101.md) | no variable or function has this name |
| [R0102](../errors/R0102.md) | no type has this name |
| [R0103](../errors/R0103.md) | two definitions have one name |
| [R0104](../errors/R0104.md) | a variable is used before its `let` |
| [R0105](../errors/R0105.md) | the type has no such field |
| [R0106](../errors/R0106.md) | a parameter or field is named twice |

## Types

| Code | What is wrong |
|---|---|
| [R0201](../errors/R0201.md) | a value has another type than its place needs |
| [R0202](../errors/R0202.md) | a function's body ends without the value it returns |
| [R0203](../errors/R0203.md) | an operator doesn't take a value of this type |
| [R0204](../errors/R0204.md) | a call has too many or too few arguments |
| [R0205](../errors/R0205.md) | something that isn't a function is called |
| [R0206](../errors/R0206.md) | a function is used without calling it |
| [R0207](../errors/R0207.md) | only arrays and slices can be indexed |
| [R0208](../errors/R0208.md) | only a reference can be dereferenced |
| [R0209](../errors/R0209.md) | an integer literal doesn't fit its type |
| [R0210](../errors/R0210.md) | a number isn't written as rok reads it |
| [R0211](../errors/R0211.md) | nothing says what type this has |
| [R0212](../errors/R0212.md) | a struct contains itself |
| [R0213](../errors/R0213.md) | a type can't be used in this place |
| [R0214](../errors/R0214.md) | an array's length isn't an integer literal |
| [R0215](../errors/R0215.md) | a struct literal leaves out a field |
| [R0216](../errors/R0216.md) | only a variable, or a part of one, can be assigned to |
| [R0217](../errors/R0217.md) | `break` or `continue` outside a loop's body |
| [R0218](../errors/R0218.md) | only `loop` gives the value of a `break` |
| [R0219](../errors/R0219.md) | `main` takes no parameters, and returns nothing or an `i64` |

## The compiler

| Code | What is wrong |
|---|---|
| [R0901](../errors/R0901.md) | a mistake in the compiler, not in the program |
