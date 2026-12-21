//! A new Rust-like language and its compiler, built for compile and run speed: query-based and incremental, with its own back end and linker.

pub mod check;
pub mod files;
pub mod fmt;
pub mod query;
pub mod syntax;
#[cfg(test)]
mod testgen;
