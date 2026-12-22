//! What a running process shows of itself, and its bytes: docs/monitor.md, "The file".
//!
//! The bytes come from a file that is being written while it is read, so nothing in them is trusted before the
//! checksum fits, and every length is checked after it.

use std::fmt::{self, Write as _};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{json_list, json_string, nanos};

/// The version of the file format. A reader refuses any other.
pub const FORMAT: u32 = 1;

const MAGIC: &[u8; 8] = b"rok-live";
/// The magic and the version, in every version; then the version's own.
pub(super) const HEADER: usize = 16;
/// Room for one snapshot. The file has two, written in turn.
pub(super) const SLOT: usize = 16 << 10;
/// A checksum and a length come before a slot's body.
const SLOT_HEAD: usize = 12;
/// The body without its phase and rows: sequence, pid, kind, four times, rows left out, rows.
const FIXED: usize = 8 + 4 + 1 + 4 * 8 + 4 + 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Process {
    Compiler,
    /// A compiled program.
    Program,
}

impl Process {
    pub fn name(self) -> &'static str {
        match self {
            Process::Compiler => "compiler",
            Process::Program => "program",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Count,
    Nanoseconds,
}

/// One counter. The name is a phase's, a query kind's or a definition's, never a value from a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// At most 255 bytes are kept.
    pub name: String,
    pub unit: Unit,
    pub value: u64,
}

/// A process at one moment, all of it from the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Filled in when it is published.
    pub pid: u32,
    pub process: Process,
    /// What it is doing; empty between phases.
    pub phase: String,
    /// When the process or build started, and when this was taken, in nanoseconds since 1970.
    pub started: u64,
    pub taken: u64,
    /// The time since the start and in this phase, from a clock that doesn't jump.
    pub elapsed: Duration,
    pub in_phase: Duration,
    pub rows: Vec<Row>,
    /// Rows that found no room, counted when it is published.
    pub left_out: u32,
}

/// Why bytes are not a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// The process has made its file and published nothing yet.
    Empty,
    /// Written by a rok with another format.
    Version(u32),
    /// Not such a file, or no slot of it is whole.
    Damaged,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Malformed::Empty => write!(f, "nothing published yet"),
            Malformed::Version(v) => write!(f, "written in format {v}, and this rok reads format {FORMAT}"),
            Malformed::Damaged => write!(f, "damaged"),
        }
    }
}

impl std::error::Error for Malformed {}

pub(super) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, nanos)
}

/// 64-bit FNV-1a: it has to notice a half-written slot, not an attacker, and be a few lines in the runtime too.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The most of `s` that fits in 255 bytes.
fn short(s: &str) -> &str {
    &s[..s.floor_char_boundary(usize::from(u8::MAX))]
}

fn put_name(out: &mut Vec<u8>, s: &str) {
    let s = short(s);
    out.push(u8::try_from(s.len()).unwrap_or(u8::MAX));
    out.extend_from_slice(s.as_bytes());
}

pub(super) fn header() -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&FORMAT.to_le_bytes());
    h
}

/// Where the snapshot with this number goes in the file.
pub(super) fn slot_at(sequence: u64) -> usize {
    if sequence.is_multiple_of(2) { HEADER } else { HEADER + SLOT }
}

impl Snapshot {
    /// Writes a slot into `out`, over what it held. Rows that don't fit are left out and counted.
    pub(super) fn encode(&self, pid: u32, sequence: u64, out: &mut Vec<u8>) {
        let row_size = |r: &Row| short(&r.name).len().saturating_add(10);
        let mut room = SLOT - SLOT_HEAD - FIXED - 1 - short(&self.phase).len();
        let fit = self.rows.iter().take_while(|r| room.checked_sub(row_size(r)).inspect(|&left| room = left).is_some()).count();
        let left_out = u32::try_from(self.rows.len().saturating_sub(fit)).unwrap_or(u32::MAX).saturating_add(self.left_out);
        out.clear();
        out.extend_from_slice(&[0; SLOT_HEAD]);
        out.extend_from_slice(&sequence.to_le_bytes());
        out.extend_from_slice(&pid.to_le_bytes());
        out.push(match self.process {
            Process::Compiler => 0,
            Process::Program => 1,
        });
        for t in [self.started, self.taken, nanos(self.elapsed), nanos(self.in_phase)] {
            out.extend_from_slice(&t.to_le_bytes());
        }
        out.extend_from_slice(&left_out.to_le_bytes());
        // A slot holds fewer rows than a `u32` counts.
        out.extend_from_slice(&u32::try_from(fit).unwrap_or(0).to_le_bytes());
        put_name(out, &self.phase);
        for r in &self.rows[..fit] {
            out.push(match r.unit {
                Unit::Count => 0,
                Unit::Nanoseconds => 1,
            });
            out.extend_from_slice(&r.value.to_le_bytes());
            put_name(out, &r.name);
        }
        let len = u32::try_from(out.len().saturating_sub(SLOT_HEAD)).unwrap_or(0);
        out[8..12].copy_from_slice(&len.to_le_bytes());
        let sum = checksum(&out[8..]);
        out[..8].copy_from_slice(&sum.to_le_bytes());
    }

    /// The newest whole snapshot in a file's bytes.
    pub(super) fn decode(file: &[u8]) -> Result<Snapshot, Malformed> {
        let Some((header, slots)) = file.split_at_checked(HEADER) else {
            // Its writer makes it empty and then writes the header.
            return Err(if file.is_empty() { Malformed::Empty } else { Malformed::Damaged });
        };
        let mut h = Bytes(header);
        if h.take(8) != Some(MAGIC) {
            return Err(Malformed::Damaged);
        }
        match h.u32() {
            Some(FORMAT) => {}
            Some(v) => return Err(Malformed::Version(v)),
            None => return Err(Malformed::Damaged),
        }
        if slots.is_empty() {
            return Err(Malformed::Empty);
        }
        let (a, b) = slots.split_at(slots.len().min(SLOT));
        let newest = [a, b].into_iter().filter_map(decode_slot).max_by_key(|(sequence, _)| *sequence);
        newest.map(|(_, s)| s).ok_or(Malformed::Damaged)
    }

    /// For people. Control characters in a name are escaped: the file may hold anything.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let phase = if self.phase.is_empty() { "between phases" } else { &self.phase };
        let _ = writeln!(
            out,
            "{} {}  running {:.2?}  {} for {:.2?}",
            self.process.name(),
            self.pid,
            self.elapsed,
            phase.escape_debug(),
            self.in_phase
        );
        for r in &self.rows {
            let value = match r.unit {
                Unit::Count => r.value.to_string(),
                Unit::Nanoseconds => format!("{:.2?}", Duration::from_nanos(r.value)),
            };
            let _ = writeln!(out, "  {value:>12}  {}", r.name.escape_debug());
        }
        if self.left_out > 0 {
            let _ = writeln!(out, "  and {} more counters that found no room", self.left_out);
        }
        out
    }

    pub fn json(&self) -> String {
        let mut out = format!("{{\"format\":{FORMAT},\"pid\":{},\"process\":\"{}\",\"phase\":", self.pid, self.process.name());
        json_string(&mut out, &self.phase);
        let _ = write!(
            out,
            ",\"started_unix_ms\":{},\"taken_unix_ms\":{},\"elapsed_ns\":{},\"in_phase_ns\":{},\"left_out\":{},\"rows\":",
            // Nanoseconds since 1970 are more than JavaScript's numbers hold exactly.
            self.started / 1_000_000,
            self.taken / 1_000_000,
            nanos(self.elapsed),
            nanos(self.in_phase),
            self.left_out
        );
        json_list(&mut out, &self.rows, |out, r| {
            out.push_str("{\"name\":");
            json_string(out, &r.name);
            let unit = match r.unit {
                Unit::Count => "count",
                Unit::Nanoseconds => "ns",
            };
            let _ = write!(out, ",\"unit\":\"{unit}\",\"value\":{}}}", r.value);
        });
        out.push('}');
        out
    }
}

fn decode_slot(slot: &[u8]) -> Option<(u64, Snapshot)> {
    let mut b = Bytes(slot);
    let sum = b.u64()?;
    let len = usize::try_from(b.u32()?).ok()?;
    if checksum(slot.get(8..SLOT_HEAD.checked_add(len)?)?) != sum {
        return None;
    }
    let mut b = Bytes(b.take(len)?);
    let sequence = b.u64()?;
    let pid = b.u32()?;
    let process = match b.u8()? {
        0 => Process::Compiler,
        1 => Process::Program,
        _ => return None,
    };
    let (started, taken) = (b.u64()?, b.u64()?);
    let (elapsed, in_phase) = (Duration::from_nanos(b.u64()?), Duration::from_nanos(b.u64()?));
    let left_out = b.u32()?;
    let count = b.u32()?;
    let phase = b.name()?;
    // Not reserved by `count`, which could be anything: each row needs its bytes to be there.
    let mut rows = Vec::new();
    for _ in 0..count {
        let unit = match b.u8()? {
            0 => Unit::Count,
            1 => Unit::Nanoseconds,
            _ => return None,
        };
        let value = b.u64()?;
        rows.push(Row { name: b.name()?, unit, value });
    }
    Some((sequence, Snapshot { pid, process, phase, started, taken, elapsed, in_phase, rows, left_out }))
}

/// Bytes not read yet.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.array().map(u8::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn name(&mut self) -> Option<String> {
        let len = usize::from(self.u8()?);
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A snapshot in which every number says which one it is.
    pub(crate) fn numbered(n: u64) -> Snapshot {
        let row = |i: u64| Row {
            name: format!("counter {i}"),
            unit: if i.is_multiple_of(2) { Unit::Count } else { Unit::Nanoseconds },
            value: n,
        };
        Snapshot {
            pid: 7,
            process: Process::Compiler,
            phase: "check".into(),
            started: n,
            taken: n,
            elapsed: Duration::from_nanos(n),
            in_phase: Duration::from_nanos(n),
            rows: (0..40).map(row).collect(),
            left_out: 0,
        }
    }

    /// A file after these snapshots were published in turn.
    fn file(snapshots: &[Snapshot]) -> Vec<u8> {
        let mut file = header().to_vec();
        let mut slot = Vec::new();
        for (i, s) in snapshots.iter().enumerate() {
            s.encode(s.pid, i as u64, &mut slot);
            write_at(&mut file, slot_at(i as u64), &slot);
        }
        file
    }

    fn write_at(file: &mut Vec<u8>, at: usize, bytes: &[u8]) {
        file.resize(file.len().max(at + bytes.len()), 0);
        file[at..at + bytes.len()].copy_from_slice(bytes);
    }

    #[test]
    fn the_newest_snapshot_comes_back_whole() {
        let all: Vec<_> = (0..5).map(numbered).collect();
        for n in 1..=all.len() {
            assert_eq!(Snapshot::decode(&file(&all[..n])), Ok(all[n - 1].clone()));
        }
    }

    #[test]
    fn the_bytes_of_format_1_stay_as_they_are() {
        let row = Row { name: "ab".into(), unit: Unit::Nanoseconds, value: 9 };
        let s = Snapshot { rows: vec![row], phase: "p".into(), left_out: 3, ..numbered(1) };
        let bytes = file(&[s]);
        let mut expected = b"rok-live\x01\0\0\0\0\0\0\0".to_vec();
        let mut body = vec![67, 0, 0, 0];
        body.extend([0; 8]);
        body.extend([7, 0, 0, 0, 0]);
        (0..4).for_each(|_| body.extend([1, 0, 0, 0, 0, 0, 0, 0]));
        body.extend([3, 0, 0, 0, 1, 0, 0, 0, 1, b'p', 1, 9, 0, 0, 0, 0, 0, 0, 0, 2, b'a', b'b']);
        expected.extend(checksum(&body).to_le_bytes());
        expected.extend(&body);
        assert_eq!(bytes, expected);
        assert_eq!(checksum(b"a"), 0xaf63_dc4c_8601_ec8c, "FNV-1a's published value");
    }

    /// A write that stopped, or is seen, at any byte: the slot holds the start of the new one and the end of the old.
    #[test]
    fn a_torn_write_shows_the_snapshot_before_it_or_the_new_one() {
        let two = file(&[numbered(1), numbered(2)]);
        let (mut slot, new) = (Vec::new(), numbered(0x0303_0303_0303_0303));
        new.encode(7, 2, &mut slot);
        for cut in 0..=slot.len() {
            for from_the_end in [false, true] {
                let mut torn = two.clone();
                let part = if from_the_end { cut..slot.len() } else { 0..cut };
                write_at(&mut torn, slot_at(2) + part.start, &slot[part.clone()]);
                // The bytes left out may be the same in both.
                let whole = torn[slot_at(2)..].starts_with(&slot);
                let expected = if whole { new.clone() } else { numbered(2) };
                assert_eq!(Snapshot::decode(&torn), Ok(expected), "{part:?}");
            }
        }
    }

    #[test]
    fn a_torn_first_write_is_damage_not_numbers() {
        let whole = file(&[numbered(1)]);
        for len in 1..whole.len() {
            let expected = if len == HEADER { Malformed::Empty } else { Malformed::Damaged };
            assert_eq!(Snapshot::decode(&whole[..len]), Err(expected), "{len}");
        }
        assert_eq!(Snapshot::decode(&[]), Err(Malformed::Empty));
    }

    #[test]
    fn another_version_or_another_file_is_refused() {
        let mut bytes = file(&[numbered(1)]);
        bytes[8] = 2;
        assert_eq!(Snapshot::decode(&bytes), Err(Malformed::Version(2)));
        bytes[0] = b'x';
        assert_eq!(Snapshot::decode(&bytes), Err(Malformed::Damaged));
    }

    /// With a right checksum too: the reader must not trust a length for it.
    #[test]
    fn a_changed_byte_never_panics() {
        let whole = file(&[Snapshot { rows: numbered(1).rows[..2].to_vec(), ..numbered(1) }]);
        for at in HEADER + 8..whole.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut bytes = whole.clone();
                bytes[at] = value;
                let changed = bytes != whole;
                assert_eq!(Snapshot::decode(&bytes).is_err(), changed);
                let sum = checksum(&bytes[HEADER + 8..]);
                bytes[HEADER..HEADER + 8].copy_from_slice(&sum.to_le_bytes());
                let _ = Snapshot::decode(&bytes);
            }
        }
    }

    #[test]
    fn rows_without_room_are_counted() {
        let mut s = numbered(1);
        s.rows = (0..500).map(|_| Row { name: "é".repeat(200), unit: Unit::Count, value: 1 }).collect();
        let read = Snapshot::decode(&file(&[s])).unwrap();
        assert_eq!(read.rows.len() + read.left_out as usize, 500);
        assert!(read.rows.len() > 50, "{}", read.rows.len());
        assert_eq!(read.rows[0].name, "é".repeat(127), "cut between two characters");
        assert!(read.text().contains("more counters that found no room"));
    }

    #[test]
    fn text_and_json() {
        let mut s = Snapshot { started: 3_999_999, taken: 4_000_000, ..numbered(1500) };
        s.rows.truncate(2);
        s.rows[1].name = "a\u{1b}[31m\"".into();
        let text = "compiler 7  running 1.50µs  check for 1.50µs\n          1500  counter 0\n        1.50µs  a\\u{1b}[31m\\\"\n";
        assert_eq!(s.text(), text);
        assert_eq!(
            s.json(),
            "{\"format\":1,\"pid\":7,\"process\":\"compiler\",\"phase\":\"check\",\"started_unix_ms\":3,\
             \"taken_unix_ms\":4,\"elapsed_ns\":1500,\"in_phase_ns\":1500,\"left_out\":0,\"rows\":[\
             {\"name\":\"counter 0\",\"unit\":\"count\",\"value\":1500},\
             {\"name\":\"a\\u001b[31m\\\"\",\"unit\":\"ns\",\"value\":1500}]}"
        );
    }
}
