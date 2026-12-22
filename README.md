# rok

A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

```bash
cargo build --release
target/release/rok run tests/fixtures/hello.rok              # builds it and runs it, on macOS on Apple silicon
target/release/rok run --release tests/fixtures/hello.rok    # an optimized build, on x86-64 Linux
```

- [Design](docs/design.md), and its [inspiration and sources](docs/inspiration.md)
- [Syntax of the first subset](docs/syntax.md)
- [Names and types](docs/types.md)
- [Enums, missing values and failures: a design](docs/cases.md)
- [Values and references](docs/borrow.md)
- [The `rok` commands, `--json` and `rok mcp`](docs/cli.md)
- [The formatter, `rok fmt`](docs/fmt.md)
- [What a program may touch: capabilities, files and time](docs/capabilities.md)
- [The language server](docs/lsp.md)
- [The query core](docs/query.md)
- [The shared cache](docs/cache.md)
- [The arm64 machine layer](docs/codegen.md)
- [Release builds through Cranelift](docs/cranelift.md)
- [The linker](docs/link.md)
- [Macros](docs/macros.md): the design, and the engine that exists
- [SPIR-V, for Vulkan](docs/spirv.md)
- [Numbers](docs/numbers.md)
- [Property and model tests](docs/testing.md)
- [The debugger](docs/debug.md)
- [Monitoring](docs/monitor.md)
- [The Lean export, the first part of `rok verify`](docs/verify.md)
- [Encryption from proven code: sources and ways, a study](docs/crypto.md)
- [The GPU: a design](docs/gpu.md)
- [Compile-time functions](docs/comptime.md)
- [Libraries that read an `f"…"`, such as SQL and HTML: a design](docs/text-libraries.md)
- [Language reference](docs/reference/language.md) and [error codes](docs/reference/errors.md), and [llms.txt](llms.txt) to paste into a prompt
- [How the standard library gets into a program: a design](docs/library.md)
- [Benchmarks and the rustc baseline](bench/README.md)
