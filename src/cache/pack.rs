//! A pack: many results in one file, written once. Numbers are little-endian.
//!
//! ```text
//! header   72 bytes: magic, compiler (32), file length (u64), results (u32), bits (u32), the index's check (u64), check (u64)
//! index    2^bits + 1 numbers (u32): the first row of each bucket, and the number of rows
//!          a tag for each row: bytes 4 to 7 of its name
//! rows     52 bytes each, by name: name (32), where the result starts (u64), its length (u32), check (u64)
//! results  their bytes
//! ```
//!
//! A name is a hash, so its first `bits` bits spread the rows evenly over the buckets. A name that isn't there takes two small
//! reads, of its bucket and the tags in it; one that is takes two more, of its row and its result.
//!
//! **What a run pays follows from what it looks up.** Once the small reads of the index would have read all of it at
//! `PER_READ` bytes each, it is read whole, and so is the file once those of rows and results would have. So reading costs at
//! most about twice the best that could be done, and memory is at most about `PER_READ` for each read. Misses alone never
//! read more than the index, about 4 bytes a result.
//!
//! A row's check covers the name and the result's bytes, and is made to notice accidents. Nobody else can write
//! here (`private.rs`), and the query engine checks each entry against its name once more, with BLAKE3.

use std::borrow::Cow;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use super::compiler::Compiler;
use super::files::{Files, Open, Reopened};
use super::size;
use crate::query::{ContentHash, StableHasher};

const MAGIC: [u8; 8] = *b"rokpack1";
const HEADER: usize = 72;
const ROW: usize = 52;
/// A pack up to this size is read whole when it is opened.
const READ_WHOLE: u64 = 64 << 10;
const TAG: usize = 4;
/// How many bytes can be read at once in about the time of one more small read.
const PER_READ: u64 = 16 << 10;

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
pub(super) fn check(name: &[u8], bytes: &[u8]) -> u64 {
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

fn tag(name: ContentHash) -> [u8; TAG] {
    let [_, _, _, _, a, b, c, d, ..] = name.0;
    [a, b, c, d]
}

/// What a result takes in a pack.
pub(super) fn cost(entry: &[u8]) -> u64 {
    size(entry).saturating_add((ROW + TAG) as u64)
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
    let head = HEADER + (buckets + 1) * 4 + entries.len() * (TAG + ROW);
    let len = entries.iter().fold(head, |n, (_, e)| n + e.len());
    let count = u32::try_from(entries.len()).expect("fewer than 2^32 results in a pack");
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&compiler.0.0);
    out.extend_from_slice(&(len as u64).to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    let mut index = Vec::with_capacity((buckets + 1) * 4 + entries.len() * TAG);
    let mut row = 0u32;
    let mut names = entries.iter().map(|(n, _)| bucket(*n, bits)).peekable();
    for b in 0..=buckets {
        while names.next_if(|&n| n < b).is_some() {
            row += 1;
        }
        index.extend_from_slice(&row.to_le_bytes());
    }
    for (name, _) in entries {
        index.extend_from_slice(&tag(*name));
    }
    out.extend_from_slice(&check(&[], &index).to_le_bytes());
    let sum = check(&[], &out);
    out.extend_from_slice(&sum.to_le_bytes());
    out.append(&mut index);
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

/// Makes the header right for a file whose length was changed.
#[cfg(test)]
pub(super) fn set_len(pack: &mut [u8]) {
    let len = size(pack);
    pack[40..48].copy_from_slice(&len.to_le_bytes());
    let sum = check(&[], &pack[..64]);
    pack[64..72].copy_from_slice(&sum.to_le_bytes());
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

/// What the header says.
#[derive(Clone, Copy, Default)]
struct Header {
    count: u32,
    bits: u32,
    /// The index's.
    check: u64,
}

/// An open pack. Nothing in it is believed: what is out of bounds or fails its check is a miss.
pub(super) struct Pack {
    name: String,
    file: Box<dyn Open>,
    /// Whether the file is kept open.
    held: bool,
    header: Header,
    /// When it was last said to be used.
    stamp: SystemTime,
    /// Its bytes; `None` if they couldn't be read.
    whole: OnceLock<Option<Vec<u8>>>,
    /// The index alone, likewise.
    index: OnceLock<Option<Vec<u8>>>,
    /// Small reads of the index, and of rows and results.
    index_reads: AtomicU64,
    reads: AtomicU64,
    used: AtomicBool,
    damaged: AtomicBool,
}

impl Pack {
    /// An error if it can't be opened. One that isn't a pack of this compiler opens as damaged, and has nothing. The file
    /// stays open if it is to be `held`.
    pub(super) fn open(
        files: &Arc<dyn Files>,
        dir: &Path,
        name: &str,
        stamp: SystemTime,
        compiler: Compiler,
        held: bool,
    ) -> io::Result<Self> {
        let path = dir.join(name);
        let mut pack = Pack {
            name: name.to_string(),
            file: files.open(&path)?,
            held,
            header: Header::default(),
            stamp,
            whole: OnceLock::new(),
            index: OnceLock::new(),
            index_reads: AtomicU64::new(0),
            reads: AtomicU64::new(0),
            used: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        };
        if pack.file.len() <= READ_WHOLE {
            pack.whole.get_or_init(|| pack.read(0, pack.file.len()));
        }
        match pack.read_header(compiler) {
            Ok(header) => pack.header = header,
            Err(Not::Read) => return Err(io::Error::other("the header can't be read")),
            Err(_) => pack.damaged = AtomicBool::new(true),
        }
        if let Some(Some(whole)) = pack.whole.get() {
            pack.see_index_in(whole);
        }
        if !held {
            pack.file = Box::new(Reopened { files: files.clone(), path, len: pack.file.len() });
        }
        Ok(pack)
    }

    fn read_header(&self, compiler: Compiler) -> Result<Header, Not> {
        let bytes = self.bytes(0, HEADER as u64)?;
        let (said, sum) = bytes.split_last_chunk().ok_or(Not::Whole)?;
        let mut rest = said;
        let mut parse = || {
            let ours = take(&mut rest)? == MAGIC && take(&mut rest)? == compiler.0.0;
            let len = u64::from_le_bytes(take(&mut rest)?);
            let (count, bits) = (u32::from_le_bytes(take(&mut rest)?), u32::from_le_bytes(take(&mut rest)?));
            let header = Header { count, bits, check: u64::from_le_bytes(take(&mut rest)?) };
            (ours && len == self.file.len() && check(&[], said) == u64::from_le_bytes(*sum) && bits <= 24).then_some(header)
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

    pub(super) fn is_held(&self) -> bool {
        self.held
    }

    pub(super) fn is_damaged(&self) -> bool {
        self.damaged.load(Ordering::Relaxed)
    }

    /// Whether a result was found in it since the last call.
    pub(super) fn take_used(&self) -> bool {
        self.used.swap(false, Ordering::Relaxed)
    }

    /// How many bytes of its file are in memory.
    #[cfg(test)]
    pub(super) fn in_memory(&self) -> u64 {
        [&self.whole, &self.index].iter().filter_map(|b| b.get()?.as_deref()).map(size).sum()
    }

    fn read(&self, at: u64, len: u64) -> Option<Vec<u8>> {
        let mut bytes = vec![0; usize::try_from(len).ok()?];
        self.file.read_at(&mut bytes, at).ok()?;
        Some(bytes)
    }

    fn buckets_len(&self) -> u64 {
        ((1u64 << self.header.bits) + 1) * 4
    }

    fn index_len(&self) -> u64 {
        self.buckets_len() + u64::from(self.header.count) * (TAG as u64)
    }

    /// Compares the index with its check: one that hides rows would only give misses, which nobody would notice.
    fn see_index(&self, index: Option<&[u8]>) {
        if index.is_none_or(|i| check(&[], i) != self.header.check) {
            self.damaged.store(true, Ordering::Relaxed);
        }
    }

    fn see_index_in(&self, whole: &[u8]) {
        let end = usize::try_from(self.index_len()).ok().and_then(|n| n.checked_add(HEADER));
        self.see_index(end.and_then(|end| whole.get(HEADER..end)));
    }

    fn whole(&self) -> Option<&[u8]> {
        let read = || {
            let whole = self.read(0, self.file.len())?;
            self.see_index_in(&whole);
            Some(whole)
        };
        self.whole.get_or_init(read).as_deref()
    }

    fn bytes(&self, at: u64, len: u64) -> Result<Cow<'_, [u8]>, Not> {
        let end = at.checked_add(len).filter(|&end| end <= self.file.len()).ok_or(Not::Whole)?;
        if let Some(whole) = self.whole.get() {
            return part(whole.as_ref().ok_or(Not::Read)?, at, end);
        }
        self.read(at, len).map(Cow::Owned).ok_or(Not::Read)
    }

    /// Bytes of the index, from `at` in it.
    fn index(&self, at: u64, len: u64) -> Result<Cow<'_, [u8]>, Not> {
        let all = self.index_len();
        if self.whole.get().is_none() {
            let read = || {
                let index = self.read(HEADER as u64, all)?;
                self.see_index(Some(&index));
                Some(index)
            };
            // Counted only until it is read, so that threads don't take the line from each other.
            let mut index = self.index.get();
            if index.is_none() && self.index_reads.fetch_add(1, Ordering::Relaxed).saturating_mul(PER_READ) >= all {
                index = Some(self.index.get_or_init(read));
            }
            if let Some(index) = index {
                return part(index.as_ref().ok_or(Not::Read)?, at, at.checked_add(len).ok_or(Not::Whole)?);
            }
        }
        self.bytes((HEADER as u64) + at, len)
    }

    fn rows(&self, from: u32, to: u32) -> Result<Cow<'_, [u8]>, Not> {
        if from > to || to > self.header.count {
            return Err(Not::Whole);
        }
        let start = (HEADER as u64) + self.index_len() + u64::from(from) * (ROW as u64);
        self.bytes(start, u64::from(to - from) * (ROW as u64))
    }

    fn result(&self, row: &Row) -> Result<Cow<'_, [u8]>, Not> {
        let bytes = self.bytes(row.at, row.len.into())?;
        if check(&row.name.0, &bytes) == row.check { Ok(bytes) } else { Err(Not::Whole) }
    }

    /// Before a row and its result are read.
    fn count_reads(&self) {
        if self.whole.get().is_none() && self.reads.fetch_add(2, Ordering::Relaxed).saturating_mul(PER_READ) >= self.len() {
            self.whole();
        }
    }

    fn find(&self, name: ContentHash) -> Result<Vec<u8>, Not> {
        let b = bucket(name, self.header.bits);
        let bounds = self.index(b as u64 * 4, 8)?;
        let mut bounds = &*bounds;
        let (Some(from), Some(to)) = (take(&mut bounds), take(&mut bounds)) else { return Err(Not::Whole) };
        let (from, to) = (u32::from_le_bytes(from), u32::from_le_bytes(to));
        if from > to || to > self.header.count {
            return Err(Not::Whole);
        }
        if from == to {
            return Err(Not::There);
        }
        let tags = self.index(self.buckets_len() + u64::from(from) * (TAG as u64), u64::from(to - from) * (TAG as u64))?;
        for (n, _) in (from..to).zip(tags.as_chunks::<TAG>().0).filter(|(_, t)| **t == tag(name)) {
            self.count_reads();
            let row = Row::new(&self.rows(n, n + 1)?).ok_or(Not::Whole)?;
            if row.name == name {
                return self.result(&row).map(Cow::into_owned);
            }
            // Two names may have one tag, but a row has the tag of its name.
            if (bucket(row.name, self.header.bits), tag(row.name)) != (b, tag(name)) {
                return Err(Not::Whole);
            }
        }
        Err(Not::There)
    }

    pub(super) fn get(&self, name: ContentHash) -> Option<Vec<u8>> {
        if self.is_damaged() {
            return None;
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
        let Ok(Cow::Borrowed(rows)) = self.rows(0, self.header.count) else { return true };
        // Rows never share bytes, so together they have no more than the file: many that lead to one large result would
        // take many times its memory.
        let mut left = self.len();
        for row in rows.as_chunks::<ROW>().0.iter().filter_map(|r| Row::new(r)) {
            if let Ok(Cow::Borrowed(bytes)) = self.result(&row) {
                let Some(less) = left.checked_sub(size(bytes)) else { break };
                left = less;
                out.push((row.name, bytes));
            }
        }
        true
    }
}

fn part(of: &[u8], from: u64, to: u64) -> Result<Cow<'_, [u8]>, Not> {
    let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) else { return Err(Not::Whole) };
    of.get(from..to).map(Cow::Borrowed).ok_or(Not::Whole)
}
