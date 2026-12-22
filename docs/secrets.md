# rok: secrets and logging

A `secret` type whose values can't decide a branch, choose an address or be shown (#60), and logging that hides every value
that isn't marked public (#65). A design: nothing of it is built. Each rule is marked **owner** (decided, in
[design.md](design.md), goals 17 and 18), **ours** (chosen here; can still change), **open** (a question at the end; the text
follows our recommendation) or **refusal** (an error now that can be allowed later without breaking a program).

```rok
struct Session { user: i64, key: secret [u8; 32] }

fn check(s: &Session, message: &[u8], tag: &[u8; 32]) -> bool needs Log {
    let right = hmac(&s.key, message);                       // a `secret [u8; 32]`: it was made with the key
    let same = right == *tag;                                // a `secret bool`, in the same time whatever they hold
    let ok = reveal(same, "the sender learns this anyway");  // a `bool`
    if !ok { Log.warning(f"wrong tag from user {s.user}, {public(message.len())} bytes"); }
    ok                                                       // wrong tag from user <hidden>, 52 bytes
}
```

There are three kinds of value, and only one of them needs a mark that the compiler follows:

| | Calculate with it | Log it | `debug(…)` |
|---|---|---|---|
| **public**: a type that says so, or `public(x)` in the line | anything | shown | shown |
| **ordinary**: everything else | anything | `<hidden>` | shown |
| **`secret`** | only what takes the same time for every value | doesn't compile | `secret` |

## Secrets: the rules

### The type

1. **`secret` stands before a number, a `bool`, or an array or slice of these** (*ours*): `secret u64`, `secret [u8; 32]`, `&secret [u8]`.
   The mark belongs to the numbers inside: `secret [u8; 32]` and `[secret u8; 32]` are one type, and `rok fmt` writes the first. How many
   there are is public, and so is where they lie.
2. **A struct or a case holds a secret by having a field that is one.** The other fields are ordinary, so `s.user` above can be compared and
   logged. A `Vec<secret u8>` is an ordinary list of secret bytes, with a public length. `(secret u64)?` is allowed: whether it is there is public.
3. *Refusal:* `secret` before a struct, an enum, a `T?`, a reference, a float or a text. A secret case or a secret address couldn't be used without
   a branch or a load that shows it. Floats take longer for some values. A password is a `Vec<secret u8>`.
4. **An ordinary value is taken where a secret is wanted** (*ours*), since nothing is lost: `let mut all: secret u64 = 0;`. So is a `&[u8]` as a
   `&secret [u8]`, but never a `&mut`: through it secrets would be written into ordinary memory. The other way round is an error (`R0701`).
5. **A key isn't written in the program** (*owner:* not in a literal, nor in a compile-time function). The compiler can't know which number is a
   key, so (*ours*): a text, or an array literal of 8 elements or more, where a secret is wanted is `R0706`, except `[0; 32]` and under `rok
   test`. A `const` has no secret in its type, and the compiler's interpreter refuses to make one. So none gets into the shared cache.

### What may be done with one

6. **What is made from a secret is secret:** `k ^ 1`, `a == b`, `u32.wrap(k)`. A `let` takes that type by itself. Signatures and fields say it.
7. **Allowed is what takes the same time for every value;** all else is an error at that operation:

   | Allowed | Refused, and the fix |
   |---|---|
   | `+%` `-%` `*%`, `&` `\|` `^` `!` | `+` `-` `*`: they stop on overflow in a dev build, which is a branch → `+%` |
   | `<<` `>>` and rotating by an ordinary count | by a secret count (*refusal*) |
   | `==` `!=` `<` and the rest; whole arrays with `==`; each gives a `secret bool` | `&&` `\|\|` → `&` `\|` on `bool`s |
   | `choose(c, a, b)`: both are worked out, and `c` picks one | `if` `while` `when`, `else` on it, `assert!`, `requires` → `choose` |
   | widening; `u32.wrap(x)`, `u8.clamp(x)` | `/` `%`; `u32(x)`, which may stop |
   | `table.look_up(i)`: reads every element | `table[i]`, a length, a size to allocate → `look_up` |

   A secret count is refused although arm64 allows it: Intel's list will say that a count of 0 may take another time
   ([specification](https://cdrdv2-public.intel.com/932747/spec-user-doitm-sup-doitm-x86-intel1-932747-0001-20261112.pdf), 3.1.3).
8. **So no value has to be followed around.** No branch depends on a secret, so what a program does, which memory it touches and what it writes to
   ordinary variables don't either. That needs one look at the types of each operation: a definition is still checked by itself.
9. **Generic code** may move, store and `.copy()` a `secret u64`, for that needs only `Copy`. It has no `Equal`, `Ordered`, `Key`, `Number` or `Show`:
   their functions give an ordinary `bool`, stop on overflow, or show it (*ours*).

### Making one public

10. **`reveal(x, "why")`** gives the ordinary value (*owner:* one named, searchable function; the text is *open 1*). It costs nothing: it is the same
    bits. `reveal(&bytes, "…")` gives a `&[u8]`. The text has to be a literal, and isn't in the program.
    Nothing else does it: not `wrap`, not a field, not an `extern` function, which can't have a secret parameter outside the library.
11. `rok check --reveals` lists every place with its reason, libraries included, and `rok mcp` has the same (*ours*). A review reads that list.
    `rok fix` never adds one. `rok check` tells which are new against a Git revision, so CI can ask a person.

### Copies, and what stays behind

12. **A single secret number is copied like any other. An array or a struct that holds a secret is moved,** also below 64 bytes, or copied on purpose
    with `.copy()` (*ours; narrows the owner's rule on copies, for the reason that types with a drop have:* something is done when it ends).
13. **What held a secret is overwritten when it ends:**

    | Where | Who, and when |
    |---|---|
    | a variable or a value in the frame | the function, before it returns: everything in its frame that held one |
    | registers x0 to x17, or their like on x86_64, and the flags | the function, before it returns, but for its result |
    | registers that calls keep, such as x19 to x28 | **no secret is ever there.** Any function called below would save it in its own frame, unknowing (seen in `quick`, below) |
    | the heap | `free`, and a list that moves as it grows (memory design, #111) |
    | a program that stops | `rok.rt.panic` clears x0 to x17 before `brk`: a crash report prints registers |

    Not covered: what the system copies by itself, that is swap, a core dump, and on Linux the frame of a signal; and an ordinary value
    before it was made secret. `Random.fill_secret(&mut key)` and `In.read_secret()` make them secret from the start.

## What each stage guarantees

"The same time" means that the instructions run, their order and the addresses used are the same for every secret, and that no instruction is used
whose maker allows its time to depend on the numbers. **It doesn't mean** protection from what a processor does after it guessed a branch wrong,
nor from measuring power or clock speed. Jasmin has types against the first ([docs](https://jasmin-lang.readthedocs.io/en/latest/tools/sct.html)); that can come later, for #61's code.

- **Syntax.** `type = 'secret' type | …`. **`secret` isn't reserved:** it is special only where a type begins and another type follows, so a variable
  may still have that name. `choose`, `reveal` and `public` are built-in functions, which a variable may hide and a function may not.
- **Types.** One bit of `Marks`, which each type has already, on the number. "Holds a secret" of a struct is worked out from its fields and kept
  with its signature, as "owns memory" is (#111). A type's marks are part of its identity, so they join a signature's hash: `u64` made `secret u64` checks the
  callers again; a new `reveal` in a body doesn't. The reason isn't in the MIR, so editing it makes no code again.
- **Borrow checking.** Only rule 12. Tasks (#57): a secret may be moved into one, like any value.
- **MIR: two new operations.** `%0 = choose c, x, y`, and `%0 = reveal x`. A `coerce` hides. `eq`, `lt` and the like give a marked `bool` if an operand is
  marked, which closes the gap that mir.md names; the text form writes `secret`. **`validate` refuses a mark** on what `if` and `break … unless` ask, in
  `bounds` and in the index of a place, in every `checked_` form, `div`, `rem` and the count of a shift, in `print`, and where the place's type has none.
- **Wiping needs no operation:** `dead _1` of a type that holds a secret means it. So no pass can take a wipe for a useless store and remove it,
  which is what happens to `memset` in C.
- **An optimizer** may do whatever leaves a body that `validate` accepts, and it is run after each pass on bodies with marks. It can't make a mask into a
  branch: an `if` on a marked value isn't valid. Compilers without the mark do this:
  [a study of 44,604 programs](https://arxiv.org/abs/2410.13489) found secret-dependent operations that the compiler had put into well-kept libraries,
  and LLVM is getting [a `choose` of its own](https://blog.trailofbits.com/2025/12/02/introducing-constant-time-support-for-llvm-to-protect-cryptographic-code/).
- **Code.** A back end holds a list, for each architecture, of instructions that may touch a marked value, and may use no other on one.

### The instructions, and the processor's mode

| | arm64 | x86_64 |
|---|---|---|
| Allowed | what [Arm's list for DIT](https://kib.kiev.ua/x86docs/ARM/XML/2026-09/SysReg_xml_A_profile_2026-03_96-2026-03_rel/xhtml/AArch64-dit.html) has and `quick` uses: `add`, `sub`, `and`, `orr`, `eor`, `madd`, `umulh`, shifts, `extr`, `csel`, `csinc`, `ccmp`, `clz`, `rev`, loads and stores, AES, SHA | what [Intel's list](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/resources/data-operand-independent-timing-instructions.html) has: `add`, `adc`, `mul`, `mulx`, `cmov`, `setcc`, shifts, `mov`, AES |
| Never | `udiv`, `sdiv`; branches | `div`, `idiv`, `popcnt`, `bsf`, `lzcnt`, `tzcnt`, `pdep`; `rep stos`, which leaves the list |
| The promise holds | only while the bit `DIT` is set, which a program may do itself | on Ice Lake, Gracemont and later only while the kernel has set `DOITM`; on older ones [always](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/best-practices/data-operand-independent-timing-isa-guidance.html) |

- **Every thread of a program that calculates with secrets runs with the mode on, from its first instruction** (*ours*). An artifact says whether it has
  such code; the linker then uses the start function that sets it. Turning it on and off around each function took 26 ns, and leaving it on cost nothing we
  could measure (below). Go has [a function that does it for a block](https://go.googlesource.com/go/+/HEAD/src/crypto/subtle/dit.go), which one can forget.
- **macOS:** `timingsafe_enable_if_supported()`, [Apple's own call](https://developer.apple.com/documentation/xcode/writing-arm64-code-for-apple-platforms) since macOS 15.2; before
  that the sysctl `hw.optional.arm.FEAT_DIT`, `msr dit, #1` and the barrier `sb`. **arm64 Linux:** the same `msr`, if `HWCAP_DIT` is there.
  **A library in someone else's program** sets it at each exported function that leads to secrets, and puts it back.
- **Intel:** a program can't set the mode today. [A patch for Linux](https://lkml.indiana.edu/2301.3/01400.html) would have set it for everyone (2023); we
  didn't find that it was accepted. A specification of November 2026 has
  `SETDOITM` for programs, which does nothing where it isn't supported, so the start function can always run it. It is for products still being designed and may
  change. Until then `rok check --reveals` says for x86_64 that this part isn't promised. We haven't looked at AMD.
- **Apple's M1 and M2 have a prefetcher that follows what looks like an address in memory,** a secret too. On the M3 the DIT bit turns it off, and
  on M1 and M2 [it doesn't](https://gofetch.fail/). rok can't mend that; #61 has to choose algorithms with it in mind and say so.

### `quick`, today and later

We gave `quick` small functions in MIR and one ChaCha20 block, linked them, and ran them in the emulator of `tests/`, extended to follow which bytes come from
the arguments (2026-12-22, 03:58 to 04:12 UTC). The ChaCha20 result agreed with the numbers of RFC 8439, 2.3.2.

| In the MIR | What `quick` makes of it |
|---|---|
| `wrapping_add`, `wrapping_mul`, `xor`, `and`, `wrapping_shl` by a secret, `clamping_convert` | no branch, no address: fine as it is |
| a ChaCha20 block, 4,637 instructions | none either. **64 bytes of the frame and 4 registers still held secrets afterwards** |
| a secret variable that lives through a call | it goes to x19 or x20, and **the function called saves them in its own frame: 16 bytes left there** |
| `checked_add`, `checked_mul`, `checked_shl` | one branch each |
| `wrapping_div` | a branch for zero, and `udiv` |
| `if`, `bounds` and an index, `print_i64` | found: branch; branch and address; branch, division and output |

- **Today** `quick` makes such code by nature: it does one operation at a time and never turns arithmetic into a branch. But nothing holds it to that,
  it leaves secrets behind, no mark reaches it from the language, the mode isn't set, and there is no x86_64.
- **Cheap to add:** the list of instructions, slots instead of x19 to x28, and wiping, which it does for what it knows held a mark.
- **Cranelift promises nothing:** its `select` may become a branch, and [a request for marks](https://github.com/bytecodealliance/wasmtime/issues/5617) has been
  open since January 2023. So **a function with a secret in it is compiled by `quick` in release builds too** (*ours*), until rok's own optimizer passes the same
  tests. Both follow the C convention, so they mix. It is slower; the heavy arithmetic is to come from proven code (#61).

### Testing the finished machine code

1. **Marks in the emulator** (`tests/emulator`). Each register and byte carries a bit. A test names a function and which arguments are secret; the run
   fails at the instruction that branches on, addresses by, divides or writes out a marked value. The idea is [ctgrind](https://github.com/agl/ctgrind)'s. It
   shares nothing with the compiler, needs no Mac, and took about 80 more lines in the emulator to try. Since no branch depends on a secret, one run for each public path is enough.
2. **Planted leaks.** The leaks in the last three rows of the table above stay as tests in which it has to find each one:
   a check that finds nothing proves nothing by itself.
3. **What is left.** After the return: no marked bit in a register, the flags, the stack below or a freed block, except in the result.
4. **Generated programs** of allowed operations, from the MIR's generator, go through 1 and 3 and must agree with the interpreter.
5. **A clock,** nightly and never as a gate: fixed against random secrets on real processors, as [dudect](https://github.com/oreparaz/dudect) does. It finds what the lists don't say.
   For x86_64, until there is an emulator, CI can run 1 under Valgrind on Linux.

## Logging: the rules

### The call

1. **`Log.info(f"order {order.id} placed for {order.total}")`** (*form ours, after #113; capability owner*). It takes one text or `f"…"`, gives nothing, can't fail, and needs `Log`.
   Four levels (*ours*): `error`, `warning`, `info`, `detail`. None is called `debug`, for `debug(x)` exists and is something else.
2. **The fixed text is shown, and every value hidden** (*owner*), numbers and `bool`s too, unless one of these holds:
   - **its type is public:** `impl Public for OrderId {}`. `Public` is a trait without functions, for a type of your own project. So finding it is one look in a table, as
     for any trait. A type that holds a secret can't have it (`R0708`). For a struct it means all of its fields. No built-in type has it;
   - **the line says so** (*open 2*): `{public(order.total)}`.
3. **A text made from values is an ordinary text, so it is hidden:** `let who = f"{first} {last}"; Log.info(f"hello {who}")`. Hiding is what happens to
   anything unmarked, so nobody has to follow which text was made from what. *This replaces the marks that the memory design (#112) assumes for private texts.*
4. **A `secret` in a log line doesn't compile** (*owner*; `R0707`), nor inside `public(…)` or `coded(…)`, nor a struct that holds one. Nor may it be in any other
   `f"…"`, or in `print`, since it has no `Show`.
5. **`{coded(user.email)}` shows `<hidden 5f0c91d2e8a4>`:** the same for equal values during one run, so two lines can be matched (*owner:* it can; that it has to be asked for is
   *open 3*). It is SipHash-2-4 of the text it would have been, with a key drawn at random when the program first needs it, never written anywhere. 48 bits are shown: among a
   million different values, two share a code about once in 560 runs. **It says that two values are equal,** so `coded(user.is_admin)` tells much: for a `bool` it is an error.
6. **A line that is off does nothing, and can't be noticed** (*ours*). So what is in its braces may only be worked out and looked at: a call there needs an empty `needs`, no `fails` and no
   `&mut` (`R0709`), which its signature says. Whatever would stop the program stops it only if the line is on.

### Where it goes, for people and machines

7. **The error output,** one line each (*ours*). `info` and above unless `ROK_LOG` says otherwise when the program starts: `ROK_LOG=detail`, or `ROK_LOG=warning,net=detail` for one
   module. The program can say it too: `Log.level(…)`. In a test, `Log.text()` is what was logged, and nothing is printed unless the test fails.
8. **One line has both forms,** and `ROK_LOG_FORMAT=json` picks the second. In a terminal it is text by default, else too: nothing changes by itself when a pipe is added.

   ```text
   12:04:31.207 info  orders.place  order 1042 placed for <hidden>
   {"format":1,"time":"2026-12-22T12:04:31.207Z","level":"info","in":"orders.place","node":57,"task":3,"text":"order {id} placed for {total}","values":{"id":1042,"total":null},"hidden":["total"]}
   ```

   `text` is the same for every such line, so a tool can count and group them without cutting text apart. A value's name is the last name in its expression,
   else its position; two of one name get `_2`. Fields besides the text, `Log.info("saved", order: id)`, can come later (*refusal*).
9. **A line is written whole or not at all,** by one `write`, up to 64 KiB, and cut with a note beyond. Control characters in values are written as `\n`, `\x1b`, so a value can't
   fake a line. If the output is full or gone, lines are counted and dropped, and the count is logged when it works again: logging never stops a program.
10. **What is hidden never leaves the function.** The compiler knows it from the types, so there is no code that turns the value into text. A hidden value costs nothing.

### What it costs when off

A line is an ordinary `if` in the MIR: a new operation reads the level, then come a comparison and a branch, and the rest stands out of the way. We expect four
instructions with the capability's record (two loads, comparison, branch). With one load it was as fast as an empty turn of a loop, below. For that, the record's word for `Log` is always the
address of its value, never 0. The text's parts are in the program's data once. No line's text is made before the level is known.

## Who else shows values

One function in the compiler decides, `shown(type, to whom)`, and everything below calls it. The answer is worked out from the type table that the debugger needs anyway (#14).

| | Public | Ordinary | `secret` |
|---|---|---|---|
| A log line | shown | `<hidden>` | doesn't compile |
| `debug(x)`, which a release build refuses (owner) | shown | shown | `secret`, also inside a struct (owner) |
| `print`, files, the network | shown | shown | doesn't compile |
| A stopped program, a crash report | **no values at all,** only what went wrong, and where. `assert!` prints its condition's text, not its values | | |
| `rok test`: a failed property's inputs, `rok-failures/` | shown | shown: the test made them | shown, for the same reason |
| The debugger in an editor, on a dev build | shown | shown (*open 4*) | `secret, 32 bytes` |
| The debugger for an agent, through MCP | shown | `<hidden>`, unless a person started it with `--show-values` (*open 4*) | `secret, 32 bytes` |
| `rok top`, monitoring | names, counts and times; never a value ([monitor.md](monitor.md)) | | |

- **Hidden values during development** (*open 5*): `rok run --show-values` shows them in the log lines of a dev build, in brackets: `<54.20>`. A release build has no code for it.
- **MCP tools** give what the command of the same name prints, by the same rules. A program's own output is passed on as it is. `--show-values` isn't in any tool's
  schema: the tool answers that a person has to use it, so an agent can't do it by itself.
- Memory and registers, read raw in the debugger, can hold anything. For an agent these requests are refused; in an editor, a range known to hold a secret shows `??`.
- The debugger can't write a secret into a variable's place either, nor evaluate `reveal`.

## Errors

A group of its own, R07: cases have R04, capabilities R05 and another design R06.

| Code | Says | Fix |
|---|---|---|
| `R0701` | a secret where an ordinary value is wanted | none; names `reveal`, and says what it means |
| `R0702` | a secret decides a branch | `choose`, or `&` for `&&` |
| `R0703` | a secret is an index, a length or a size | `look_up` |
| `R0704` | an operation whose time depends on its values, or that may stop | `+%` for `+`; else what to do instead |
| `R0705` | `secret` before a type that can't have it | the fields to mark |
| `R0706` | a secret written in the program, or made while compiling | `Random.fill_secret`, or read it |
| `R0707` | a secret in a text, a log line or `print` | leaves the value out |
| `R0708` | `Public` for a type that holds a secret, or that isn't yours | |
| `R0709` | something in a log line that does more than give a value | a `let` before the line |
| `R0710` | `reveal` without a reason, or of what isn't secret | removes it |

`rok fix` can add `public(…)` to a line only if asked for by code and place, `rok fix R0711 orders.rok:12`. That one is a hint and no error, and applying all fixes leaves it out (#65).
The language server shows a value's kind on hovering, and offers `public(…)` and `coded(…)` in a line as actions that a person picks.

## What it costs

`clang -O2 -march=armv8.5-a -o /tmp/secret bench/rules/secret.c && /tmp/secret`, Apple M3 Max, macOS 26.6.2, 2026-12-22 04:06 UTC, clang 21, 1-minute load 12 to 13, other builds running.
The medians of 25, over three runs:

| What | ns |
|---|---|
| Turn DIT on, with its barrier, and off; the same by Apple's functions | 25.9; 32.6 to 32.7 |
| Add 4,096 numbers, DIT off, and on | 273 to 277; 277 |
| Multiply 4,096 in a chain | 3,424 to 3,593; 3,424 |
| Follow a pointer through 32 MiB | 103 to 110; 107 to 113 |
| Read behind a list of pointers, which that prefetcher should help | 1.8 to 2.3; 1.8 to 2.0 |
| Wipe 64 bytes; 1,024 bytes | 0.55 to 0.56; 9.2 |
| Clear 17 registers and the flags | 0.69 |
| A log line that is off; an empty turn of the loop | 0.28; 0.27 to 0.28 |
| The code of a hidden number | 15.0 to 15.1 |

- **Whoever uses no `secret` pays nothing** while running: no wiping, no mode. A small function with secrets pays about 1.3 ns a call to leave nothing behind.
- **Not measured:** the mode on other processors, or in whole programs; a line that is on; anything on Linux.
- **Compile time, not measured:** one test of a byte for each operand, which is loaded already, and `validate` in release builds for bodies with marks only. The limit we propose:
  checking and `quick` stay within 1% on the 100,000-line program, which has no secrets, measured with steps 1 and 4.

## The order to build it in

Small pull requests, each useful by itself. 1, 2, 3 and 8 can start at once and don't meet.

| | What | Files | Waits for |
|---|---|---|---|
| 1 | Marks in the emulator, with the planted leaks, on today's `quick` | `tests/emulator`, a new `tests/secret.rs` | |
| 2 | Parse and format `secret T` | `src/syntax`, `src/fmt.rs`, docs/syntax.md | |
| 3 | MIR: marked results, `choose`, `reveal`, `validate`'s refusals, text form, interpreter | `src/mir` | |
| 4 | The type, what spreads, `R0701` to `R0706`, `choose`, `reveal`; lowering | `src/check`, `src/lower` | 2, 3, `+%` (#40) |
| 5 | `quick`: the list of instructions, slots for secrets, wiping frames and registers; `panic` clears registers | `src/codegen/quick`, `runtime.rs` | 1, 3 |
| 6 | The mode at the start of the program, and of each thread | `runtime.rs`, `src/artifact.rs`, `src/link` | 5 |
| 7 | `look_up`, `==` on arrays, `Random.fill_secret`, wiping in `free` and `grow` | the library | 4, #111, #113 |
| 8 | `shown(type, to whom)`, used by `debug` | `src/shown.rs`, new | |
| 9 | `Log` for texts and numbers: levels, text form, `public` | `src/check`, `src/lower`, the library | `f"…"` (#112), `needs` (#113) |
| 10 | JSON, `ROK_LOG`, `coded`, `Public` | the library | 9, traits (#109) |
| 11 | The debugger, MCP, `rok test` through `shown`; `--show-values` | `src/debug`, `src/cli` | 8, #14 |
| 12 | `rok check --reveals`; the nightly clock | `src/cli`, `ci/` | 4 |

Encryption (#61) needs 1 to 7 before anyone may rely on it, and in the emulator the vector instructions that proven code uses.

## What we assume of the other topics

- **Capabilities (#113):** `Log` is one, `main` lists it, and its word in the record is an address, never 0. `Random` and `In` get the two functions that give secrets.
- **Memory (#111, #112):** wiping in `free` and `grow`, as it has. A private text needs no mark (logging rule 3). A `:` in braces stays free.
- **Generics (#109):** a shape has the marks, so no code is shared between `Vec<u8>` and `Vec<secret u8>`. A trait without functions is allowed.
- **Cases (#104):** no unused bit pattern in a secret, as it has. **Contracts (#18):** a condition is an ordinary `bool`, as it has.
- **Tasks (#57):** each scheduler's thread starts with the mode on, and a switch saves no secret, since x19 to x28 never hold one. A log line names its task.
- **Debugger (#14):** the type table has the mark and whether a type is `Public`. **Numbers (#40):** `+%`, `-%`, `*%`, rotating, and a multiplication that gives both halves.
- **Optimized builds (#115):** `validate` runs on bodies with marks, and those bodies go to `quick`.

## Questions for the owner

1. **How does a program make a secret public?** It is in every program that checks a password or sends an encrypted message.
   - (a) *Recommended:* `reveal(same, "the sender learns this anyway")`. Who reviews the program sees every place and why. Costs a sentence each time; a program has few.
   - (b) `reveal(same)`. Shorter, and just as easy to find, but the reason is in somebody's head.
   - (c) As (a), and only in files that the project lists as trusted. Strictest; but every small tool that compares a password needs a project file.
2. **How does a log line show a value?**
   - (a) *Recommended:* `f"{public(count)} orders"`. An ordinary word that can be searched for, and needs no new syntax.
   - (b) `f"{count:public} orders"`. Closer to Swift, a little shorter, and a small second language inside the braces, which we just avoided for decimals.
   - (c) `Log.info(f"{count} orders", public: count)`. The text stays clean, but the value is named twice, and one forgets which is which.
3. **What stands in place of a hidden value?** Say 200 lines have a hidden customer, and you want those of one customer.
   - (a) *Recommended:* `<hidden>`, and `<hidden 5f0c91d2e8a4>` where the line asks with `coded(customer)`. Nothing about the values shows unless someone wanted it.
   - (b) Always the code. Every line can be matched later, but a log then shows how often each value occurs, which for "yes" and "no" is the value itself. Costs about 15 ns for each.
4. **You stop your own program in the debugger. Does it show ordinary values, such as `total = 54.20`?** You decided that the debugger follows the logging rules. Taken by the letter,
   nearly every variable would read `<hidden>`. A `secret` stays hidden in all three.
   - (a) *Recommended:* shown to you in the editor, for a dev build; hidden from an AI agent, unless you start the session with `--show-values`.
   - (b) Hidden for both until `--show-values`. One rule for all, and one more step whenever you debug.
   - (c) Shown to both. Easiest for agents, which may then send your customers' data to whoever runs them.
5. **May a log show hidden values while you develop?**
   - (a) *Recommended:* yes, with `rok run --show-values`, in dev builds only. A finished program can't do it at all, whoever starts it.
   - (b) Never. The simplest promise, but people will then write `public(…)` to see something, and forget to take it out.
   - (c) Always in dev builds. Handy; but then nobody sees what the log of the finished program will look like, and test logs hold real data.
