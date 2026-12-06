//! Parsing of user-typed or pasted link lists: quotes, escaped spaces, `file://` URIs,
//! `~` expansion, relative paths and folders of `.torrent` files.

use std::path::{Path, PathBuf};

use crate::detect::is_torrent_source;

/// Splits text into items like a shell would: whitespace separates items, quotes and
/// backslash-escaped spaces keep paths with spaces together. A text that is itself an
/// existing path (typical when a file is dropped into the terminal) is one item.
pub fn split_sources(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let unquoted = trimmed.trim_matches(|c| c == '"' || c == '\'');
    if !unquoted.contains("://") && !unquoted.starts_with("magnet:") && Path::new(&expand_home(unquoted)).exists() {
        return vec![unquoted.to_string()];
    }
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('"' | '\'', None) => {
                quote = Some(c);
                started = true;
            }
            (q, Some(open)) if q == open => quote = None,
            ('\\', None) if chars.peek() == Some(&' ') => {
                current.push(' ');
                chars.next();
                started = true;
            }
            (c, None) if c.is_whitespace() => {
                if started {
                    items.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (c, _) => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        items.push(current);
    }
    items
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(dirs) = directories::UserDirs::new() {
            return dirs.home_dir().join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

/// Converts a `file://` URI into a path.
fn file_uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_encoding::percent_decode_str(rest).decode_utf8_lossy().to_string();
    // `file:///C:/x` on Windows keeps the drive letter; on Unix the leading slash is the root.
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[2] == b':' && bytes[1].is_ascii_alphabetic() {
        Some(decoded[1..].to_string())
    } else {
        Some(decoded.trim_start_matches("localhost").to_string())
    }
}

/// Normalizes one item: URLs and magnet links are kept, local paths become absolute.
pub fn normalize(item: &str) -> String {
    let item = item.trim();
    if item.starts_with("magnet:") || (item.contains("://") && !item.starts_with("file://")) {
        return item.to_string();
    }
    let path = file_uri_to_path(item).unwrap_or_else(|| item.to_string());
    let path = expand_home(&path);
    match std::fs::canonicalize(&path) {
        Ok(p) => strip_verbatim(p).to_string_lossy().to_string(),
        Err(_) => path,
    }
}

/// Windows `canonicalize` returns `\\?\C:\...`; drop the prefix to keep paths readable.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => p,
    }
}

/// Replaces folders by the `.torrent` files they contain (non-recursive).
pub fn expand_torrent_folders(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let path = Path::new(&item);
        if !item.contains("://") && path.is_dir() {
            let mut files: Vec<String> = std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_torrent_source(&p.to_string_lossy()))
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            files.sort();
            out.extend(files);
        } else {
            out.push(item);
        }
    }
    out
}

/// Quotes a path for insertion into a text field when it contains spaces.
pub fn quote_if_needed(item: &str) -> String {
    if item.contains(char::is_whitespace) {
        format!("\"{item}\"")
    } else {
        item.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(split_sources("magnet:?xt=urn:btih:abc http://a/b.torrent"), ["magnet:?xt=urn:btih:abc", "http://a/b.torrent"]);
        assert_eq!(split_sources("\"/my files/a.torrent\" '/b c/d.torrent' /e\\ f/g.torrent"), ["/my files/a.torrent", "/b c/d.torrent", "/e f/g.torrent"]);
        assert!(split_sources("   ").is_empty());
    }

    #[test]
    fn existing_path_with_spaces_is_one_item() {
        let dir = std::env::temp_dir().join("rfdm test dir");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("my file.torrent");
        std::fs::write(&file, b"d4:infode").unwrap();
        assert_eq!(split_sources(&file.to_string_lossy()), [file.to_string_lossy().to_string()]);
        let listed = expand_torrent_folders(vec![dir.to_string_lossy().to_string()]);
        assert!(listed.iter().any(|p| p.ends_with("my file.torrent")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn converts_file_uris() {
        assert_eq!(file_uri_to_path("file:///home/u/a%20b.torrent").as_deref(), Some("/home/u/a b.torrent"));
        assert_eq!(file_uri_to_path("file:///C:/x/a.torrent").as_deref(), Some("C:/x/a.torrent"));
    }

    #[test]
    fn keeps_urls_and_magnets() {
        assert_eq!(normalize("https://x.org/a.torrent"), "https://x.org/a.torrent");
        assert_eq!(normalize("magnet:?xt=urn:btih:abc"), "magnet:?xt=urn:btih:abc");
    }

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(quote_if_needed("/a/b"), "/a/b");
        assert_eq!(quote_if_needed("/a b/c"), "\"/a b/c\"");
    }
}
