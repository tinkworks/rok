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
- No `unsafe` outside `spike/`, whose workspaces neither the crate nor CI builds.
- Unit tests live in the module. `tests/cli.rs` runs the built binary. Tests write only under
  `CARGO_TARGET_TMPDIR`.
- A number in the README names the machine, the date and the command that reproduces it.

## Validate

```bash
cargo fmt --check && cargo lint && cargo t
```

CI also runs `cargo deny`, repo-rules (`repo-rules.toml`), lock-rules, `cargo shear`, actionlint, zizmor,
shellcheck and typos. The job `macos` runs clippy and the tests named `_on_macos` on Apple silicon, only when a path in
`ci-verdict.toml` changes: list there new code that changes what an executable holds
(`tests/macos_paths.rs` checks what the linker uses). The job `rust` installs Lean for `tests/verify.rs` only when a path of
`[check.lean]` there changes ([docs/verify.md](docs/verify.md)). It installs the emulator for
`tests/elf.rs` by `[check.elf]`. `ci` is the one check to
require. `ci/tools.txt` and `ci/tools.sha256` pin repo-rules and lock-rules, released binaries that
`scripts/pinned-binary.sh` downloads and checks; they are copied from the template, so a bump is made there and
copied out, never here.

## Main is red

The run summary lists the merges it covers. Run the failed test alone at a commit in that range
until you find the one that broke it, then fix forward (`job=macos` for a test named `_on_macos`):

```bash
gh workflow run ci.yml -f job=rust -f ref=<full sha> -f test='test(=name)'
```
