//! Importing and exporting download lists: text files, JSON exports, Metalink, .torrent files.

use anyhow::{anyhow, bail, Context, Result};

use crate::checksum::{Checksum, HashAlgo};
use crate::model::{Download, NewDownload};

/// Parses a Metalink (v3 or v4) document into download requests with mirrors and checksums.
pub fn parse_metalink(xml: &str) -> Result<Vec<NewDownload>> {
    let doc = roxmltree::Document::parse(xml).context("invalid Metalink XML")?;
    let mut out = Vec::new();
    for file in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "file") {
        let name = file.attribute("name").map(str::to_string);
        let size = file
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "size")
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse::<u64>().ok());
        let mut checksum = None;
        for hash in file.descendants().filter(|n| n.is_element() && n.tag_name().name() == "hash") {
            let algo = match hash.attribute("type").map(|t| t.to_ascii_lowercase().replace('-', "")).as_deref() {
                Some("md5") => HashAlgo::Md5,
                Some("sha1") => HashAlgo::Sha1,
                Some("sha256") => HashAlgo::Sha256,
                Some("sha512") => HashAlgo::Sha512,
                _ => continue,
            };
            if let Some(hex) = hash.text() {
                checksum = Some(Checksum { algo, hex: hex.trim().to_ascii_lowercase() });
            }
        }
        // Metalink 4 uses `priority` (lower is better), v3 uses `preference` (higher is better).
        let mut urls: Vec<(i64, String)> = Vec::new();
        for u in file.descendants().filter(|n| n.is_element() && n.tag_name().name() == "url") {
            let Some(text) = u.text().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) else { continue };
            if u.attribute("type") == Some("bittorrent") || text.ends_with(".torrent") {
                continue;
            }
            let rank = if let Some(p) = u.attribute("priority").and_then(|p| p.parse::<i64>().ok()) {
                p
            } else if let Some(p) = u.attribute("preference").and_then(|p| p.parse::<i64>().ok()) {
                -p
            } else {
                50
            };
            urls.push((rank, text));
        }
        urls.sort_by_key(|(rank, _)| *rank);
        let mut iter = urls.into_iter().map(|(_, u)| u);
        let Some(first) = iter.next() else { continue };
        out.push(NewDownload {
            url: first,
            mirrors: iter.collect(),
            name: name.filter(|n| !n.is_empty()),
            checksum,
            expected_size: size,
            start: true,
            ..NewDownload::default()
        });
    }
    if out.is_empty() {
        bail!("the Metalink file contains no downloadable file");
    }
    Ok(out)
}

/// Extracts links from a plain text list (one per line, `#` comments allowed).
pub fn parse_text_list(text: &str) -> Vec<NewDownload> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| NewDownload { url: l.to_string(), start: true, ..NewDownload::default() })
        .collect()
}

/// Loads a list from a local file or an HTTP URL. The format is detected from the content.
pub async fn load(source: &str, client: &reqwest::Client) -> Result<Vec<NewDownload>> {
    let source = source.trim();
    let is_remote = source.starts_with("http://") || source.starts_with("https://");
    let lower = source.to_ascii_lowercase();
    if lower.ends_with(".torrent") && !is_remote {
        return Ok(vec![NewDownload { url: source.to_string(), start: true, ..NewDownload::default() }]);
    }
    let text = if is_remote {
        client.get(source).send().await?.error_for_status()?.text().await?
    } else {
        std::fs::read_to_string(source).with_context(|| format!("cannot read {source}"))?
    };
    let trimmed = text.trim_start();
    if trimmed.starts_with('<') && trimmed.contains("metalink") {
        return parse_metalink(&text);
    }
    if trimmed.starts_with('[') {
        let list: Vec<ExportedItem> = serde_json::from_str(&text).context("invalid JSON list")?;
        return Ok(list.into_iter().map(ExportedItem::into_request).collect());
    }
    let list = parse_text_list(&text);
    if list.is_empty() {
        return Err(anyhow!("no link found in {source}"));
    }
    Ok(list)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ExportedItem {
    url: String,
    #[serde(default)]
    mirrors: Vec<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    checksum: Option<String>,
}

impl ExportedItem {
    fn into_request(self) -> NewDownload {
        NewDownload {
            url: self.url,
            mirrors: self.mirrors,
            name: Some(self.name).filter(|n| !n.is_empty()),
            checksum: self.checksum.and_then(|c| c.parse().ok()),
            start: true,
            ..NewDownload::default()
        }
    }
}

/// Writes the list as JSON (`.json`) or as a plain list of URLs.
pub fn export(path: &str, downloads: &[Download]) -> Result<usize> {
    let content = if path.to_ascii_lowercase().ends_with(".json") {
        let items: Vec<ExportedItem> = downloads
            .iter()
            .map(|d| ExportedItem {
                url: d.url.clone(),
                mirrors: d.mirrors.clone(),
                name: d.name.clone(),
                checksum: d.checksum.as_ref().map(|c| c.to_string()),
            })
            .collect();
        serde_json::to_string_pretty(&items)?
    } else {
        downloads.iter().map(|d| d.url.as_str()).collect::<Vec<_>>().join("\n") + "\n"
    };
    std::fs::write(path, content).with_context(|| format!("cannot write {path}"))?;
    Ok(downloads.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_metalink_v4_with_mirrors() {
        let xml = r#"<?xml version="1.0"?>
<metalink xmlns="urn:ietf:params:xml:ns:metalink">
 <file name="a.iso"><size>10</size><hash type="sha-256">ABCD</hash>
  <url priority="2">http://b/a.iso</url><url priority="1">http://a/a.iso</url></file></metalink>"#;
        let list = parse_metalink(xml).unwrap();
        assert_eq!(list[0].url, "http://a/a.iso");
        assert_eq!(list[0].mirrors, ["http://b/a.iso"]);
        assert_eq!(list[0].name.as_deref(), Some("a.iso"));
        assert_eq!(list[0].expected_size, Some(10));
        assert_eq!(list[0].checksum.as_ref().unwrap().hex, "abcd");
    }

    #[test]
    fn parses_text_lists() {
        let list = parse_text_list("# c\nhttp://a/1\n\n  http://a/2  \n");
        assert_eq!(list.len(), 2);
    }
}
