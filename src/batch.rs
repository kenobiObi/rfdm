//! Batch download patterns: `http://site/img[001-100].jpg`, `[a-e]`, `[1-20:5]`, `[png,jpg]`.

use anyhow::{bail, Result};

/// Maximum number of URLs a single pattern may expand to.
const MAX_EXPANSION: usize = 10_000;

/// Expands every bracket pattern of `input`; strings without patterns are returned as is.
pub fn expand(input: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    expand_into(input, &mut out)?;
    Ok(out)
}

fn expand_into(input: &str, out: &mut Vec<String>) -> Result<()> {
    let mut search_from = 0;
    while let Some(rel) = input[search_from..].find('[') {
        let open = search_from + rel;
        let Some(close_rel) = input[open..].find(']') else { break };
        let close = open + close_rel;
        if let Some(values) = parse_pattern(&input[open + 1..close]) {
            let (prefix, suffix) = (&input[..open], &input[close + 1..]);
            for value in values {
                expand_into(&format!("{prefix}{value}{suffix}"), out)?;
                if out.len() > MAX_EXPANSION {
                    bail!("the pattern expands to more than {MAX_EXPANSION} links");
                }
            }
            return Ok(());
        }
        search_from = open + 1;
    }
    out.push(input.to_string());
    Ok(())
}

/// Parses the inside of one bracket group; returns `None` when it is not a pattern
/// (for example an IPv6 host such as `[::1]`).
fn parse_pattern(inner: &str) -> Option<Vec<String>> {
    // List: a,b,c
    if inner.contains(',') {
        let items: Vec<String> = inner.split(',').map(|s| s.to_string()).collect();
        return if items.len() >= 2 { Some(items) } else { None };
    }
    let (range, step) = match inner.split_once(':') {
        Some((r, s)) => (r, s.parse::<u64>().ok().filter(|s| *s > 0)?),
        None => (inner, 1),
    };
    let (a, b) = range.split_once('-')?;
    // Numeric range with optional zero padding.
    if !a.is_empty() && !b.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) {
        let (start, end): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
        let width = if a.starts_with('0') || a.len() == b.len() { a.len() } else { 0 };
        let mut values = Vec::new();
        if start <= end {
            let mut n = start;
            while n <= end && values.len() <= MAX_EXPANSION {
                values.push(format!("{n:0width$}"));
                n += step;
            }
        } else {
            let mut n = start;
            while n >= end && values.len() <= MAX_EXPANSION {
                values.push(format!("{n:0width$}"));
                if n < step {
                    break;
                }
                n -= step;
            }
        }
        return Some(values);
    }
    // Letter range.
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if ca.len() == 1 && cb.len() == 1 && ca[0].is_ascii_alphabetic() && cb[0].is_ascii_alphabetic() {
        let (start, end) = (ca[0] as u8, cb[0] as u8);
        let mut values = Vec::new();
        let mut c = start;
        while c <= end {
            values.push((c as char).to_string());
            c = c.saturating_add(step.min(255) as u8);
            if c == 255 {
                break;
            }
        }
        return Some(values);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_numeric_ranges_with_padding() {
        let urls = expand("http://x/img[001-003].jpg").unwrap();
        assert_eq!(urls, ["http://x/img001.jpg", "http://x/img002.jpg", "http://x/img003.jpg"]);
    }

    #[test]
    fn expands_steps_letters_and_lists() {
        assert_eq!(expand("a[1-10:4]").unwrap(), ["a1", "a5", "a9"]);
        assert_eq!(expand("f[a-c]").unwrap(), ["fa", "fb", "fc"]);
        assert_eq!(expand("f.[png,jpg]").unwrap(), ["f.png", "f.jpg"]);
    }

    #[test]
    fn expands_multiple_groups() {
        assert_eq!(expand("[1-2]x[a-b]").unwrap(), ["1xa", "1xb", "2xa", "2xb"]);
    }

    #[test]
    fn leaves_ipv6_and_plain_urls_alone() {
        assert_eq!(expand("http://[::1]:8000/a").unwrap(), ["http://[::1]:8000/a"]);
        assert_eq!(expand("http://x/y").unwrap(), ["http://x/y"]);
    }

    #[test]
    fn rejects_huge_expansions() {
        assert!(expand("x[1-99999]").is_err());
    }
}
