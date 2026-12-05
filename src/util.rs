//! Small helpers shared across the whole application: formatting, file names, time.

use std::path::Path;

use percent_encoding::percent_decode_str;
use url::Url;

/// Current UNIX timestamp in seconds.
pub fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Formats a byte count using binary units (KiB, MiB, ...).
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Formats a speed in bytes per second.
pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        "-".to_string()
    } else {
        format!("{}/s", format_bytes(bps))
    }
}

/// Formats a remaining time in seconds as `1h 02m`, `3m 05s`, `42s`.
pub fn format_eta(secs: Option<u64>) -> String {
    match secs {
        None => "-".to_string(),
        Some(s) if s >= 86_400 * 99 => "∞".to_string(),
        Some(s) if s >= 86_400 => format!("{}d {:02}h", s / 86_400, (s % 86_400) / 3600),
        Some(s) if s >= 3600 => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
        Some(s) if s >= 60 => format!("{}m {:02}s", s / 60, s % 60),
        Some(s) => format!("{s}s"),
    }
}

/// Formats a UNIX timestamp as a local date/time string.
pub fn format_timestamp(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Truncates a string in the middle, keeping the extension visible.
pub fn truncate_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max || max < 5 {
        return s.to_string();
    }
    let keep = max - 1;
    let tail = keep / 3;
    let head = keep - tail;
    let a: String = chars[..head].iter().collect();
    let b: String = chars[chars.len() - tail..].iter().collect();
    format!("{a}…{b}")
}

/// Makes a string safe to use as a file name on Windows, Linux and macOS.
pub fn sanitize_filename(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    out = out.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    // Windows reserved device names.
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        out = format!("_{out}");
    }
    // Keep names under the common 255 byte limit (leave room for ".part" and " (n)").
    while out.len() > 200 {
        out.pop();
    }
    if out.is_empty() {
        out = "download".to_string();
    }
    out
}

/// Returns a file name that does not collide with an existing file (or `.part`) in `dir`.
pub fn unique_name(dir: &Path, name: &str) -> String {
    let taken = |n: &str| dir.join(n).exists() || dir.join(format!("{n}.part")).exists();
    if !taken(name) {
        return name.to_string();
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());
    for i in 1..10_000 {
        let candidate = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{stem}-{}", now_ts())
}

/// Extracts a file name from the last path segment of a URL.
pub fn filename_from_url(url: &Url) -> Option<String> {
    let segment = url.path_segments()?.filter(|s| !s.is_empty()).last()?;
    let decoded = percent_decode_str(segment).decode_utf8_lossy().to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Extracts a file name from a `Content-Disposition` header value.
pub fn filename_from_content_disposition(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    // RFC 5987: filename*=UTF-8''percent%20encoded
    if let Some(pos) = lower.find("filename*=") {
        let rest = &value[pos + "filename*=".len()..];
        let rest = rest.split(';').next().unwrap_or("").trim().trim_matches('"');
        let encoded = rest.splitn(3, '\'').nth(2).unwrap_or(rest);
        let decoded = percent_decode_str(encoded).decode_utf8_lossy().to_string();
        if !decoded.is_empty() {
            return Some(decoded);
        }
    }
    if let Some(pos) = lower.find("filename=") {
        let rest = value[pos + "filename=".len()..].trim_start();
        let name = if let Some(stripped) = rest.strip_prefix('"') {
            stripped.split('"').next().unwrap_or("").to_string()
        } else {
            rest.split(';').next().unwrap_or("").trim().to_string()
        };
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

/// Returns true if the string looks like a downloadable link.
pub fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    ["http://", "https://", "ftp://", "magnet:"]
        .iter()
        .any(|p| s.len() > p.len() && s[..p.len()].eq_ignore_ascii_case(p))
}

/// Shortens an error chain into a single line suitable for the status column.
pub fn one_line(err: &anyhow::Error) -> String {
    let text = format!("{err:#}").replace('\n', " ");
    if text.chars().count() > 300 {
        let cut: String = text.chars().take(300).collect();
        format!("{cut}…")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn formats_eta() {
        assert_eq!(format_eta(Some(42)), "42s");
        assert_eq!(format_eta(Some(125)), "2m 05s");
        assert_eq!(format_eta(Some(3700)), "1h 01m");
        assert_eq!(format_eta(None), "-");
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize_filename("a/b:c*.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("   "), "download");
    }

    #[test]
    fn parses_content_disposition() {
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"a b.zip\""),
            Some("a b.zip".to_string())
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename*=UTF-8''%E2%82%AC%20rates.pdf"),
            Some("€ rates.pdf".to_string())
        );
    }

    #[test]
    fn filename_from_url_decodes() {
        let url = Url::parse("https://x.org/a/b%20c.zip?x=1").unwrap();
        assert_eq!(filename_from_url(&url), Some("b c.zip".to_string()));
    }
}

/// Like [`unique_name`], but only checks the final file (used when renaming a finished `.part`).
pub fn unique_final_name(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());
    for i in 1..10_000 {
        let candidate = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    format!("{stem}-{}", now_ts())
}
