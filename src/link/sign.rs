//! The ad-hoc code signature that arm64 macOS asks of every executable: SHA-256 of each 4 KiB page, in a
//! code directory at the file's end. No certificate and no secret. Flagged as `ld` flags its own, so
//! `codesign` may replace it. With entitlements it is what `codesign` writes for them: more blobs after the code
//! directory, which holds their hashes in the slots before the first page's.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use sha2::{Digest, Sha256};

use super::Malformed;
use super::bytes::{array, be32, put, slice, slice_mut};
use super::entitlements::Entitlements;

/// What the signature hashes at a time, whatever the size of a page of memory.
pub(super) const PAGE: u32 = 4096;
const HASH: u32 = 32;

const SUPER_BLOB: u32 = 0xfade_0cc0;
const CODE_DIRECTORY: u32 = 0xfade_0c02;
/// The super blob's header, and an entry of it: a blob's kind and where it is.
const HEAD: u32 = 12;
const ENTRY: u32 = 8;
/// The code directory's fixed fields, at version 0x20400.
const DIRECTORY_HEAD: u32 = 88;
const VERSION: u32 = 0x2_0400;
/// Ad hoc, and made by a linker, which lets `codesign` replace it unasked.
const BY_LINKER: u32 = 0x2_0002;
/// Ad hoc. A signature with entitlements isn't replaced unasked, as they would be lost.
const AD_HOC: u32 = 0x2;
/// SHA-256, 32 bytes a hash, for no platform, 2^12 bytes a page.
const HASHES: u32 = 0x2002_000c;

/// The blobs of a signature with entitlements, after the code directory: their kinds and first words. The
/// requirements are none, and the certificates' blob is empty.
const BLOBS: [(u32, u32); 4] = [(REQUIREMENTS, 0xfade_0c01), (XML, 0xfade_7171), (DER, 0xfade_7172), (0x1_0000, 0xfade_0b01)];
/// Those that have a slot, whose number, counted back from the first page's, is the kind.
const REQUIREMENTS: u32 = 2;
const XML: u32 = 5;
const DER: u32 = 7;
/// How many slots there are before the first page's. The rest, for an app's other files, are zeros.
const SPECIAL: u32 = 7;

/// The blobs that entitlements add, in the order of `BLOBS`. None without any.
pub(super) fn blobs(entitlements: &Entitlements) -> Option<Vec<Vec<u8>>> {
    if entitlements.is_empty() {
        return Some(Vec::new());
    }
    let contents = [0u32.to_be_bytes().to_vec(), entitlements.xml().into_bytes(), entitlements.der(), Vec::new()];
    let blob = |((_, magic), content): (&(u32, u32), Vec<u8>)| {
        let size = u32::try_from(content.len()).ok()?.checked_add(8)?;
        Some([&magic.to_be_bytes(), &size.to_be_bytes(), content.as_slice()].concat())
    };
    BLOBS.iter().zip(contents).map(blob).collect()
}

/// Where the code directory starts in the signature, and how many slots it has before the first page's.
fn shape(blobs: usize) -> Option<(u32, u32)> {
    let entries = u32::try_from(blobs).ok()?.checked_add(1)?;
    Some((entries.checked_mul(ENTRY)?.checked_add(HEAD)?, if blobs == 0 { 0 } else { SPECIAL }))
}

/// Where the parts of a signature are in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    /// The bytes before the signature: what it signs.
    pub(super) signed: u32,
    pub(super) slots: u32,
    pub(super) pages: u32,
    /// The UUID, in the first page, made from the hashes.
    pub(super) uuid: u32,
    /// How many slots there are before the first page's: none without entitlements.
    special: u32,
}

/// Bytes the signature of a file of `signed` bytes takes.
pub(super) fn size(signed: u32, identifier: &str, blobs: &[Vec<u8>]) -> Option<u32> {
    let pages = slots_at(identifier, blobs)?.checked_add(signed.div_ceil(PAGE).checked_mul(HASH)?)?;
    blobs.iter().try_fold(pages, |end, blob| end.checked_add(u32::try_from(blob.len()).ok()?))
}

/// Where the first page's hash is in the signature.
fn slots_at(identifier: &str, blobs: &[Vec<u8>]) -> Option<u32> {
    let id = u32::try_from(identifier.len()).ok()?.checked_add(1)?;
    let (directory, special) = shape(blobs.len())?;
    directory.checked_add(DIRECTORY_HEAD)?.checked_add(id)?.checked_add(special.checked_mul(HASH)?)
}

/// What a signature says besides the pages' hashes.
pub(super) struct Says<'a> {
    pub(super) identifier: &'a str,
    /// The size of the executable segment, which starts the file.
    pub(super) text: u32,
    pub(super) blobs: &'a [Vec<u8>],
    pub(super) threads: usize,
}

/// Writes the signature's header at `signed`, and hashes everything before it.
pub(super) fn write(bytes: &mut [u8], signed: u32, uuid: u32, says: &Says<'_>) -> Option<()> {
    let Says { identifier, text, blobs, threads } = *says;
    let slots = slots_at(identifier, blobs)?;
    let pages = signed.div_ceil(PAGE);
    let total = size(signed, identifier, blobs)?;
    let (directory, special) = shape(blobs.len())?;
    let directory_size = slots.checked_add(pages.checked_mul(HASH)?)?.checked_sub(directory)?;
    let flags = if blobs.is_empty() { BY_LINKER } else { AD_HOC };
    let mut head = Vec::with_capacity(slots as usize);
    let mut put32 = |words: &[u32]| head.extend(words.iter().flat_map(|w| w.to_be_bytes()));
    put32(&[SUPER_BLOB, total, u32::try_from(blobs.len()).ok()?.checked_add(1)?, 0, directory]);
    let mut at = directory.checked_add(directory_size)?;
    for ((kind, _), blob) in BLOBS.iter().zip(blobs) {
        put32(&[*kind, at]);
        put(bytes, signed.checked_add(at)?, blob)?;
        at = at.checked_add(u32::try_from(blob.len()).ok()?)?;
    }
    put32(&[CODE_DIRECTORY, directory_size, VERSION, flags]);
    put32(&[slots.checked_sub(directory)?, DIRECTORY_HEAD, special, pages, signed, HASHES]);
    // Not used: spare2, scatter, team, spare3 and a 64-bit limit. Then the executable segment: base,
    // size, and that it is a main program's.
    put32(&[0, 0, 0, 0, 0, 0, 0, 0, 0, text, 0, 1]);
    head.extend_from_slice(identifier.as_bytes());
    head.push(0);
    for slot in (1..=special).rev() {
        let blob = BLOBS.iter().zip(blobs).find(|((kind, _), _)| *kind == slot);
        head.extend_from_slice(&blob.map_or([0; HASH as usize], |(_, blob)| Sha256::digest(blob).into()));
    }
    put(bytes, signed, &head)?;

    let layout = Layout { signed, slots: signed.checked_add(slots)?, pages, uuid, special };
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
fn slot(at: &Layout, page: u32) -> Option<u32> {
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
    const SHORT: Malformed = Malformed("the signature is cut short");
    let word = |at: u32| signed.checked_add(at).and_then(|at| be32(bytes, at)).ok_or(SHORT);
    let count = word(8)?;
    let (blobs, flags) = if count == 1 { (&[][..], BY_LINKER) } else { (&BLOBS[..], AD_HOC) };
    let (directory, special) = shape(blobs.len()).ok_or(SHORT)?;
    let of = |at: u32| directory.checked_add(at).ok_or(SHORT).and_then(word);
    let head = [word(0)?, word(12)?, word(16)?, of(0)?, of(8)?, of(12)?, of(20)?, of(24)?, of(36)?];
    let entries = u32::try_from(blobs.len()).ok().and_then(|n| n.checked_add(1));
    if entries != Some(count) || head != [SUPER_BLOB, 0, directory, CODE_DIRECTORY, VERSION, flags, DIRECTORY_HEAD, special, HASHES] {
        return Err(Malformed("the signature is not one rok writes"));
    }
    let pages = signed.div_ceil(PAGE);
    let sizes = || {
        let slots = signed.checked_add(directory)?.checked_add(of(16).ok()?)?;
        // The slots before the pages' are in the directory too.
        of(16).ok()?.checked_sub(special.checked_mul(HASH)?)?.checked_sub(DIRECTORY_HEAD)?;
        let mut end = slots.checked_add(pages.checked_mul(HASH)?)?;
        let whole = signed.checked_add(directory)?.checked_add(of(4).ok()?)? == end;
        for (entry, (kind, magic)) in (HEAD.checked_add(ENTRY)?..).step_by(ENTRY as usize).zip(blobs) {
            let known = word(entry).ok()? == *kind && signed.checked_add(word(entry.checked_add(4)?).ok()?)? == end;
            if !known || be32(bytes, end)? != *magic {
                return None;
            }
            end = end.checked_add(be32(bytes, end.checked_add(4)?)?.max(8))?;
        }
        let fits = whole && end as usize <= bytes.len() && signed.checked_add(word(4).ok()?)? == end;
        (fits && of(28).ok()? == pages && of(32).ok()? == signed).then_some(slots)
    };
    let slots = sizes().ok_or(Malformed("the signature's sizes don't match the file"))?;
    if uuid.checked_add(16).is_none_or(|end| end > PAGE.min(signed)) {
        return Err(Malformed("the UUID is not in the first page"));
    }
    Ok(Layout { signed, slots, pages, uuid, special })
}

/// Checks the slots before the pages': each has its blob's hash, or is zero.
fn verify_blobs(bytes: &[u8], at: &Layout) -> Option<bool> {
    let mut start = at.slots.checked_add(at.pages.checked_mul(HASH)?)?;
    let mut hashes = [[0; HASH as usize]; SPECIAL as usize];
    for (kind, _) in BLOBS {
        let size = be32(bytes, start.checked_add(4)?)?;
        if let Some(hash) = hashes.iter_mut().rev().nth(kind.checked_sub(1)? as usize) {
            *hash = Sha256::digest(slice(bytes, start, size)?).into();
        }
        start = start.checked_add(size)?;
    }
    let slots = at.slots.checked_sub(SPECIAL.checked_mul(HASH)?)?;
    Some(slice(bytes, slots, SPECIAL.checked_mul(HASH)?)? == hashes.as_flattened())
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
    if at.special > 0 && !verify_blobs(bytes, at).ok_or(SHORT)? {
        return Err(Malformed("the entitlements don't match their hashes"));
    }
    Ok(())
}
