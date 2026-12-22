//! JSON (RFC 8259), as much as the commands' output and `rok mcp` need: a value, a writer and a strict reader.

use std::fmt::{self, Write as _};

/// How deep arrays and objects may nest in what is read: the reader recurses, and nothing rok takes goes
/// deeper than a few levels.
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    /// As it is written, so that a number passed through stays the same.
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// In the order written. The reader refuses a name used twice.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn object<K: Into<String>>(fields: impl IntoIterator<Item = (K, Json)>) -> Json {
        Json::Object(fields.into_iter().map(|(name, value)| (name.into(), value)).collect())
    }

    pub fn strings<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Json {
        Json::Array(items.into_iter().map(|s| Json::String(s.into())).collect())
    }

    /// The field of an object; `None` if there is none, or this is no object.
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(n, _)| n == name).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Json::Object(_))
    }

    /// Whether this is a number without a fraction or an exponent.
    pub fn is_integer(&self) -> bool {
        matches!(self, Json::Number(n) if n.bytes().all(|b| b == b'-' || b.is_ascii_digit()))
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Json {
        Json::String(s.into())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Json {
        Json::String(s)
    }
}

impl From<bool> for Json {
    fn from(b: bool) -> Json {
        Json::Bool(b)
    }
}

impl From<usize> for Json {
    fn from(n: usize) -> Json {
        Json::Number(n.to_string())
    }
}

/// On one line: a line break in a string is written `\n`.
impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Number(n) => f.write_str(n),
            Json::String(s) => string(f, s),
            Json::Array(items) => {
                f.write_char('[')?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    item.fmt(f)?;
                }
                f.write_char(']')
            }
            Json::Object(fields) => {
                f.write_char('{')?;
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    string(f, name)?;
                    f.write_char(':')?;
                    value.fmt(f)?;
                }
                f.write_char('}')
            }
        }
    }
}

fn string(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_char('"')?;
    for part in s.split_inclusive(|c: char| c < ' ' || c == '"' || c == '\\') {
        let mut chars = part.chars();
        match chars.next_back() {
            Some(c) if c < ' ' || c == '"' || c == '\\' => {
                f.write_str(chars.as_str())?;
                match c {
                    '"' => f.write_str("\\\"")?,
                    '\\' => f.write_str("\\\\")?,
                    '\n' => f.write_str("\\n")?,
                    '\r' => f.write_str("\\r")?,
                    '\t' => f.write_str("\\t")?,
                    c => write!(f, "\\u{:04x}", u32::from(c))?,
                }
            }
            _ => f.write_str(part)?,
        }
    }
    f.write_char('"')
}

/// Why a text isn't JSON, and at which byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub at: usize,
    pub message: &'static str,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.at)
    }
}

impl std::error::Error for Error {}

/// Reads one value with nothing after it. Stricter than the RFC in two ways: an object may not use a name
/// twice, and nothing nests deeper than [`MAX_DEPTH`].
pub fn parse(text: &str) -> Result<Json, Error> {
    let mut p = Parser { text, at: 0 };
    let value = p.value(0)?;
    p.space();
    if p.peek().is_some() { Err(p.error("text after the value")) } else { Ok(value) }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn error(&self, message: &'static str) -> Error {
        Error { at: self.at, message }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let eaten = self.peek() == Some(byte);
        self.at += usize::from(eaten);
        eaten
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, Error> {
        self.space();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                for (word, value) in [("null", Json::Null), ("true", Json::Bool(true)), ("false", Json::Bool(false))] {
                    if self.text.as_bytes().get(self.at..).is_some_and(|rest| rest.starts_with(word.as_bytes())) {
                        self.at += word.len();
                        return Ok(value);
                    }
                }
                Err(self.error("expected a value"))
            }
        }
    }

    fn nested(&self, depth: usize) -> Result<usize, Error> {
        if depth < MAX_DEPTH { Ok(depth + 1) } else { Err(self.error("nested too deeply")) }
    }

    fn array(&mut self, depth: usize) -> Result<Json, Error> {
        let depth = self.nested(depth)?;
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.eat(b']') {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.space();
            if self.eat(b']') {
                return Ok(Json::Array(items));
            }
            if !self.eat(b',') {
                return Err(self.error("expected `,` or `]`"));
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, Error> {
        let depth = self.nested(depth)?;
        self.at += 1;
        let mut fields = Vec::new();
        self.space();
        if self.eat(b'}') {
            return Ok(Json::Object(fields));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a name in quotes"));
            }
            let name = self.string()?;
            self.space();
            if !self.eat(b':') {
                return Err(self.error("expected `:`"));
            }
            fields.push((name, self.value(depth)?));
            self.space();
            if self.eat(b'}') {
                break;
            }
            if !self.eat(b',') {
                return Err(self.error("expected `,` or `}`"));
            }
        }
        // Readers differ on which of two counts, so neither does.
        let mut names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(self.error("an object uses a name twice"));
        }
        Ok(Json::Object(fields))
    }

    fn digits(&mut self) -> Result<(), Error> {
        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.error("expected a digit"));
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Json, Error> {
        let start = self.at;
        self.eat(b'-');
        if self.eat(b'0') {
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("a number can't start with 0"));
            }
        } else {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            let _ = self.eat(b'+') || self.eat(b'-');
            self.digits()?;
        }
        Ok(Json::Number(self.text.get(start..self.at).unwrap_or_default().into()))
    }

    /// From its opening quote to after its closing one.
    fn string(&mut self) -> Result<String, Error> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let start = self.at;
            while matches!(self.peek(), Some(b) if b >= b' ' && b != b'"' && b != b'\\') {
                self.at += 1;
            }
            // Both ends are beside an ASCII byte, so on the edge of a character.
            out.push_str(self.text.get(start..self.at).unwrap_or_default());
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    out.push(self.escape()?);
                }
                Some(_) => return Err(self.error("a control character in a string")),
                None => return Err(self.error("a string without its closing quote")),
            }
        }
    }

    fn escape(&mut self) -> Result<char, Error> {
        let c = match self.peek() {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.at += 1;
                let high = self.hex()?;
                let code = if (0xD800..0xDC00).contains(&high) && self.eat(b'\\') && self.eat(b'u') {
                    let low = self.hex()?;
                    if !(0xDC00..0xE000).contains(&low) {
                        return Err(self.error("half of a surrogate pair"));
                    }
                    0x1_0000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                } else {
                    high
                };
                return char::from_u32(code).ok_or(self.error("half of a surrogate pair"));
            }
            _ => return Err(self.error("unknown escape")),
        };
        self.at += 1;
        Ok(c)
    }

    fn hex(&mut self) -> Result<u32, Error> {
        let mut n = 0;
        for _ in 0..4 {
            let digit = self.peek().and_then(|b| char::from(b).to_digit(16)).ok_or(self.error("expected four hex digits"))?;
            n = n * 16 + digit;
            self.at += 1;
        }
        Ok(n)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::testgen::Rng;

    #[test]
    fn reads_and_writes_every_kind_of_value() {
        let text = r#"{"a":[null,true,false,-1.5e+3,0,"é\"\\\n\u0001"],"b":{},"c":[]}"#;
        assert_eq!(parse(text).unwrap().to_string(), text);
        assert_eq!(parse(" [ 1 , 2 ] ").unwrap().to_string(), "[1,2]");
        assert_eq!(parse(r#""\ud83d\ude00\/\b\f""#).unwrap(), Json::from("😀/\u{8}\u{c}"));
    }

    #[test]
    fn refuses_what_is_not_json() {
        for text in [
            "",
            " ",
            "nul",
            "01",
            "-",
            "1.",
            "1e",
            ".5",
            "+1",
            "[1,]",
            "[1",
            "{\"a\"}",
            "{\"a\":1,}",
            "{a:1}",
            "{",
            "'a'",
            "\"",
            "\"\\",
            "\"\\u12",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "\"\\ud800\\n\"",
            "\"\n\"",
            "\"\\x\"",
            "1 2",
            "[]]",
            "NaN",
            "\u{feff}1",
            r#"{"a":1,"b":2,"a":3}"#,
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn nesting_is_limited() {
        let deep = |n: usize| "[".repeat(n) + &"]".repeat(n);
        assert!(parse(&deep(MAX_DEPTH)).is_ok());
        assert_eq!(parse(&deep(MAX_DEPTH + 1)).unwrap_err().message, "nested too deeply");
        assert!(parse(&"{\"a\":".repeat(1_000_000)).is_err());
    }

    const TEXT: &[&str] = &["", "a", "é", "😀", "\"", "\\", "\n", "\0", "\u{7f}", "\u{2028}", "../", "fmt"];

    /// A random value, with the names and values in `words` among its strings.
    pub(in crate::lsp) fn random(rng: &mut Rng, words: &[&str], depth: usize) -> Json {
        let text = |rng: &mut Rng| {
            if rng.chance(60) && !words.is_empty() {
                return rng.pick(words).to_string();
            }
            (0..rng.below(4)).map(|_| rng.pick(TEXT)).collect()
        };
        match rng.below(if depth == 0 { 4 } else { 6 }) {
            0 => Json::Null,
            1 => Json::Bool(rng.chance(50)),
            2 => Json::Number(rng.pick(&["0", "-1", "7", "2.5", "1e999", "99999999999999999999"]).into()),
            3 => Json::String(text(rng)),
            4 => Json::Array((0..rng.below(4)).map(|_| random(rng, words, depth - 1)).collect()),
            _ => {
                let mut fields: Vec<(String, Json)> = Vec::new();
                for _ in 0..rng.below(5) {
                    let name = text(rng);
                    if !fields.iter().any(|(n, _)| *n == name) {
                        fields.push((name, random(rng, words, depth - 1)));
                    }
                }
                Json::Object(fields)
            }
        }
    }

    #[test]
    fn what_is_written_reads_back_the_same_on_one_line() {
        let mut rng = Rng(0x0015_0A11);
        for _ in 0..5000 {
            let value = random(&mut rng, &[], 4);
            let text = value.to_string();
            assert!(!text.contains('\n'));
            assert_eq!(parse(&text).unwrap(), value, "{text}");
        }
    }

    #[test]
    fn random_bytes_and_damaged_json_never_panic() {
        let mut rng = Rng(0x00BA_D150);
        for _ in 0..20_000 {
            let mut bytes = if rng.chance(50) { random(&mut rng, &[], 4).to_string().into_bytes() } else { vec![b'"'; rng.below(40)] };
            for _ in 0..rng.below(4) {
                let at = rng.below(bytes.len());
                if let Some(b) = bytes.get_mut(at) {
                    *b = if rng.chance(50) {
                        rng.pick(&["{", "}", "[", "\"", "\\", ",", "u"]).as_bytes()[0]
                    } else {
                        rng.next().to_le_bytes()[0]
                    };
                }
            }
            let _ = parse(&String::from_utf8_lossy(&bytes));
        }
    }
}
