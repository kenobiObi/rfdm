//! Builders and appliers for the form dialogs (add, settings, schedule, properties).

use std::path::PathBuf;

use anyhow::{anyhow, bail, Result};
use chrono::NaiveTime;
use ratatui::style::Color;

use super::form::Form;
use crate::{batch, detect, sources};
use crate::config::{Config, PostAction, TrafficMode};
use crate::model::{Download, KindChoice, NewDownload, VideoQuality};

pub const AUDIO_FORMATS: [&str; 6] = ["mp3", "m4a", "opus", "flac", "wav", "best"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAY_IDS: [&str; 7] = ["d0", "d1", "d2", "d3", "d4", "d5", "d6"];

fn labels<T: Copy>(items: &[T], f: impl Fn(T) -> &'static str) -> Vec<&'static str> {
    items.iter().map(|i| f(*i)).collect()
}

// ------------------------------------------------------------------ add

/// The three kinds of "add" dialogs, each tailored to its purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddMode {
    Direct,
    Video,
    Torrent,
}

/// Direct download of a file (HTTP, HTTPS, FTP).
pub fn add_form(cfg: &Config, prefill: &str) -> Form {
    Form::new("Add download")
        .with_accent(Color::Cyan)
        .with_intro("Files from HTTP, HTTPS or FTP links. Links of video sites are handed to the video engine automatically.")
        .text("url", "Link(s)", prefill, "Several links separated by spaces. Patterns: img[001-100].jpg  [a-e]  [1-20:5]  photo.[png,jpg]")
        .text("dir", "Save to", "", "Empty = default folder (sorted into sub-folders by file type)")
        .text("name", "File name", "", "Only used for a single link; empty = taken from the server")
        .number("connections", "Connections", cfg.default_connections as u64, "Parallel connections for this download (1-32)")
        .number("limit", "Speed limit (KiB/s)", 0, "0 = unlimited")
        .text("referer", "Referer", "", "Some servers require the page the link came from")
        .text("cookies", "Cookies", "", "Raw Cookie header value, e.g. session=abc; token=xyz")
        .text("username", "User name", "", "HTTP/FTP authentication")
        .password("password", "Password", "", "")
        .text("checksum", "Checksum", "", "sha256:<hex> / md5:<hex> / bare digest, verified after the download")
        .text("mirrors", "Mirrors", "", "Extra URLs of the same file separated by spaces (single link only)")
        .boolean("start", "Start now", true, "Off = add in the paused state")
}

/// Video and audio from YouTube and ~1000 other sites.
pub fn video_form(cfg: &Config, prefill: &str) -> Form {
    let d = &cfg.video.defaults;
    Form::new("Add video")
        .with_accent(Color::Magenta)
        .with_intro("Videos, music and playlists from YouTube and ~1000 sites (yt-dlp). Ctrl+F shows the title and the qualities really offered.")
        .text("url", "Video / playlist link(s)", prefill, "One or several page links separated by spaces")
        .choice("quality", "Quality", &labels(&VideoQuality::ALL, VideoQuality::label), d.quality.label(), "Best available, a maximum resolution, or audio only")
        .choice("audio_format", "Audio format", &AUDIO_FORMATS, &d.audio_format, "Used with 'Audio only' (conversion needs ffmpeg)")
        .boolean("playlist", "Whole playlist", d.playlist, "Download every video of a playlist or channel link into its own folder")
        .boolean("subs", "Subtitles", d.subtitles, "Languages are set in the settings")
        .boolean("thumbnail", "Embed thumbnail", d.embed_thumbnail, "Cover image inside the file (needs ffmpeg)")
        .text("browser", "Login cookies from", &d.cookies_from_browser, "firefox, chrome, edge, brave... for private or age-restricted videos (empty = none)")
        .text("dir", "Save to", "", "Empty = default folder (Video or Music)")
        .number("limit", "Speed limit (KiB/s)", 0, "0 = unlimited")
        .boolean("start", "Start now", true, "Off = add in the paused state")
}

/// Magnet links and .torrent files, mixed freely.
pub fn torrent_form(prefill: &str) -> Form {
    Form::new("Add torrent")
        .with_accent(Color::Green)
        .with_intro("Magnet links and .torrent files (local paths or URLs), in any mix. Drop a file into the terminal to paste its path.")
        .text("sources", "Magnet links / .torrent", prefill, "Spaces separate items (quote paths with spaces). A folder adds all its .torrent files")
        .text("dir", "Save to", "", "Empty = default folder (Torrents)")
        .boolean("choose", "Choose files", true, "Show the list of files of multi-file torrents and pick what to download (magnet links are read first)")
        .number("limit", "Download limit (KiB/s)", 0, "0 = unlimited")
        .boolean("start", "Start now", true, "Off = add in the paused state")
}

fn opt(form: &Form, id: &str) -> Option<String> {
    Some(form.get(id).trim().to_string()).filter(|s| !s.is_empty())
}

/// Turns the direct-download form into the links and a request template.
pub fn build_direct(form: &Form) -> Result<(Vec<String>, NewDownload)> {
    let items: Vec<String> = form.get("url").split_whitespace().map(str::to_string).collect();
    if items.is_empty() {
        bail!("enter at least one link");
    }
    let single = items.len() == 1 && batch::expand(&items[0]).map(|v| v.len() == 1).unwrap_or(false);
    let checksum = match opt(form, "checksum") {
        Some(c) => Some(c.parse().map_err(|e| anyhow!("checksum: {e}"))?),
        None => None,
    };
    let connections = form.get_u64("connections");
    let template = NewDownload {
        kind: KindChoice::Auto,
        dir: opt(form, "dir").map(PathBuf::from),
        name: if single { opt(form, "name") } else { None },
        connections: (connections > 0).then_some(connections as u32),
        speed_limit_kib: form.get_u64("limit"),
        referer: opt(form, "referer"),
        cookies: opt(form, "cookies"),
        username: opt(form, "username"),
        password: opt(form, "password"),
        mirrors: if single { form.get("mirrors").split_whitespace().map(str::to_string).collect() } else { Vec::new() },
        checksum: if single { checksum } else { None },
        start: form.get_bool("start"),
        ..NewDownload::default()
    };
    Ok((items, template))
}

/// Turns the video form into the links and a request template.
pub fn build_video(form: &Form, cfg: &Config) -> Result<(Vec<String>, NewDownload)> {
    let items: Vec<String> = form.get("url").split_whitespace().map(str::to_string).collect();
    if items.is_empty() {
        bail!("enter at least one video link");
    }
    let mut video = cfg.video.defaults.clone();
    video.quality = VideoQuality::from_label(form.get("quality"));
    video.audio_format = form.get("audio_format").to_string();
    video.playlist = form.get_bool("playlist");
    video.subtitles = form.get_bool("subs");
    video.embed_thumbnail = form.get_bool("thumbnail");
    video.cookies_from_browser = form.get("browser").trim().to_string();
    let template = NewDownload {
        kind: KindChoice::Video,
        dir: opt(form, "dir").map(PathBuf::from),
        speed_limit_kib: form.get_u64("limit"),
        video: Some(video),
        start: form.get_bool("start"),
        ..NewDownload::default()
    };
    Ok((items, template))
}

/// Turns the torrent form into the sources and a request template.
pub fn build_torrent(form: &Form) -> Result<(Vec<String>, NewDownload)> {
    let items = sources::split_sources(form.get("sources"));
    let items: Vec<String> = sources::expand_torrent_folders(items.iter().map(|i| sources::normalize(i)).collect());
    if items.is_empty() {
        bail!("enter a magnet link or the path of a .torrent file");
    }
    if let Some(bad) = items.iter().find(|i| !detect::is_torrent_source(i)) {
        bail!("not a magnet link or .torrent file: {}", crate::util::truncate_middle(bad, 50));
    }
    let template = NewDownload {
        dir: opt(form, "dir").map(PathBuf::from),
        speed_limit_kib: form.get_u64("limit"),
        start: form.get_bool("start"),
        ..NewDownload::default()
    };
    Ok((items, template))
}

// ------------------------------------------------------------- settings

pub fn settings_form(c: &Config) -> Form {
    let v = &c.video;
    Form::new("Settings")
        .text("download_dir", "Download folder", &c.download_dir.to_string_lossy(), "Default destination")
        .boolean("organize", "Sort by file type", c.organize_by_category, "Put files into Video/Music/Archives/... sub-folders")
        .number("max_active", "Simultaneous downloads", c.max_active as u64, "Queued downloads start when a slot is free")
        .number("connections", "Default connections", c.default_connections as u64, "Connections per download (1-32)")
        .number("retries", "Max retries", c.max_retries as u64, "Automatic retries with exponential back-off")
        .number("retry_delay", "Retry delay (s)", c.retry_delay_secs, "Initial delay between retries")
        .number("timeout", "Timeout (s)", c.timeout_secs, "Connection and read timeout")
        .text("user_agent", "User agent", &c.user_agent, "Sent to servers")
        .text("proxy", "Proxy", &c.proxy, "http://host:port, https://..., socks5://host:port (empty = none)")
        .boolean("invalid_certs", "Accept invalid TLS certificates", c.accept_invalid_certs, "Unsafe: only for trusted servers")
        .boolean("preallocate", "Pre-allocate disk space", c.preallocate, "Reserves the file size before downloading")
        .boolean("resume_on_start", "Resume on start", c.resume_on_start, "Restart interrupted downloads when rfdm starts")
        .boolean("bell", "Sound on completion", c.bell_on_complete, "Terminal bell")
        .text("command", "Run after completion", &c.on_complete_command, "Shell command; env RFDM_PATH, RFDM_NAME, RFDM_URL (e.g. an antivirus scan)")
        .boolean("clipboard", "Watch the clipboard", c.clipboard_monitor, "Offer to add copied links")
        .choice("traffic", "Traffic mode", &labels(&TrafficMode::ALL, TrafficMode::label), c.traffic.mode.label(), "Global speed limit profile (also on key 't')")
        .number("high_kib", "  High limit (KiB/s)", c.traffic.high_kib, "")
        .number("medium_kib", "  Medium limit (KiB/s)", c.traffic.medium_kib, "")
        .number("low_kib", "  Low limit (KiB/s)", c.traffic.low_kib, "")
        .number("custom_kib", "  Custom limit (KiB/s)", c.traffic.custom_kib, "")
        .boolean("server", "Browser integration server", c.server.enabled, "Local HTTP API on 127.0.0.1 (restart required)")
        .number("port", "  Server port", c.server.port as u64, "Restart required")
        .text("ytdlp", "yt-dlp path", &v.ytdlp_path, "Empty = PATH or automatic install")
        .text("ffmpeg", "ffmpeg path", &v.ffmpeg_path, "Empty = PATH")
        .boolean("auto_ytdlp", "Auto-install yt-dlp", v.auto_install_ytdlp, "Download yt-dlp when it is missing")
        .choice("quality", "Default video quality", &labels(&VideoQuality::ALL, VideoQuality::label), v.defaults.quality.label(), "")
        .choice("audio_format", "Default audio format", &AUDIO_FORMATS, &v.defaults.audio_format, "")
        .boolean("embed_thumb", "Embed thumbnail", v.defaults.embed_thumbnail, "Needs ffmpeg")
        .boolean("embed_meta", "Embed metadata", v.defaults.embed_metadata, "Needs ffmpeg")
        .text("sub_langs", "Subtitle languages", &v.defaults.sub_langs, "yt-dlp patterns, e.g. en.*,fr.*")
        .text("browser", "Cookies from browser", &v.defaults.cookies_from_browser, "firefox, chrome, edge, brave... (for login-protected videos)")
        .text("extra", "Extra yt-dlp arguments", &v.defaults.extra_args, "Advanced")
}

pub fn apply_settings(f: &Form, base: &Config) -> Result<Config> {
    let mut c = base.clone();
    let dir = f.get("download_dir").trim();
    if dir.is_empty() {
        bail!("the download folder cannot be empty");
    }
    c.download_dir = PathBuf::from(dir);
    c.organize_by_category = f.get_bool("organize");
    c.max_active = (f.get_u64("max_active").clamp(1, 50)) as usize;
    c.default_connections = f.get_u64("connections").clamp(1, 32) as u32;
    c.max_retries = f.get_u64("retries").min(100) as u32;
    c.retry_delay_secs = f.get_u64("retry_delay").clamp(1, 600);
    c.timeout_secs = f.get_u64("timeout").clamp(5, 600);
    c.user_agent = f.get("user_agent").trim().to_string();
    if c.user_agent.is_empty() {
        c.user_agent = Config::default().user_agent;
    }
    let proxy = f.get("proxy").trim().to_string();
    if !proxy.is_empty() {
        reqwest::Proxy::all(&proxy).map_err(|e| anyhow!("invalid proxy: {e}"))?;
    }
    c.proxy = proxy;
    c.accept_invalid_certs = f.get_bool("invalid_certs");
    c.preallocate = f.get_bool("preallocate");
    c.resume_on_start = f.get_bool("resume_on_start");
    c.bell_on_complete = f.get_bool("bell");
    c.on_complete_command = f.get("command").trim().to_string();
    c.clipboard_monitor = f.get_bool("clipboard");
    c.traffic.mode = TrafficMode::from_label(f.get("traffic"));
    c.traffic.high_kib = f.get_u64("high_kib");
    c.traffic.medium_kib = f.get_u64("medium_kib");
    c.traffic.low_kib = f.get_u64("low_kib");
    c.traffic.custom_kib = f.get_u64("custom_kib");
    c.server.enabled = f.get_bool("server");
    let port = f.get_u64("port");
    if port == 0 || port > 65_535 {
        bail!("the server port must be between 1 and 65535");
    }
    c.server.port = port as u16;
    c.video.ytdlp_path = f.get("ytdlp").trim().to_string();
    c.video.ffmpeg_path = f.get("ffmpeg").trim().to_string();
    c.video.auto_install_ytdlp = f.get_bool("auto_ytdlp");
    c.video.defaults.quality = VideoQuality::from_label(f.get("quality"));
    c.video.defaults.audio_format = f.get("audio_format").to_string();
    c.video.defaults.embed_thumbnail = f.get_bool("embed_thumb");
    c.video.defaults.embed_metadata = f.get_bool("embed_meta");
    c.video.defaults.sub_langs = f.get("sub_langs").trim().to_string();
    c.video.defaults.cookies_from_browser = f.get("browser").trim().to_string();
    c.video.defaults.extra_args = f.get("extra").trim().to_string();
    Ok(c)
}

// ------------------------------------------------------------- schedule

pub fn schedule_form(c: &Config) -> Form {
    let s = &c.schedule;
    let mut form = Form::new("Schedule")
        .boolean("enabled", "Enable the schedule", s.enabled, "Outside the window downloads wait; inside it they run")
        .text("start", "Start time (HH:MM)", &s.start, "Local time, 24h")
        .text("stop", "Stop time (HH:MM)", &s.stop, "A window may cross midnight (e.g. 22:00 → 06:00)");
    for i in 0..7 {
        form = form.boolean(DAY_IDS[i], &format!("  {}", DAYS[i]), s.days[i], "");
    }
    form.number("limit", "Speed limit in window (KiB/s)", s.limit_kib, "0 = no extra limit")
        .choice("after", "When the queue is finished", &labels(&PostAction::ALL, PostAction::label), c.after_queue.label(), "A 30 second countdown lets you cancel with Esc")
}

pub fn apply_schedule(f: &Form, base: &Config) -> Result<Config> {
    let mut c = base.clone();
    for (label, id) in [("start", "start"), ("stop", "stop")] {
        if NaiveTime::parse_from_str(f.get(id).trim(), "%H:%M").is_err() {
            bail!("the {label} time must look like 07:30");
        }
    }
    c.schedule.enabled = f.get_bool("enabled");
    c.schedule.start = f.get("start").trim().to_string();
    c.schedule.stop = f.get("stop").trim().to_string();
    for i in 0..7 {
        c.schedule.days[i] = f.get_bool(DAY_IDS[i]);
    }
    c.schedule.limit_kib = f.get_u64("limit");
    c.after_queue = PostAction::from_label(f.get("after"));
    Ok(c)
}

// ----------------------------------------------------------- properties

pub fn properties_form(d: &Download) -> Form {
    let opt = |o: &Option<String>| o.clone().unwrap_or_default();
    Form::new(format!("Properties — {}", d.display_name()))
        .text("url", "Link", &d.url, "Editable while the download is not running")
        .text("dir", "Save to", &d.dir.to_string_lossy(), "Applies to the next start")
        .number("connections", "Connections", d.connections as u64, "Applies to the next start")
        .number("limit", "Speed limit (KiB/s)", d.speed_limit_kib, "Applies immediately; 0 = unlimited")
        .text("referer", "Referer", &opt(&d.referer), "")
        .text("cookies", "Cookies", &opt(&d.cookies), "")
        .text("user_agent", "User agent", &opt(&d.user_agent), "Empty = default")
        .text("username", "User name", &opt(&d.username), "")
        .password("password", "Password", &opt(&d.password), "")
        .text("checksum", "Checksum", &d.checksum.as_ref().map(|c| c.to_string()).unwrap_or_default(), "sha256:<hex>; empty = none")
        .text("mirrors", "Mirrors", &d.mirrors.join(" "), "Space separated")
}

pub fn apply_properties(f: &Form, d: &mut Download) -> Result<()> {
    let opt = |id: &str| Some(f.get(id).trim().to_string()).filter(|s| !s.is_empty());
    let checksum = match opt("checksum") {
        Some(c) => Some(c.parse().map_err(|e| anyhow!("checksum: {e}"))?),
        None => None,
    };
    let url = f.get("url").trim().to_string();
    if url.is_empty() {
        bail!("the link cannot be empty");
    }
    if !d.status.is_active() {
        d.url = url;
    }
    d.dir = PathBuf::from(f.get("dir").trim());
    d.dir_fixed = true;
    d.connections = f.get_u64("connections").clamp(1, 32) as u32;
    d.speed_limit_kib = f.get_u64("limit");
    d.referer = opt("referer");
    d.cookies = opt("cookies");
    d.user_agent = opt("user_agent");
    d.username = opt("username");
    d.password = opt("password");
    d.checksum = checksum;
    d.mirrors = f.get("mirrors").split_whitespace().map(str::to_string).collect();
    Ok(())
}
