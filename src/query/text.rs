//! A text shared by whoever read it, hashed at most once and only if a name is asked for.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use super::hash::{ContentHash, hash_str};

/// A file's or a definition's text. Two are equal when their bytes are: inside one process nothing is
/// decided by a hash.
#[derive(Clone, Debug)]
pub struct Text(Arc<Shared>);

#[derive(Debug)]
struct Shared {
    text: Box<str>,
    hash: OnceLock<ContentHash>,
}

impl Text {
    pub(super) fn new(text: impl Into<Box<str>>) -> Self {
        Text(Arc::new(Shared { text: text.into(), hash: OnceLock::new() }))
    }

    pub fn hash(&self) -> ContentHash {
        *self.0.hash.get_or_init(|| hash_str(&self.0.text))
    }
}

impl Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0.text
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.text == other.0.text
    }
}

impl Eq for Text {}
