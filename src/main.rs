//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(name = "rok", version, about)]
struct Cli {}

fn main() -> ExitCode {
    let Cli {} = Cli::parse();
    ExitCode::SUCCESS
}
