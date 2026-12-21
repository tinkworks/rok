//! The ad-hoc code signature that arm64 macOS asks of every executable: SHA-256 of each 4 KiB page, in a
//! code directory at the file's end. No certificate and no secret. Flagged as `ld` flags its own, so
//! `codesign` may replace it.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use sha2::{Digest, Sha256};

use super::Malformed;
use super::bytes::{array, be32, put, slice, slice_mut};

/// What the signature hashes at a time, whatever the size of a page of memory.
pub(super) const PAGE: u32 = 4096;
pub(super) const HASH: u32 = 32;

const SUPER_BLOB: u32 = 0xfade_0cc0;
const CODE_DIRECTORY: u32 = 0xfade_0c02;
/// The super blob's header and its one entry.
const DIRECTORY_AT: u32 = 20;
/// The code directory's fixed fields, at version 0x20400.
const DIRECTORY_HEAD: u32 = 88;
const VERSION: u32 = 0x2_0400;
/// Ad hoc, and made by a linker.
const FLAGS: u32 = 0x2_0002;
/// SHA-256, 32 bytes a hash, for no platform, 2^12 bytes a page.
const HASHES: u32 = 0x2002_000c;

/// Where the parts of a signature are in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    /// The bytes before the signature: what it signs.
    pub(super) signed: u32,
    pub(super) slots: u32,
    pub(super) pages: u32,
    /// The UUID, in the first page, made from the hashes.
    pub(super) uuid: u32,
}

/// Bytes the signature of a file of `signed` bytes takes.
pub(super) fn size(signed: u32, identifier: &str) -> Option<u32> {
    slots_at(identifier)?.checked_add(signed.div_ceil(PAGE).checked_mul(HASH)?)
}

fn slots_at(identifier: &str) -> Option<u32> {
    let id = u32::try_from(identifier.len()).ok()?.checked_add(1)?;
    DIRECTORY_AT.checked_add(DIRECTORY_HEAD)?.checked_add(id)
}

/// Writes the signature's header at `signed`, and hashes everything before it. `text` is the size of the
/// executable segment, which starts the file.
pub(super) fn write(bytes: &mut [u8], signed: u32, uuid: u32, identifier: &str, text: u32, threads: usize) -> Option<()> {
    let slots = slots_at(identifier)?;
    let pages = signed.div_ceil(PAGE);
    let total = size(signed, identifier)?;
    let mut head = Vec::with_capacity(slots as usize);
    let mut put32 = |words: &[u32]| head.extend(words.iter().flat_map(|w| w.to_be_bytes()));
    put32(&[SUPER_BLOB, total, 1, 0, DIRECTORY_AT]);
    put32(&[CODE_DIRECTORY, total.checked_sub(DIRECTORY_AT)?, VERSION, FLAGS]);
    put32(&[slots.checked_sub(DIRECTORY_AT)?, DIRECTORY_HEAD, 0, pages, signed, HASHES]);
    // Not used: spare2, scatter, team, spare3 and a 64-bit limit. Then the executable segment: base,
    // size, and that it is a main program's.
    put32(&[0, 0, 0, 0, 0, 0, 0, 0, 0, text, 0, 1]);
    head.extend_from_slice(identifier.as_bytes());
    head.push(0);
    put(bytes, signed, &head)?;

    let layout = Layout { signed, slots: signed.checked_add(slots)?, pages, uuid };
    put(bytes, uuid, &[0; 16])?;
    let (content, signature) = bytes.split_at_mut_checked(signed as usize)?;
    hash_pages(content, slice_mut(signature, slots, pages.checked_mul(HASH)?)?, threads);
    seal(bytes, &layout)
}

/// Hashes `pages` again, after a patch changed them.
pub(super) fn update(bytes: &mut [u8], at: &Layout, pages: &[u32]) -> Option<()> {
    put(bytes, at.uuid, &[0; 16])?;
    for &page in pages.iter().chain(&[0]) {
        rehash(bytes, at, page)?;
    }
    seal(bytes, at)
}

fn rehash(bytes: &mut [u8], at: &Layout, page: u32) -> Option<()> {
    let hash = Sha256::digest(page_of(bytes, at, page)?);
    put(bytes, slot(at, page)?, &hash)
}

fn page_of<'a>(bytes: &'a [u8], at: &Layout, page: u32) -> Option<&'a [u8]> {
    let start = page.checked_mul(PAGE)?;
    slice(bytes, start, at.signed.checked_sub(start)?.min(PAGE))
}

/// Where the hash of `page` is.
pub(super) fn slot(at: &Layout, page: u32) -> Option<u32> {
    if page >= at.pages {
        return None;
    }
    at.slots.checked_add(page.checked_mul(HASH)?)
}

/// With the UUID zero and every page hashed: writes the UUID, and hashes the first page again.
fn seal(bytes: &mut [u8], at: &Layout) -> Option<()> {
    let id = uuid(slice(bytes, at.slots, at.pages.checked_mul(HASH)?)?);
    put(bytes, at.uuid, &id)?;
    rehash(bytes, at, 0)
}

/// The UUID that names this content: a hash of the page hashes, marked as a custom one (version 8).
fn uuid(slots: &[u8]) -> [u8; 16] {
    let mut id = [0; 16];
    id.iter_mut().zip(Sha256::digest(slots)).for_each(|(to, from)| *to = from);
    id[6] = (id[6] & 0x0f) | 0x80;
    id[8] = (id[8] & 0x3f) | 0x80;
    id
}

/// Hashes each page of `content` into `slots`, on up to `threads` threads.
fn hash_pages(content: &[u8], slots: &mut [u8], threads: usize) {
    const PAGE_LEN: usize = PAGE as usize;
    const HASH_LEN: usize = HASH as usize;
    // Room for growth and padding between segments is zero: hash such a page once.
    let zeros = [0u8; PAGE_LEN];
    let zero: [u8; HASH_LEN] = Sha256::digest(zeros).into();
    let hash = |content: &[u8], slots: &mut [u8]| {
        for (page, slot) in content.chunks(PAGE_LEN).zip(slots.as_chunks_mut::<HASH_LEN>().0) {
            *slot = if page == zeros { zero } else { Sha256::digest(page).into() };
        }
    };
    let share = content.len().div_ceil(PAGE_LEN).div_ceil(threads.max(1)).max(1);
    let mut shares = content.chunks(share.saturating_mul(PAGE_LEN)).zip(slots.chunks_mut(share.saturating_mul(HASH_LEN)));
    std::thread::scope(|scope| {
        let own = shares.next();
        for (content, slots) in shares {
            scope.spawn(move || hash(content, slots));
        }
        if let Some((content, slots)) = own {
            hash(content, slots);
        }
    });
}

/// Reads the signature at `signed`, which must be one `write` made and end the file.
pub(super) fn read(bytes: &[u8], signed: u32, uuid: u32) -> Result<Layout, Malformed> {
    let word = |at: u32| signed.checked_add(at).and_then(|at| be32(bytes, at)).ok_or(Malformed("the signature is cut short"));
    let head = [word(0)?, word(8)?, word(12)?, word(16)?, word(20)?, word(28)?, word(32)?, word(40)?, word(44)?, word(56)?];
    if head != [SUPER_BLOB, 1, 0, DIRECTORY_AT, CODE_DIRECTORY, VERSION, FLAGS, DIRECTORY_HEAD, 0, HASHES] {
        return Err(Malformed("the signature is not one rok writes"));
    }
    let pages = signed.div_ceil(PAGE);
    let sizes = || {
        let slots = signed.checked_add(DIRECTORY_AT)?.checked_add(word(36).ok()?)?;
        let end = slots.checked_add(pages.checked_mul(HASH)?)?;
        let fits = end as usize <= bytes.len() && signed.checked_add(word(4).ok()?)? == end;
        (fits && word(48).ok()? == pages && word(52).ok()? == signed).then_some(slots)
    };
    let slots = sizes().ok_or(Malformed("the signature's sizes don't match the file"))?;
    if uuid.checked_add(16).is_none_or(|end| end > PAGE.min(signed)) {
        return Err(Malformed("the UUID is not in the first page"));
    }
    Ok(Layout { signed, slots, pages, uuid })
}

pub(super) fn verify(bytes: &[u8], at: &Layout) -> Result<(), Malformed> {
    const SHORT: Malformed = Malformed("the signature is cut short");
    for page in 0..at.pages {
        let hash = Sha256::digest(page_of(bytes, at, page).ok_or(SHORT)?);
        if slot(at, page).and_then(|s| slice(bytes, s, HASH)) != Some(&hash[..]) {
            return Err(Malformed("a page doesn't match its hash"));
        }
    }
    let mut first = page_of(bytes, at, 0).ok_or(SHORT)?.to_vec();
    put(&mut first, at.uuid, &[0; 16]).ok_or(SHORT)?;
    let mut slots = slice(bytes, at.slots, at.pages.checked_mul(HASH).ok_or(SHORT)?).ok_or(SHORT)?.to_vec();
    put(&mut slots, 0, &Sha256::digest(&first)).ok_or(SHORT)?;
    if array(bytes, at.uuid) != Some(uuid(&slots)) {
        return Err(Malformed("the UUID doesn't match the pages"));
    }
    Ok(())
}
