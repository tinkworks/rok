//! `file:` URIs and the paths they name.

use std::path::{Component, Path, PathBuf};

/// The path of a `file:` URI on this machine; `None` for anything else, such as an editor's unsaved document.
pub(super) fn to_path(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_once("://")?;
    let (host, _) = rest.split_at(rest.find('/')?);
    if !scheme.eq_ignore_ascii_case("file") || !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = rest.get(host.len()..)?.split(['?', '#']).next()?;
    let mut bytes = Vec::with_capacity(path.len());
    let mut parts = path.split('%');
    bytes.extend_from_slice(parts.next()?.as_bytes());
    for part in parts {
        let hex = part.get(..2).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        bytes.extend_from_slice(part.get(2..)?.as_bytes());
    }
    String::from_utf8(bytes).ok().filter(|p| !p.contains('\0')).map(PathBuf::from)
}

/// The `file:` URI of an absolute path, spelled as VS Code does: all but letters, digits, `-._~` and `/` in
/// hexadecimal.
pub(super) fn from_path(path: &Path) -> String {
    let mut uri = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// `path` below `folder`, its parts joined by `/` on every host; `None` if it isn't there or isn't UTF-8.
pub(super) fn below(folder: &Path, path: &Path) -> Option<String> {
    let parts = path.strip_prefix(folder).ok()?.components();
    let parts: Option<Vec<&str>> = parts.map(|c| if let Component::Normal(name) = c { name.to_str() } else { None }).collect();
    parts.filter(|p| !p.is_empty()).map(|p| p.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_survives_its_uri() {
        for (path, uri) in [("/a/b.rok", "file:///a/b.rok"), ("/a b/%/é😀?#:.rok", "file:///a%20b/%25/%C3%A9%F0%9F%98%80%3F%23%3A.rok")]
        {
            assert_eq!(from_path(Path::new(path)), uri);
            assert_eq!(to_path(uri).unwrap(), Path::new(path));
        }
        assert_eq!(to_path("FILE://localhost/a%2fb").unwrap(), Path::new("/a/b"));
        for bad in ["", "a.rok", "/a.rok", "file:/a", "file://a.rok", "file://host/a", "untitled:Untitled-1", "http://a/b"] {
            assert_eq!(to_path(bad), None, "{bad}");
        }
        for bad in ["file:///%", "file:///%4", "file:///%zz", "file:///%+1", "file:///%é", "file:///%FF", "file:///%00"] {
            assert_eq!(to_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_name_in_the_workspace_has_no_way_out() {
        let name = |path: &str| below(Path::new("/w"), Path::new(path));
        assert_eq!(name("/w/a//b.rok").as_deref(), Some("a/b.rok"));
        for out in ["/w", "/wx/a.rok", "/w/../a.rok", "/a.rok"] {
            assert_eq!(name(out), None, "{out}");
        }
    }
}
