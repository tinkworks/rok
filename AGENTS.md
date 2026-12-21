# rok

A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

## Rules

- Work on a branch and open a pull request. Never push to `main`.
- A check answers in under a second. Work grows with the change or the named target, never with the
  size of the repository.
- Never report success for work that didn't happen: no match, no input or an unreadable file is an
  error with its own exit code.
- A new dependency needs a reason: `default-features = false`, only the features used, one version
  of every crate (`deny.toml`).
- No `unsafe` outside the paths in "Unsafe boundaries" below. There, every `unsafe` block has a `// SAFETY:`
  comment (clippy's `undocumented_unsafe_blocks` denies one without).
- Unit tests live in the module. `tests/cli.rs` runs the built binary. Tests write only under
  `CARGO_TARGET_TMPDIR`.
- A number in the README names the machine, the date and the command that reproduces it.

## Unsafe boundaries

The only paths that may use `unsafe` (`unsafe_code` is denied everywhere else); another one is the owner's
decision (docs/design.md, "Decided").

- `src/syntax/lexer/simd.rs`: the lexer's byte classes with NEON, SSE2 or AVX2. Its blocks load vectors from
  arrays whose length the type gives, or call functions that need an instruction set the CPU has. The scalar
  engine in `lexer.rs` runs where none is available, and the tests check every engine against it.

## Validate

```bash
cargo fmt --check && cargo lint && cargo t
```

CI also runs `cargo deny`, repo-rules (`repo-rules.toml`), lock-rules, `cargo shear`, actionlint, zizmor,
shellcheck and typos. `ci` is the one check to require. `ci/tools.txt` and `ci/tools.sha256` pin repo-rules and
lock-rules, released binaries that `scripts/pinned-binary.sh` downloads and checks; they are copied from the
template, so a bump is made there and copied out, never here.

## Main is red

The run summary lists the merges it covers. Run the failed test alone at a commit in that range
until you find the one that broke it, then fix forward:

```bash
gh workflow run ci.yml -f job=rust -f ref=<full sha> -f test='test(=name)'
```
