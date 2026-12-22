# rok: error codes

<!-- Made by src/explain/reference.rs: don't edit. tests/reference.rs says how to make it again. -->

A code keeps its meaning for ever.

## Syntax

| Code | What is wrong |
|---|---|
| [R0001](../errors/R0001.md) | a file isn't UTF-8 text |
| [R0003](../errors/R0003.md) | a character that no token has |
| [R0004](../errors/R0004.md) | an invisible character changes the direction of text |
| [R0005](../errors/R0005.md) | a block comment isn't closed |
| [R0010](../errors/R0010.md) | a string isn't closed on its line |
| [R0011](../errors/R0011.md) | a string with something before its quote |
| [R0012](../errors/R0012.md) | a `\` with something after it that is no escape |
| [R0013](../errors/R0013.md) | an escape by number isn't written as rok reads it |
| [R0014](../errors/R0014.md) | an escape's number is no character it can stand for |
| [R0015](../errors/R0015.md) | a character literal doesn't hold one character |
| [R0016](../errors/R0016.md) | something in an f-string that can't be there |
| [R0020](../errors/R0020.md) | something between items that isn't one |
| [R0021](../errors/R0021.md) | a name is missing |
| [R0022](../errors/R0022.md) | a type is missing |
| [R0023](../errors/R0023.md) | something in a block that starts no statement |
| [R0024](../errors/R0024.md) | an expression is missing |
| [R0025](../errors/R0025.md) | something in a list that can't be in it |
| [R0026](../errors/R0026.md) | a reserved word is used as a name |
| [R0030](../errors/R0030.md) | a statement doesn't end with `;` |
| [R0031](../errors/R0031.md) | no `,` between two elements of a list |
| [R0032](../errors/R0032.md) | no `:` between a name and its type |
| [R0033](../errors/R0033.md) | a list or a block doesn't start with its bracket |
| [R0034](../errors/R0034.md) | a bracket isn't closed |
| [R0040](../errors/R0040.md) | a struct literal in a condition without parentheses |
| [R0041](../errors/R0041.md) | code is nested more than 256 levels deep |
| [R0042](../errors/R0042.md) | an arm of a `when` isn't written as rok reads it |
| [R0043](../errors/R0043.md) | `match`, which rok writes `when` |
| [R0044](../errors/R0044.md) | an `if let` that doesn't give one value one name |
| [R0050](../errors/R0050.md) | a `requires` or `ensures` that isn't between a function's signature and its body |
| [R0051](../errors/R0051.md) | the return type, `requires` and `ensures` are in another order |
| [R0052](../errors/R0052.md) | something in a contract that belongs to no clause |
| [R0060](../errors/R0060.md) | a part of rok that isn't built yet |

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
| [R0220](../errors/R0220.md) | a value is computed and nothing uses it |
| [R0221](../errors/R0221.md) | `_` is used as a name |
| [R0222](../errors/R0222.md) | the type has no such method |
| [R0223](../errors/R0223.md) | nothing reads a variable or a parameter |
| [R0224](../errors/R0224.md) | `.copy()` of something that can't be copied |

## Values and references

| Code | What is wrong |
|---|---|
| [R0301](../errors/R0301.md) | a variable that isn't `mut` is changed |
| [R0302](../errors/R0302.md) | something is changed through a `&` reference |
| [R0303](../errors/R0303.md) | a variable is used before it has a value |
| [R0304](../errors/R0304.md) | a value is used after it was moved |
| [R0305](../errors/R0305.md) | a value is moved out of a place that must keep one |
| [R0306](../errors/R0306.md) | something is used while a reference to it is still needed |
| [R0307](../errors/R0307.md) | a reference is used after what it refers to is gone |
| [R0308](../errors/R0308.md) | a function returns a reference to something of its own |
| [R0309](../errors/R0309.md) | a function uses too many references at once to be checked |

## The compiler

| Code | What is wrong |
|---|---|
| [R0901](../errors/R0901.md) | a mistake in the compiler, not in the program |

## Projects

| Code | What is wrong |
|---|---|
| [R1101](../errors/R1101.md) | `rok.toml` isn't written as rok reads it |
| [R1102](../errors/R1102.md) | `rok.toml` has no such key |
| [R1103](../errors/R1103.md) | a key or an entry is given twice |
| [R1104](../errors/R1104.md) | a value that its key can't have |
| [R1105](../errors/R1105.md) | `optimize` names no folder with code |
| [R1106](../errors/R1106.md) | a folder's name can't be written in a `use` |
| [R1107](../errors/R1107.md) | names differ only in upper and lower case |
| [R1108](../errors/R1108.md) | two programs have one name |
| [R1109](../errors/R1109.md) | a folder with code in `src/bin` |
| [R1110](../errors/R1110.md) | a project has no folder `src` |
