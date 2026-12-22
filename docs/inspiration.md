# Inspiration

rok takes ideas from other languages and compilers. This page names each one, its license, and what we
took. Everything here was read on 2026-12-21. The tags (such as [R3]) are what
[design.md](design.md) cites.

## How we use other work

- **Ideas, not code.** We cite designs, papers and published numbers. We write all of rok's code, tests,
  grammar and docs ourselves, and we don't translate anyone's code line by line, whatever its license.
- **No binaries.** Nothing built by someone else is committed here, release assets included.
- **A dependency is not a copy.** If rok depends on a crate such as Cranelift, it does so through
  crates.io under that crate's own license, checked by `deny.toml`.
- **Claims stay claims.** A number a project publishes about itself is quoted as its claim, with the
  source, until we measure it.
- Where GitHub detects no license, we treat the source as all rights reserved and use only what its
  documentation says, never its code.

## The three main inspirations

### Rust

[rust-lang/rust](https://github.com/rust-lang/rust), MIT OR Apache-2.0.

rok's syntax and much of its semantics are Rust's, and rok is written in Rust until it compiles itself.
From rustc we take the query-based design and red-green incremental revalidation, and from its
performance work we take where the time goes: macros, monomorphization, trait solving, LLVM and the
linker.

### Rattle

[anthropics/rattle](https://github.com/anthropics/rattle), Apache-2.0, a research preview from Anthropic
that is not maintained.

Rattle is a Rust-like, dependently typed language whose programs are verified down to x86 machine code.
We don't take the verification. We take its speed choices: generics compiled once with witness tables,
monomorphization kept as an optimization, a data-oriented compiler, a red-green engine, a quick back end
beside the optimizing one, patching the executable instead of relinking, and dropping `str`, `[T]` and
`dyn Trait` as types, with panics that abort.

### Blood

[anomalyco/blood](https://github.com/anomalyco/blood), MIT.

Blood is a language whose compiler had not been published when we read it: the repository held a README,
a license and a security policy. We take its ideas, from its README and site: no `unsafe` outside a small
runtime, typed capabilities (`needs`) that tests can replace at compile time, value semantics with
lexical ownership and arenas, bounds proved at compile time where possible, and a store of definitions
instead of crates as the unit of compilation. Its published tool benchmarks are the bar rok's ported
tools have to meet. A different language of the same name,
[jkindrix/blood](https://github.com/jkindrix/blood) (Apache-2.0), is the source of generational
references and algebraic effects, not anomalyco's.

## Sources

### Rust

| Tag | Source | License | Used for |
|---|---|---|---|
| R1 | Rust blog, "Faster compilation with the parallel front-end in nightly", 2023-11-09, https://blog.rust-lang.org/2023/11/09/parallel-rustc/ | Apache-2.0 (rust-lang/blog.rust-lang.org) | Parallel front end figures |
| R2 | Jakub Beránek, "What takes so long in rustc?", 2024-03-15, https://kobzol.github.io/rust/rustc/2024/03/15/rustc-what-takes-so-long.html | No stated license | Where rustc spends its time |
| R3 | Rust blog, "Faster linking times with 1.90.0 stable on Linux using the LLD linker", 2025-09-01, https://blog.rust-lang.org/2025/09/01/rust-lld-on-1.90.0-stable/ | as R1 | LLD figures |
| R4 | Rust blog, "Rust compiler performance survey 2025 results", 2025-09-10, https://blog.rust-lang.org/2025/09/10/rust-compiler-performance-survey-2025-results/ | as R1 | Survey figures |
| R5 | rustc-perf dashboard, https://perf.rust-lang.org/dashboard.html | MIT/Apache-2.0 (rust-lang/rustc-perf) | Pointer only |
| R6 | rust-lang/rustc_codegen_cranelift, https://github.com/rust-lang/rustc_codegen_cranelift | MIT and Apache-2.0 | The Cranelift back end for rustc |
| R7 | tinkworks/brrrlift, https://github.com/tinkworks/brrrlift | FSL-1.1 (tinkworks) | Cranelift measured on a 52-crate workspace |
| R8 | Nicholas Nethercote, "How to speed up the Rust compiler in December 2025", https://nnethercote.github.io/2025/12/05/how-to-speed-up-the-rust-compiler-in-december-2025.html | No stated license | perf.rust-lang.org figures by period |
| R9 | Rust Project Goals 2026, "Fast Builds" roadmap, https://goals.rust-lang.org/2026/roadmap-fast-builds.html | MIT (rust-lang/rust-project-goals) | TPDE, Wild, relinking instead of rebuilding |
| R10 | Rust Compiler Development Guide, https://rustc-dev-guide.rust-lang.org/ | MIT/Apache-2.0 | Queries and red-green incremental compilation |
| R11 | rust-lang/rust, https://github.com/rust-lang/rust | MIT OR Apache-2.0 | Architecture |

### Rattle

| Tag | Source | License | Used for |
|---|---|---|---|
| A1 | anthropics/rattle README, https://github.com/anthropics/rattle | Apache-2.0 | Goals and claims |
| A2 | rattle/README.md in the same repository | Apache-2.0 | Bootstrapping and unproved builds |
| A3 | rattle/docs/GUIDE.md and docs/REFERENCE.md in the same repository | Apache-2.0 | Generics compiled once, linear values, incremental patching |
| A4 | rattle/RELATED_WORK.md in the same repository | Apache-2.0 | Its own sources: Zig, Swift, Salsa, linear scan, ThinLTO |
| A5 | HackerNoon, "Rattle vs Rust", https://hackernoon.com/rattle-vs-rust-anthropics-new-programming-language-proves-code-correct-down-to-the-x86-bytes | Publisher's terms | Secondary coverage |
| A6 | runtimewire, https://runtimewire.com/article/anthropic-makes-rust-like-rattle-public-as-an-unmaintained-research-preview | Publisher's terms | Secondary coverage |

### Blood

| Tag | Source | License | Used for |
|---|---|---|---|
| B1 | anomalyco/blood README, https://github.com/anomalyco/blood | MIT | Design ideas and tool numbers, as claims |
| B2 | blood-lang.org, https://blood-lang.org | No stated license | bgrep numbers and the capability example, as claims |
| B3 | blood-lang.org/bjq, https://blood-lang.org/bjq | No stated license | bjq numbers and method, as claims |
| B4 | Hacker News item 50883381, 2026-12-14, https://news.ycombinator.com/item?id=50883381 | HN terms | Reception |
| B5 | anomalyco/casket README and Makefile at aac4200, https://github.com/anomalyco/casket | None detected | The documented `blood` commands only |
| B6 | anomalyco/thorn README and v0.3.8 release record, https://github.com/anomalyco/thorn | None detected | The Blood version it was built with |
| B7 | anomalyco/homebrew-tap, https://github.com/anomalyco/homebrew-tap | None detected; the formulas state MIT for the tools | Where the Blood tools are served |
| B8 | jkindrix/blood, https://github.com/jkindrix/blood | Apache-2.0 | Telling the two Bloods apart |
| B9 | anomalyco/blood issue #12, https://github.com/anomalyco/blood/issues/12 | GitHub terms | Telling the two Bloods apart |
| B10 | anomalyco/blood issues #17 to #25, https://github.com/anomalyco/blood/issues | GitHub terms | Compatibility gaps |

### Others

| Tag | Source | License | Used for |
|---|---|---|---|
| O1 | Salsa, https://github.com/salsa-rs/salsa | MIT OR Apache-2.0 | Query and red-green engine design; rok has its own |
| O2 | Cranelift, in https://github.com/bytecodealliance/wasmtime | Apache-2.0 WITH LLVM-exception | A possible dependency |
| O3 | TPDE, https://github.com/tpde2/tpde | None detected: we cite its paper and the roadmap only | Single-pass back end design |
| O4 | Wild, https://github.com/davidlattimore/wild | MIT and Apache-2.0 | Incremental linking |
| O5 | Zig, https://github.com/ziglang/zig | MIT | Data-oriented compiler, patching binaries in place |
| O6 | Vale, https://github.com/ValeLang/Vale, and Hylo, https://www.hylo-lang.org | Apache-2.0 | Generational references; mutable value semantics |
| O7 | Pestov and McCall, "Implementing Swift Generics", LLVM Developers' Meeting 2017 | Talk | Witness tables |
| O8 | Koka, https://github.com/koka-lang/koka | Its own license | Effect types, reference only |
| O9 | Kotlin's K2 compiler, FIR checkers and compiler plugins, https://github.com/JetBrains/kotlin | Apache-2.0 (its license/ folder) | Checkers and declaration generators as plugins |
| O10 | anomalyco/tear, https://github.com/anomalyco/tear | MIT | Property and model tests with shrinking and saved failures |
| O11 | Aeneas, https://github.com/AeneasVerif/aeneas | Apache-2.0 | A pure functional model of safe code, proved in Lean |
| O12 | Charon, https://github.com/AeneasVerif/charon | Apache-2.0 | The intermediate form Aeneas reads |
| O13 | Lean Language Reference, "Recursive Definitions", partial fixpoints, https://lean-lang.org/doc/reference/latest/Definitions/Recursive-Definitions/, read 2026-12-22 | Apache-2.0 (leanprover/reference-manual) | `partial_fixpoint` for loops and recursion in the Lean export |
| O14 | Son Ho and Jonathan Protzenko, "Aeneas: Rust Verification by Functional Translation", ICFP 2022, https://arxiv.org/abs/2206.07185, read 2026-12-22 | Paper | A `&mut` modeled by the values given back, stops as results, integers as bounded numbers |
| O15 | lean4 issue 16987, https://github.com/leanprover/lean4/issues/16987, read 2026-12-22 | GitHub terms | No `partial_correctness` theorem for monads built on `Option` |
| O16 | Aeneas at commit 6aaefc2 (2026-12-20): backends/lean/Aeneas/Std/Scalar/Core.lean and tests/lean/Demo/Demo.lean, https://github.com/AeneasVerif/aeneas, read 2026-12-22 | Apache-2.0 | How Aeneas models integers and borrows today: a `BitVec` in each scalar; a `&mut` parameter given back as a value, a returned borrow as a backward continuation. Compared, no code copied |

### Targets rok designs for

"Terms" means the publisher's own terms: we cite facts and copy nothing.

| Tag | Source | License | Used for |
|---|---|---|---|
| T1 | Metal Shading Language Specification, https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf | Terms (Apple) | No `goto` in shaders |
| T2 | WebGPU Shading Language, https://www.w3.org/TR/WGSL/ | Terms (W3C) | Structured control flow |
| T3 | SPIR-V specification, https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html | Terms (Khronos) | Structured control flow for shaders |
| T4 | ExecuTorch, https://github.com/pytorch/executorch | BSD-3-Clause | Lowering part of a program to a chosen target ahead of time |
| T5 | Android's libunwindstack, https://android.googlesource.com/platform/system/unwinding/+/main/libunwindstack/AndroidVersions.md | Apache-2.0, with a BSD part | Crash reports read call-frame tables |
| T6 | Flutter issue 163984, https://github.com/flutter/flutter/issues/163984 | GitHub terms | From iOS 26 an app on a device can't make code it wrote itself executable; code a debugger writes still runs |
| T7 | Rune's rune-gpu and rune-wgsl, https://github.com/anomalyco/rune | MIT | The model for rok's GPU layer |

### Tasks, encryption and logging

| Tag | Source | License | Used for |
|---|---|---|---|
| N1 | fiat-crypto, https://github.com/mit-plv/fiat-crypto | MIT, Apache-2.0 or BSD-1-Clause | Field arithmetic generated with proofs |
| N2 | s2n-bignum, https://github.com/awslabs/s2n-bignum | Apache-2.0, ISC or MIT-0 | Proven big-number routines for arm64 and x86-64 |
| N3 | rustls, https://github.com/rustls/rustls | Apache-2.0, ISC or MIT | A TLS layer with no input or output of its own |
| N4 | Swift's OSLogPrivacy, https://developer.apple.com/documentation/os/oslogprivacy | Terms (Apple) | Privacy options on logged values; strings and objects hidden by default, numbers shown |
| N5 | secrecy, https://github.com/iqlusioninc/crates/tree/main/secrecy | Apache-2.0 or MIT | A type that keeps a value out of logs |
| N6 | tokio, https://github.com/tokio-rs/tokio | MIT | The runtime to measure against |
| N7 | StableHLO, https://github.com/openxla/stablehlo | Apache-2.0 | A later export format for tensor programs |
