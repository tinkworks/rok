//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

use std::process::ExitCode;

fn main() -> ExitCode {
    rok::cli::main()
}
