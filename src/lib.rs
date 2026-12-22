//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

pub mod artifact;
mod borrow;
pub mod cache;
pub mod check;
pub mod cli;
pub mod codegen;
pub mod comptime;
pub mod debug;
pub mod explain;
pub mod files;
pub mod fixes;
pub mod fmt;
pub mod link;
pub mod lower;
pub mod lsp;
pub mod macros;
pub mod mir;
pub mod monitor;
pub mod num;
pub mod project;
pub mod query;
pub mod syntax;
pub mod target;
#[cfg(test)]
mod testgen;
pub mod testing;
pub mod verify;
