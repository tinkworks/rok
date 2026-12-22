//! How many programs that stop by a trap a test may run on the processor. macOS writes a crash report for each, which costs
//! it about a second of processor time and a megabyte of disk, so nearly all of them run only in the emulator.

use super::emulator::{Ended, How};

/// In each of the two test files that use this. Seven more crash in `tests/cli.rs` and three in `tests/link.rs`, so all tests
/// together make twenty, which is the most they should. `ROK_CRASHES=500 cargo test --test quick --test codegen on_macos` runs more, by hand.
const USUAL: usize = 5;

pub(crate) struct Crashes {
    left: usize,
}

impl Crashes {
    pub(crate) fn new() -> Self {
        let asked = std::env::var("ROK_CRASHES").ok().map(|n| n.parse().expect("ROK_CRASHES is a number"));
        Self { left: asked.unwrap_or(USUAL) }
    }

    /// Whether a program that ends like this may run. One that stops takes one of those left.
    pub(crate) fn allow(&mut self, expected: &Ended) -> bool {
        if matches!(expected.how, How::Exit(_)) {
            return true;
        }
        let allowed = self.left > 0;
        self.left = self.left.saturating_sub(1);
        allowed
    }

    pub(crate) fn left(&self) -> usize {
        self.left
    }
}
