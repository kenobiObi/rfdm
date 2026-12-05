//! Decides which engine should handle a given link.

use url::Url;

use crate::model::{Kind, KindChoice};

/// Hosts that are handled by the video engine (yt-dlp) in auto-detect mode.
const VIDEO_HOSTS: &[&str] = &[
    "youtube.com", "youtu.be", "youtube-nocookie.com", "vimeo.com", "dailymotion.com", "dai.ly",
    "twitch.tv", "facebook.com", "fb.watch", "instagram.com", "tiktok.com", "twitter.com", "x.com",
    "reddit.com", "v.redd.it", "bilibili.com", "soundcloud.com", "bandcamp.com", "rumble.com",
    "odysee.com", "streamable.com", "ok.ru", "vk.com", "nicovideo.jp", "arte.tv", "france.tv",
    "ted.com", "kick.com", "mixcloud.com", "pornhub.com", "imgur.com", "9gag.com", "tumblr.com",
    "pinterest.com", "linkedin.com", "weibo.com", "youku.com", "rutube.ru", "peertube.tv",
];

/// Returns true for hosts known to be served by yt-dlp.
pub fn is_video_host(url: &Url) -> bool {
    match url.host_str() {
        Some(host) => {
            let host = host.to_ascii_lowercase();
            VIDEO_HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
        }
        None => false,
    }
}

/// True when the URL path has no file extension, or a web page one.
fn looks_like_page(url: &Url) -> bool {
    let last = url.path_segments().and_then(|s| s.filter(|x| !x.is_empty()).last()).unwrap_or("");
    match last.rsplit_once('.') {
        None => true,
        Some((_, ext)) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "html" | "htm" | "php" | "asp" | "aspx" | "jsp" | "shtml" | "cgi"
        ),
    }
}

/// Classifies a link. Returns the engine kind and whether an HTML answer should switch an
/// HTTP download to the video engine.
pub fn classify(input: &str, choice: KindChoice) -> Option<(Kind, bool)> {
    let input = input.trim();
    if input.to_ascii_lowercase().ends_with(".torrent") && !input.contains("://") {
        return Some((Kind::Torrent, false));
    }
    let url = Url::parse(input).ok()?;
    match url.scheme() {
        "magnet" => Some((Kind::Torrent, false)),
        "ftp" => Some((Kind::Ftp, false)),
        "http" | "https" => {
            if url.path().to_ascii_lowercase().ends_with(".torrent") {
                return Some((Kind::Torrent, false));
            }
            match choice {
                KindChoice::Video => Some((Kind::Video, false)),
                KindChoice::Direct => Some((Kind::Http, false)),
                KindChoice::Auto => {
                    if is_video_host(&url) {
                        Some((Kind::Video, false))
                    } else {
                        Some((Kind::Http, looks_like_page(&url)))
                    }
                }
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_kinds() {
        assert_eq!(classify("https://www.youtube.com/watch?v=x", KindChoice::Auto), Some((Kind::Video, false)));
        assert_eq!(classify("https://x.org/file.zip", KindChoice::Auto), Some((Kind::Http, false)));
        assert_eq!(classify("https://x.org/page", KindChoice::Auto), Some((Kind::Http, true)));
        assert_eq!(classify("ftp://x.org/a.iso", KindChoice::Auto), Some((Kind::Ftp, false)));
        assert_eq!(classify("magnet:?xt=urn:btih:abc", KindChoice::Auto), Some((Kind::Torrent, false)));
        assert_eq!(classify("https://x.org/a", KindChoice::Video), Some((Kind::Video, false)));
        assert_eq!(classify("nonsense", KindChoice::Auto), None);
    }
}
