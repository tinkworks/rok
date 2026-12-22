//! JSON-RPC as the protocol frames it: a header with the length, then the message.

use std::io::{self, BufRead, Read as _, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cli::json::{self, Json};

pub(super) const PARSE_ERROR: i32 = -32700;
pub(super) const INVALID_REQUEST: i32 = -32600;
pub(super) const METHOD_NOT_FOUND: i32 = -32601;
pub(super) const INVALID_PARAMS: i32 = -32602;
pub(super) const NOT_INITIALIZED: i32 = -32002;
pub(super) const REQUEST_FAILED: i32 = -32803;
pub(super) const REQUEST_CANCELLED: i32 = -32800;

/// The longest message taken. A file is one message, and the compiler takes files under 4 GiB; a client that
/// says more than this is broken.
const LONGEST_MESSAGE: u64 = 1 << 30;
const LONGEST_HEADER: u64 = 8 << 10;

/// Set when the client no longer wants an answer.
#[derive(Clone, Debug, Default)]
pub(super) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub(super) fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub(super) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug)]
pub(super) enum Message {
    Request {
        id: Json,
        method: String,
        params: Json,
        cancel: Cancel,
    },
    Notification {
        method: String,
        params: Json,
    },
    /// The client's answer to a request of the server's, and the error in it.
    Response {
        error: Option<Json>,
    },
    /// Not a message. `id` is null if it can't be told.
    Bad {
        id: Json,
        code: i32,
        message: String,
    },
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The next message's bytes; `None` when the client is gone, also in the middle of one. An error is a header
/// that doesn't say where the next message starts, so nothing after it can be read.
pub(super) fn read_frame(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut header = input.take(LONGEST_HEADER);
    loop {
        let mut line = Vec::new();
        header.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            return if header.limit() == 0 { Err(invalid("a header that doesn't end")) } else { Ok(None) };
        }
        let line = line.trim_ascii();
        if line.is_empty() {
            break;
        }
        let field = std::str::from_utf8(line).ok().and_then(|l| l.split_once(':'));
        let (name, value) = field.ok_or_else(|| invalid("a header line without a `:`"))?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("Content-Length") {
            let n = value.parse::<u64>().ok().filter(|&n| n <= LONGEST_MESSAGE && length.is_none());
            length = Some(n.ok_or_else(|| invalid(format!("Content-Length: {value}: not one length of at most 1 GiB")))?);
        } else if name.eq_ignore_ascii_case("Content-Type") {
            let charset = value.to_ascii_lowercase().split_once("charset=").map(|(_, c)| c.trim_matches('"').to_string());
            if charset.is_some_and(|c| c != "utf-8" && c != "utf8") {
                return Err(invalid(format!("Content-Type: {value}: only utf-8 is read")));
            }
        }
    }
    let length = length.ok_or_else(|| invalid("a header without Content-Length"))?;
    // Memory grows with what comes, not with what the header promises.
    let mut body = Vec::new();
    input.take(length).read_to_end(&mut body)?;
    Ok((u64::try_from(body.len()).ok() == Some(length)).then_some(body))
}

pub(super) fn write_frame(output: &mut impl Write, message: &Json) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())
}

pub(super) fn parse(body: &[u8]) -> Message {
    let bad = |id: Json, code, message: String| Message::Bad { id, code, message };
    let Ok(text) = std::str::from_utf8(body) else { return bad(Json::Null, PARSE_ERROR, "not UTF-8".into()) };
    let parsed = json::parse(text).or_else(|e| {
        // A client whose strings are UTF-16 can hold half a character, and JSON can say so.
        with_whole_characters(text).map_or(Err(e), |text| json::parse(&text))
    });
    let mut message = match parsed {
        Ok(Json::Object(fields)) => fields,
        Ok(_) => return bad(Json::Null, INVALID_REQUEST, "a message is one object".into()),
        Err(e) => return bad(Json::Null, PARSE_ERROR, e.to_string()),
    };
    let mut take = |name: &str| message.iter_mut().find(|(n, _)| n == name).map(|(_, value)| std::mem::replace(value, Json::Null));
    let version = take("jsonrpc");
    let (id, method, params) = (take("id"), take("method"), take("params"));
    let known = id.clone().filter(|id| id.is_integer() || id.as_str().is_some());
    if version.as_ref().and_then(Json::as_str) != Some("2.0") {
        return bad(known.unwrap_or(Json::Null), INVALID_REQUEST, "`jsonrpc` is not \"2.0\"".into());
    }
    let params = match params {
        None => Json::Null,
        Some(params @ (Json::Null | Json::Object(_) | Json::Array(_))) => params,
        Some(_) => return bad(known.unwrap_or(Json::Null), INVALID_REQUEST, "`params` is no object".into()),
    };
    match (method, id, known) {
        (Some(Json::String(method)), None, _) => Message::Notification { method, params },
        (Some(Json::String(method)), Some(_), Some(id)) => Message::Request { id, method, params, cancel: Cancel::default() },
        // An answer to a message the server couldn't have sent has a null id.
        (None, Some(_), _) => Message::Response { error: take("error") },
        (_, _, known) => bad(known.unwrap_or(Json::Null), INVALID_REQUEST, "no `method`, or an `id` that is no number or string".into()),
    }
}

/// The JSON with U+FFFD for each `\uD800` to `\uDFFF` that isn't one of a pair; `None` if there is none. It is
/// one UTF-16 unit, or three bytes, as what it stands for, so positions stay right.
fn with_whole_characters(text: &str) -> Option<String> {
    let unit = |at: usize| {
        let hex = text.get(at..)?.strip_prefix("\\u")?.get(..4)?;
        u32::from_str_radix(hex, 16).ok()
    };
    let mut out = String::new();
    let (mut from, mut at) = (0usize, 0usize);
    while let Some(next) = text.get(at..)?.find('\\') {
        at = at.checked_add(next)?;
        let after = at.checked_add(6)?;
        at = match unit(at) {
            Some(0xD800..0xDC00) if matches!(unit(after), Some(0xDC00..0xE000)) => after.checked_add(6)?,
            Some(0xD800..0xE000) => {
                out.push_str(text.get(from..at)?);
                out.push('\u{fffd}');
                from = after;
                after
            }
            // The backslash and what it escapes, which may be another.
            _ => at.checked_add(1)?.checked_add(text.get(at.checked_add(1)?..)?.chars().next()?.len_utf8())?,
        };
    }
    (from > 0).then(|| out + text.get(from..).unwrap_or_default())
}

pub(super) fn answer(id: Json, result: Json) -> Json {
    Json::object([("jsonrpc", "2.0".into()), ("id", id), ("result", result)])
}

pub(super) fn error(id: Json, code: i32, message: &str) -> Json {
    let error = Json::object([("code", Json::Number(code.to_string())), ("message", message.into())]);
    Json::object([("jsonrpc", "2.0".into()), ("id", id), ("error", error)])
}

pub(super) fn notification(method: &str, params: Json) -> Json {
    Json::object([("jsonrpc", "2.0".into()), ("method", method.into()), ("params", params)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testgen::Rng;

    fn frames(mut input: &[u8]) -> Vec<Result<Option<String>, io::ErrorKind>> {
        let mut out = Vec::new();
        loop {
            let frame = read_frame(&mut input).map(|f| f.map(|b| String::from_utf8_lossy(&b).into_owned())).map_err(|e| e.kind());
            let more = matches!(frame, Ok(Some(_)));
            out.push(frame);
            if !more {
                return out;
            }
        }
    }

    #[test]
    fn frames_are_read_until_the_client_is_gone() {
        let some = |s: &str| Ok(Some(s.to_string()));
        assert_eq!(frames(b""), [Ok(None)]);
        assert_eq!(frames(b"Content-Length: 2\r\n\r\n{}Content-Length: 0\r\n\r\n"), [some("{}"), some(""), Ok(None)]);
        let typed = "content-length:4\r\nContent-Type: application/vscode-jsonrpc; charset=utf8\r\nX: y\r\n\r\n\"é\"";
        assert_eq!(frames(typed.as_bytes()), [some("\"é\""), Ok(None)]);
        // Gone in the middle of a message, or of its header.
        for cut in 1..typed.len() {
            assert_eq!(frames(&typed.as_bytes()[..cut]), [Ok(None)], "{cut}");
        }
        for bad in [
            "\r\n{}",
            "Content-Length: x\r\n\r\n",
            "Content-Length: -1\r\n\r\n",
            "Content-Length: 1073741825\r\n\r\n",
            "Content-Length: 99999999999999999999999\r\n\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n\r\na",
            "{}\r\n\r\n",
            "Content-Length: 1\r\nContent-Type: text/plain; charset=latin1\r\n\r\na",
            &"x".repeat(9000),
        ] {
            assert_eq!(frames(bad.as_bytes()), [Err(io::ErrorKind::InvalidData)], "{bad}");
        }
    }

    #[test]
    fn what_is_no_message_says_why_and_for_which_request() {
        for (body, expected_id, expected) in [
            ("{", "null", PARSE_ERROR),
            ("[]", "null", INVALID_REQUEST),
            ("{}", "null", INVALID_REQUEST),
            (r#"{"id":1,"method":"m"}"#, "1", INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":1.5,"method":"m"}"#, "null", INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":null,"method":"m"}"#, "null", INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":"a","method":7}"#, "\"a\"", INVALID_REQUEST),
            (r#"{"jsonrpc":"2.0","id":"a","method":"m","params":7}"#, "\"a\"", INVALID_REQUEST),
        ] {
            let Message::Bad { id, code, .. } = parse(body.as_bytes()) else { panic!("{body}") };
            assert_eq!((id.to_string().as_str(), code), (expected_id, expected), "{body}");
        }
        assert!(matches!(parse(b"\xFF"), Message::Bad { code: PARSE_ERROR, .. }));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","method":"m"}"#), Message::Notification { params: Json::Null, .. }));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":"1","result":null}"#), Message::Response { error: None }));
        assert!(matches!(parse(br#"{"jsonrpc":"2.0","id":null,"error":{}}"#), Message::Response { error: Some(_) }));
    }

    #[test]
    fn half_a_character_is_read_as_one_unit() {
        let read = |s: &str| {
            let body = format!(r#"{{"jsonrpc":"2.0","method":"{s}"}}"#);
            match parse(body.as_bytes()) {
                Message::Notification { method, .. } => Some(method),
                _ => None,
            }
        };
        assert_eq!(read(r"a\ud83db").as_deref(), Some("a\u{fffd}b"));
        assert_eq!(read(r"\ude00\ud83d\ude00\ud83d").as_deref(), Some("\u{fffd}😀\u{fffd}"));
        assert_eq!(read(r"\ud83d\ud83d\ude00").as_deref(), Some("\u{fffd}😀"));
        // An escaped backslash before a `u` is no escape.
        assert_eq!(read(r"\\ud83d\ud83d").as_deref(), Some("\\ud83d\u{fffd}"));
        assert_eq!(read(r"\ud83d\x"), None);
        assert_eq!(read(r"\ud83"), None);
    }

    #[test]
    fn random_bytes_never_panic() {
        const PIECES: &[&str] = &["\\", "\\u", "d83d", "\\ud83d", "\\ude00", "\"", "é", "{", "Content-Length: 3\r\n", "\r\n", ":", "a"];
        let mut rng = Rng(0x000F_4A3E);
        for _ in 0..20_000 {
            let text: String = (0..rng.below(12)).map(|_| rng.pick(PIECES)).collect();
            frames(text.as_bytes());
            let _ = parse(text.as_bytes());
            let _ = parse(format!(r#"{{"jsonrpc":"2.0","method":"{text}"}}"#).as_bytes());
        }
    }
}
