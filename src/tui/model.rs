//! Core data model: downloads, their state and their options.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::category::Category;
use crate::checksum::Checksum;

pub type DownloadId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Queued,
    Connecting,
    Downloading,
    /// Verifying a checksum, merging video streams, etc.
    Processing,
    Paused,
    Completed,
    Failed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Queued => "Queued",
            Status::Connecting => "Connecting",
            Status::Downloading => "Downloading",
            Status::Processing => "Processing",
            Status::Paused => "Paused",
            Status::Completed => "Completed",
            Status::Failed => "Failed",
        }
    }

    /// True while a task is (or should be) running for this download.
    pub fn is_active(self) -> bool {
        matches!(self, Status::Connecting | Status::Downloading | Status::Processing)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Http,
    Ftp,
    Video,
    Torrent,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Http => "HTTP",
            Kind::Ftp => "FTP",
            Kind::Video => "Video",
            Kind::Torrent => "Torrent",
        }
    }
}

/// A contiguous byte range of a file; `end` is inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub start: u64,
    pub end: u64,
    pub done: u64,
}

impl Piece {
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    pub fn is_complete(&self) -> bool {
        self.done >= self.len()
    }
}

/// One file inside a torrent, with the user's choice of downloading it or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFile {
    /// Path relative to the torrent folder, always with `/` separators.
    pub path: String,
    pub size: u64,
    pub selected: bool,
}

impl TorrentFile {
    /// BEP 47 padding files (`.pad/<size>`) only align data to piece boundaries; they are never
    /// shown to the user and are always kept.
    pub fn is_padding(&self) -> bool {
        self.path.starts_with(".pad/") || self.path.contains("/.pad/")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoQuality {
    Best,
    P2160,
    P1440,
    P1080,
    P720,
    P480,
    P360,
    AudioOnly,
}

impl VideoQuality {
    pub const ALL: [VideoQuality; 8] = [
        VideoQuality::Best,
        VideoQuality::P2160,
        VideoQuality::P1440,
        VideoQuality::P1080,
        VideoQuality::P720,
        VideoQuality::P480,
        VideoQuality::P360,
        VideoQuality::AudioOnly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VideoQuality::Best => "Best",
            VideoQuality::P2160 => "2160p",
            VideoQuality::P1440 => "1440p",
            VideoQuality::P1080 => "1080p",
            VideoQuality::P720 => "720p",
            VideoQuality::P480 => "480p",
            VideoQuality::P360 => "360p",
            VideoQuality::AudioOnly => "Audio only",
        }
    }

    pub fn from_label(s: &str) -> VideoQuality {
        Self::ALL.iter().copied().find(|q| q.label() == s).unwrap_or(VideoQuality::Best)
    }

    pub fn height(self) -> Option<u32> {
        match self {
            VideoQuality::P2160 => Some(2160),
            VideoQuality::P1440 => Some(1440),
            VideoQuality::P1080 => Some(1080),
            VideoQuality::P720 => Some(720),
            VideoQuality::P480 => Some(480),
            VideoQuality::P360 => Some(360),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoOptions {
    pub quality: VideoQuality,
    /// Audio format used for "Audio only": mp3, m4a, opus, flac, wav or best.
    pub audio_format: String,
    pub subtitles: bool,
    pub sub_langs: String,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub playlist: bool,
    /// Raw yt-dlp format selector; overrides `quality` when non-empty.
    pub custom_format: String,
    /// Browser name for `--cookies-from-browser` (firefox, chrome, ...).
    pub cookies_from_browser: String,
    /// Extra raw yt-dlp arguments, split on whitespace.
    pub extra_args: String,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            quality: VideoQuality::Best,
            audio_format: "mp3".to_string(),
            subtitles: false,
            sub_langs: "en.*,fr.*".to_string(),
            embed_thumbnail: false,
            embed_metadata: true,
            playlist: false,
            custom_format: String::new(),
            cookies_from_browser: String::new(),
            extra_args: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    pub id: DownloadId,
    pub url: String,
    pub mirrors: Vec<String>,
    pub kind: Kind,
    /// When true, an HTML answer from an HTTP URL switches the task to the video engine.
    pub detect_video: bool,
    /// Final file name; empty until it is resolved from the server.
    pub name: String,
    pub dir: PathBuf,
    /// True when the user explicitly chose the directory (disables category sorting).
    pub dir_fixed: bool,
    pub category: Category,
    pub total: Option<u64>,
    pub downloaded: u64,
    pub status: Status,
    pub error: Option<String>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub pieces: Vec<Piece>,
    pub connections: u32,
    /// Per-download speed limit in KiB/s (0 = unlimited).
    pub speed_limit_kib: u64,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
    pub headers: Vec<(String, String)>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub checksum: Option<Checksum>,
    pub video: Option<VideoOptions>,
    /// Files of a torrent (filled once the metadata is known) and which of them to download.
    #[serde(default)]
    pub files: Vec<TorrentFile>,
    pub added_at: i64,
    pub completed_at: Option<i64>,
    /// Queue order: lower numbers start first.
    pub position: u64,

    #[serde(skip)]
    pub speed: u64,
    #[serde(skip)]
    pub eta: Option<u64>,
    #[serde(skip)]
    pub detail: String,
    #[serde(skip)]
    pub active_connections: u32,
}

impl Download {
    /// Full path of the finished file (or folder, for torrents and playlists).
    pub fn final_path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }

    pub fn part_path(&self) -> PathBuf {
        self.dir.join(format!("{}.part", self.name))
    }

    /// Progress between 0.0 and 1.0, or `None` when the total size is unknown.
    pub fn fraction(&self) -> Option<f64> {
        match self.total {
            Some(t) if t > 0 => Some((self.downloaded as f64 / t as f64).min(1.0)),
            _ if self.status == Status::Completed => Some(1.0),
            _ => None,
        }
    }

    /// Display name, falling back to the URL while the real name is unknown.
    pub fn display_name(&self) -> String {
        if self.name.is_empty() {
            self.url.clone()
        } else {
            self.name.clone()
        }
    }
}

/// Everything needed to create a new download.
#[derive(Debug, Clone, Default)]
pub struct NewDownload {
    pub url: String,
    pub mirrors: Vec<String>,
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    pub connections: Option<u32>,
    pub speed_limit_kib: u64,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
    pub headers: Vec<(String, String)>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub checksum: Option<Checksum>,
    pub kind: KindChoice,
    pub video: Option<VideoOptions>,
    /// File selection chosen before the torrent was added.
    pub torrent_files: Option<Vec<TorrentFile>>,
    /// Start immediately (queued) instead of adding in the paused state.
    pub start: bool,
    pub expected_size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KindChoice {
    /// Known video sites use the video engine, everything else the HTTP/FTP/torrent engines.
    #[default]
    Auto,
    /// Force the video engine (yt-dlp).
    Video,
}
