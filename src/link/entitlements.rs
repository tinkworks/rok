//! What a program asks the system to let it do, as its signature holds it: a property list in XML, and the same
//! in DER, which newer systems read. Both are what `codesign` writes for that property list.
#![deny(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fmt;

/// The value of an entitlement. A property list can hold more, which none of the system's needs so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entitlement {
    Bool(bool),
    Integer(i64),
    Text(String),
    List(Vec<String>),
}

/// A program's entitlements, by name. macOS kills a program with an ad-hoc signature that has a restricted one, or
/// one it doesn't know. The linker can't tell which those are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entitlements(BTreeMap<String, Entitlement>);

/// An entitlement without a name, given twice, or with a character that XML can't hold. All control characters are
/// refused, a tab and a new line too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadEntitlement(pub String);

impl fmt::Display for BadEntitlement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the entitlement {:?} has no name, two values or a character that XML can't hold", self.0)
    }
}

impl std::error::Error for BadEntitlement {}

const INTEGER: u8 = 0x02;
const BOOLEAN: u8 = 0x01;
const TEXT: u8 = 0x0c;
const SEQUENCE: u8 = 0x30;
/// The dictionary's own tag, and the one around the version and it.
const DICTIONARY: u8 = 0xb0;
const ENTITLEMENTS: u8 = 0x70;

impl Entitlements {
    pub fn add(&mut self, name: &str, value: Entitlement) -> Result<(), BadEntitlement> {
        let plain = |s: &str| !s.contains(|c: char| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'));
        let fits = match &value {
            Entitlement::Bool(_) | Entitlement::Integer(_) => true,
            Entitlement::Text(s) => plain(s),
            Entitlement::List(all) => all.iter().all(|s| plain(s)),
        };
        if name.is_empty() || !plain(name) || !fits || self.0.contains_key(name) {
            return Err(BadEntitlement(name.to_string()));
        }
        self.0.insert(name.to_string(), value);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The property list in XML, in order of the names.
    pub fn xml(&self) -> String {
        let mut out = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n<dict>\n",
        ));
        let escaped = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        for (name, value) in &self.0 {
            out += &format!("\t<key>{}</key>\n", escaped(name));
            match value {
                Entitlement::Bool(b) => out += &format!("\t<{b}/>\n"),
                Entitlement::Integer(n) => out += &format!("\t<integer>{n}</integer>\n"),
                Entitlement::Text(s) => out += &format!("\t<string>{}</string>\n", escaped(s)),
                Entitlement::List(all) if all.is_empty() => out += "\t<array/>\n",
                Entitlement::List(all) => {
                    out += "\t<array>\n";
                    for s in all {
                        out += &format!("\t\t<string>{}</string>\n", escaped(s));
                    }
                    out += "\t</array>\n";
                }
            }
        }
        out + "</dict>\n</plist>\n"
    }

    /// The same in DER: a version, 1, and the names in order, each with its value.
    pub(super) fn der(&self) -> Vec<u8> {
        let mut dictionary = Vec::new();
        for (name, value) in &self.0 {
            let mut pair = Vec::new();
            element(&mut pair, TEXT, name.as_bytes());
            match value {
                Entitlement::Bool(b) => element(&mut pair, BOOLEAN, &[if *b { 0xff } else { 0 }]),
                Entitlement::Integer(n) => element(&mut pair, INTEGER, shortest(&n.to_be_bytes())),
                Entitlement::Text(s) => element(&mut pair, TEXT, s.as_bytes()),
                Entitlement::List(all) => {
                    let mut list = Vec::new();
                    for s in all {
                        element(&mut list, TEXT, s.as_bytes());
                    }
                    element(&mut pair, SEQUENCE, &list);
                }
            }
            element(&mut dictionary, SEQUENCE, &pair);
        }
        let mut all = vec![INTEGER, 1, 1];
        element(&mut all, DICTIONARY, &dictionary);
        let mut out = Vec::new();
        element(&mut out, ENTITLEMENTS, &all);
        out
    }
}

/// An integer without the leading bytes that only repeat its sign.
fn shortest(mut n: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = n {
        // The sign that the rest has by itself.
        let sign = rest.first().map(|second| if second & 0x80 == 0 { 0 } else { 0xff });
        if sign != Some(*first) {
            break;
        }
        n = rest;
    }
    n
}

/// Adds a tag, the length of `content` and it.
fn element(to: &mut Vec<u8>, tag: u8, content: &[u8]) {
    to.push(tag);
    if let Ok(short @ 0..0x80) = u8::try_from(content.len()) {
        to.push(short);
    } else {
        let length = content.len().to_be_bytes();
        let length = length.get(length.iter().take_while(|b| **b == 0).count()..).unwrap_or(&[]);
        to.push(0x80 | u8::try_from(length.len()).unwrap_or(0));
        to.extend_from_slice(length);
    }
    to.extend_from_slice(content);
}
