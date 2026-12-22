//! A pack: many results in one file, written once. Numbers are little-endian.
//!
//! ```text
//! header   64 bytes: magic, compiler (32), file length (u64), results (u32), bits (u32), check (u64)
//! buckets  2^bits + 1 numbers (u32): the first row of each bucket, and the number of rows
//! rows     52 bytes each, by name: name (32), where the result starts (u64), its length (u32), check (u64)
//! results  their bytes
//! ```
//!
//! A name is a hash, so its first `bits` bits spread the rows evenly over the buckets, and a result is found with three
//! small reads. After a few of those the whole file is read, which costs less than many.
//!
//! A row's check covers the name and the result's bytes, and is made to notice accidents. Nobody else can write
//! here (`private.rs`), and the query engine checks each entry against its name once more, with BLAKE3.

use std::borrow::Cow;
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::SystemTime;

use super::compiler::Compiler;
use super::files::{Files, Open};
use super::size;
use crate::query::{ContentHash, StableHasher};

const MAGIC: [u8; 8] = *b"rokpack1";
const HEADER: usize = 64;
const ROW: usize = 52;
/// A pack up to this size is read whole when it is opened.
const READ_WHOLE: u64 = 64 << 10;
/// How many results are looked up in a larger one before it is read whole.
const LOOKUPS: u32 = 32;

/// The name of a pack with these results, by their names alone: whoever wrote it, what it holds under them is right.
pub(super) fn file_name(entries: &[(ContentHash, &[u8])]) -> String {
    let mut names = Vec::with_capacity(entries.len().saturating_mul(32));
    for (name, _) in entries {
        names.extend_from_slice(&name.0);
    }
    let mut name = StableHasher::new("pack").write_bytes(&names).finish().to_string();
    name.truncate(32);
    name + ".pack"
}

pub(super) fn is_file_name(name: &str) -> bool {
    name.strip_suffix(".pack").is_some_and(|n| n.len() == 32 && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

pub(super) fn temporary_name(process: u32, n: u32) -> String {
    format!("{process}-{n}.tmp")
}

pub(super) fn is_temporary(name: &str) -> bool {
    name.strip_suffix(".tmp").and_then(|n| n.split_once('-')).is_some_and(|(a, b)| a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok())
}

/// A check for accidents: each step can be undone given the same word, so a change in one word always shows.
fn check(name: &[u8], bytes: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut h = K ^ size(bytes);
    for part in [name, bytes] {
        let (words, rest) = part.as_chunks::<8>();
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        for word in words.iter().chain([&last]) {
            h = (h ^ u64::from_le_bytes(*word)).wrapping_mul(K);
            h ^= h >> 32;
        }
    }
    h
}

/// The bucket of a name, of 2^bits.
fn bucket(name: ContentHash, bits: u32) -> usize {
    let [a, b, c, d, ..] = name.0;
    let top = u32::from_be_bytes([a, b, c, d]).checked_shr(32u32.saturating_sub(bits)).unwrap_or(0);
    usize::try_from(top).unwrap_or(usize::MAX)
}

/// How many bits put about 16 rows in a bucket.
fn bits_for(count: usize) -> u32 {
    (count / 16).checked_ilog2().unwrap_or(0).min(24)
}

/// The file of a pack with these results, which are ordered by name, each name once. The caller keeps them under
/// 4 GiB and 2^32 together.
pub(super) fn build(compiler: Compiler, entries: &[(ContentHash, &[u8])]) -> Vec<u8> {
    let bits = bits_for(entries.len());
    let buckets = 1usize << bits;
    let head = HEADER + (buckets + 1) * 4 + entries.len() * ROW;
    let len = entries.iter().fold(head, |n, (_, e)| n + e.len());
    let count = u32::try_from(entries.len()).expect("fewer than 2^32 results in a pack");
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&compiler.0.0);
    out.extend_from_slice(&(len as u64).to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    let sum = check(&[], &out);
    out.extend_from_slice(&sum.to_le_bytes());
    let mut row = 0u32;
    let mut names = entries.iter().map(|(n, _)| bucket(*n, bits)).peekable();
    for b in 0..=buckets {
        while names.next_if(|&n| n < b).is_some() {
            row += 1;
        }
        out.extend_from_slice(&row.to_le_bytes());
    }
    let mut at = head as u64;
    for (name, e) in entries {
        out.extend_from_slice(&name.0);
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&u32::try_from(e.len()).expect("a result is smaller than a pack").to_le_bytes());
        out.extend_from_slice(&check(&name.0, e).to_le_bytes());
        at += e.len() as u64;
    }
    for (_, e) in entries {
        out.extend_from_slice(e);
    }
    out
}

/// Why a result wasn't found.
enum Not {
    There,
    /// The file isn't what was written.
    Whole,
    /// Reading failed, which says nothing about the file.
    Read,
}

struct Row {
    name: ContentHash,
    at: u64,
    len: u32,
    check: u64,
}

impl Row {
    fn new(mut bytes: &[u8]) -> Option<Self> {
        let row = Row {
            name: ContentHash(take(&mut bytes)?),
            at: u64::from_le_bytes(take(&mut bytes)?),
            len: u32::from_le_bytes(take(&mut bytes)?),
            check: u64::from_le_bytes(take(&mut bytes)?),
        };
        bytes.is_empty().then_some(row)
    }
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (head, rest) = bytes.split_first_chunk()?;
    *bytes = rest;
    Some(*head)
}

/// An open pack. Nothing in it is believed: what is out of bounds or fails its check is a miss.
pub(super) struct Pack {
    name: String,
    file: Box<dyn Open>,
    count: u32,
    bits: u32,
    /// When it was last said to be used.
    stamp: SystemTime,
    /// Its bytes; `None` if they couldn't be read.
    whole: OnceLock<Option<Vec<u8>>>,
    lookups: AtomicU32,
    used: AtomicBool,
    damaged: AtomicBool,
}

impl Pack {
    /// An error if it can't be opened. One that isn't a pack of this compiler opens as damaged, and has nothing.
    pub(super) fn open(files: &dyn Files, dir: &Path, name: &str, stamp: SystemTime, compiler: Compiler) -> io::Result<Self> {
        let file = files.open(&dir.join(name))?;
        let mut pack = Pack {
            name: name.to_string(),
            file,
            count: 0,
            bits: 0,
            stamp,
            whole: OnceLock::new(),
            lookups: AtomicU32::new(0),
            used: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        };
        if pack.file.len() <= READ_WHOLE {
            pack.whole();
        }
        match pack.header(compiler) {
            Ok((count, bits)) => (pack.count, pack.bits) = (count, bits),
            Err(Not::Read) => return Err(io::Error::other("the header can't be read")),
            Err(_) => pack.damaged = AtomicBool::new(true),
        }
        Ok(pack)
    }

    fn header(&self, compiler: Compiler) -> Result<(u32, u32), Not> {
        let bytes = self.bytes(0, HEADER as u64)?;
        let (said, sum) = bytes.split_last_chunk().ok_or(Not::Whole)?;
        let mut rest = said;
        let mut parse = || {
            let ours = take(&mut rest)? == MAGIC && take(&mut rest)? == compiler.0.0;
            let len = u64::from_le_bytes(take(&mut rest)?);
            let numbers = (u32::from_le_bytes(take(&mut rest)?), u32::from_le_bytes(take(&mut rest)?));
            (ours && len == self.file.len() && check(&[], said) == u64::from_le_bytes(*sum) && numbers.1 <= 24).then_some(numbers)
        };
        parse().ok_or(Not::Whole)
    }

    pub(super) fn file_name(&self) -> &str {
        &self.name
    }

    pub(super) fn len(&self) -> u64 {
        self.file.len()
    }

    pub(super) fn stamp(&self) -> SystemTime {
        self.stamp
    }

    pub(super) fn is_damaged(&self) -> bool {
        self.damaged.load(Ordering::Relaxed)
    }

    /// Whether a result was found in it since the last call.
    pub(super) fn take_used(&self) -> bool {
        self.used.swap(false, Ordering::Relaxed)
    }

    fn whole(&self) -> Option<&[u8]> {
        let read = || {
            let mut bytes = vec![0; usize::try_from(self.file.len()).ok()?];
            self.file.read_at(&mut bytes, 0).ok()?;
            Some(bytes)
        };
        self.whole.get_or_init(read).as_deref()
    }

    fn bytes(&self, at: u64, len: u64) -> Result<Cow<'_, [u8]>, Not> {
        let end = at.checked_add(len).filter(|&end| end <= self.file.len()).ok_or(Not::Whole)?;
        let [start, end, len] = [at, end, len].map(usize::try_from);
        let (Ok(start), Ok(end), Ok(len)) = (start, end, len) else { return Err(Not::Whole) };
        if let Some(whole) = self.whole.get() {
            return whole.as_ref().ok_or(Not::Read)?.get(start..end).map(Cow::Borrowed).ok_or(Not::Whole);
        }
        let mut out = vec![0; len];
        self.file.read_at(&mut out, at).map_err(|_| Not::Read)?;
        Ok(Cow::Owned(out))
    }

    /// Where row `n` starts.
    fn row_at(&self, n: u32) -> u64 {
        let buckets = (1u64 << self.bits) + 1;
        (HEADER as u64) + buckets * 4 + u64::from(n) * (ROW as u64)
    }

    fn rows(&self, from: u32, to: u32) -> Result<Cow<'_, [u8]>, Not> {
        if from > to || to > self.count {
            return Err(Not::Whole);
        }
        self.bytes(self.row_at(from), u64::from(to - from) * (ROW as u64))
    }

    fn result(&self, row: &Row) -> Result<Cow<'_, [u8]>, Not> {
        let bytes = self.bytes(row.at, row.len.into())?;
        if check(&row.name.0, &bytes) == row.check { Ok(bytes) } else { Err(Not::Whole) }
    }

    fn find(&self, name: ContentHash) -> Result<Vec<u8>, Not> {
        let b = bucket(name, self.bits) as u64;
        let bounds = self.bytes(HEADER as u64 + b * 4, 8)?;
        let mut bounds = &*bounds;
        let (Some(from), Some(to)) = (take(&mut bounds), take(&mut bounds)) else { return Err(Not::Whole) };
        let rows = self.rows(u32::from_le_bytes(from), u32::from_le_bytes(to))?;
        let row = rows.as_chunks::<ROW>().0.iter().find(|r| r.starts_with(&name.0)).and_then(|r| Row::new(r)).ok_or(Not::There)?;
        self.result(&row).map(Cow::into_owned)
    }

    pub(super) fn get(&self, name: ContentHash) -> Option<Vec<u8>> {
        if self.is_damaged() {
            return None;
        }
        if self.whole.get().is_none() && self.lookups.fetch_add(1, Ordering::Relaxed) >= LOOKUPS {
            self.whole();
        }
        let found = self.find(name);
        match &found {
            // Written once, so that threads don't take the line from each other.
            Ok(_) if !self.used.load(Ordering::Relaxed) => self.used.store(true, Ordering::Relaxed),
            // The next flush removes it, and what it still had is made again.
            Err(Not::Whole) => self.damaged.store(true, Ordering::Relaxed),
            Ok(_) | Err(Not::There | Not::Read) => {}
        }
        found.ok()
    }

    /// Adds every result that is whole, for a merge, also those of a damaged pack. False if it can't be read now.
    pub(super) fn entries<'a>(&'a self, out: &mut Vec<(ContentHash, &'a [u8])>) -> bool {
        if self.whole().is_none() {
            return false;
        }
        if let Ok(Cow::Borrowed(rows)) = self.rows(0, self.count) {
            out.extend(rows.as_chunks::<ROW>().0.iter().filter_map(|r| Row::new(r)).filter_map(|row| match self.result(&row) {
                Ok(Cow::Borrowed(bytes)) => Some((row.name, bytes)),
                _ => None,
            }));
        }
        true
    }
}
