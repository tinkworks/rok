//! Monitoring that is always on (#15): what one build did, and counters that another process of the same user
//! can read while this one runs. The design, the file format and what is still open are in docs/monitor.md.
//!
//! Only counts, times and names go in, never a value from a program, and nothing listens on a network.

mod build;
#[cfg(unix)]
mod live;
mod snapshot;

pub use build::{BuildRecord, Phase, PhaseTime, Recorder};
#[cfg(unix)]
pub use live::{Listing, Publisher, ReadError, default_folder, list, read};
pub use snapshot::{FORMAT, Malformed, Process, Row, Snapshot, Unit};

/// Appends `s` as a JSON string.
fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Appends `items` as a JSON list, each written by `item`.
fn json_list<T>(out: &mut String, items: impl IntoIterator<Item = T>, mut item: impl FnMut(&mut String, T)) {
    out.push('[');
    for (i, x) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        item(out, x);
    }
    out.push(']');
}

fn nanos(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_string_escapes_what_it_must() {
        let mut out = String::new();
        json_string(&mut out, "a\"b\\c\n\u{1b}é");
        assert_eq!(out, r#""a\"b\\c\u000a\u001bé""#);
    }
}
