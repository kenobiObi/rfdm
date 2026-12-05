//! HTML link grabber: finds downloadable links on a web page.

use anyhow::{bail, Result};
use scraper::{Html, Selector};
use url::Url;

#[derive(Debug, Clone)]
pub struct Link {
    pub url: String,
}

/// Fetches `page_url` and returns the links whose extension is in `extensions`
/// (comma separated, empty = every file-like link).
pub async fn grab(client: &reqwest::Client, user_agent: &str, page_url: &str, extensions: &str) -> Result<Vec<Link>> {
    let base = Url::parse(page_url)?;
    let resp = client.get(base.clone()).header(reqwest::header::USER_AGENT, user_agent).send().await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    let final_base = resp.url().clone();
    let html = resp.text().await?;
    Ok(extract_links(&html, &final_base, extensions))
}

pub fn extract_links(html: &str, base: &Url, extensions: &str) -> Vec<Link> {
    let exts: Vec<String> = extensions
        .split([',', ' ', ';'])
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    let doc = Html::parse_document(html);
    let mut links: Vec<Link> = Vec::new();
    for (selector, attr) in [("a[href]", "href"), ("img[src]", "src"), ("source[src]", "src"), ("video[src]", "src"), ("audio[src]", "src"), ("embed[src]", "src")] {
        let Ok(sel) = Selector::parse(selector) else { continue };
        for el in doc.select(&sel) {
            let Some(raw) = el.value().attr(attr) else { continue };
            let Ok(mut url) = base.join(raw.trim()) else { continue };
            if !matches!(url.scheme(), "http" | "https" | "ftp") {
                continue;
            }
            url.set_fragment(None);
            let last = url.path_segments().and_then(|s| s.filter(|x| !x.is_empty()).last()).unwrap_or("");
            let ext = last.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            let keep = if exts.is_empty() { ext.is_some() } else { ext.map(|e| exts.contains(&e)).unwrap_or(false) };
            if !keep {
                continue;
            }
            let url = url.to_string();
            if links.iter().any(|l| l.url == url) {
                continue;
            }
            links.push(Link { url });
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_filters_links() {
        let base = Url::parse("http://x.org/dir/").unwrap();
        let html = r#"<a href="a.zip">A</a><a href="/b.pdf">B</a><a href="page.html">P</a><img src="i.png"><a href="a.zip">dup</a>"#;
        let all = extract_links(html, &base, "");
        assert_eq!(all.len(), 4);
        let zips = extract_links(html, &base, "zip, pdf");
        assert_eq!(zips.len(), 2);
        assert_eq!(zips[0].url, "http://x.org/dir/a.zip");
        assert_eq!(zips[1].url, "http://x.org/b.pdf");
    }
}
