//! Application configuration and the on-disk layout.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::model::VideoOptions;

/// All the files the application reads and writes.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_file: PathBuf,
    pub state_file: PathBuf,
    pub log_file: PathBuf,
    pub bin_dir: PathBuf,
    /// Private copies of the `.torrent` files that were added, so downloads survive moved files.
    pub torrent_dir: PathBuf,
}

impl Paths {
    /// Resolves the directories. In portable mode everything lives next to the executable.
    pub fn discover(portable: bool, config_override: Option<PathBuf>) -> Result<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let portable = portable || exe_dir.as_ref().map(|d| d.join("portable").exists()).unwrap_or(false);
        let (config_dir, data_dir) = if portable {
            let base = exe_dir.context("cannot locate the executable directory")?.join("rfdm-data");
            (base.clone(), base)
        } else {
            let dirs = directories::ProjectDirs::from("", "", "rfdm")
                .context("cannot determine the user directories")?;
            (dirs.config_dir().to_path_buf(), dirs.data_dir().to_path_buf())
        };
        std::fs::create_dir_all(&config_dir)?;
        std::fs::create_dir_all(&data_dir)?;
        let bin_dir = data_dir.join("bin");
        Ok(Self {
            config_file: config_override.unwrap_or_else(|| config_dir.join("config.toml")),
            state_file: data_dir.join("downloads.json"),
            log_file: data_dir.join("rfdm.log"),
            torrent_dir: data_dir.join("torrents"),
            bin_dir,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrafficMode {
    Unlimited,
    High,
    Medium,
    Low,
    Custom,
}

impl TrafficMode {
    pub const ALL: [TrafficMode; 5] = [
        TrafficMode::Unlimited,
        TrafficMode::High,
        TrafficMode::Medium,
        TrafficMode::Low,
        TrafficMode::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TrafficMode::Unlimited => "Unlimited",
            TrafficMode::High => "High",
            TrafficMode::Medium => "Medium",
            TrafficMode::Low => "Low",
            TrafficMode::Custom => "Custom",
        }
    }

    pub fn from_label(s: &str) -> TrafficMode {
        Self::ALL.iter().copied().find(|m| m.label() == s).unwrap_or(TrafficMode::Unlimited)
    }

    pub fn next(self) -> TrafficMode {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Traffic {
    pub mode: TrafficMode,
    pub high_kib: u64,
    pub medium_kib: u64,
    pub low_kib: u64,
    pub custom_kib: u64,
}

impl Default for Traffic {
    fn default() -> Self {
        Self { mode: TrafficMode::Unlimited, high_kib: 5_000, medium_kib: 1_000, low_kib: 200, custom_kib: 500 }
    }
}

impl Traffic {
    /// Global download limit in bytes per second (0 = unlimited).
    pub fn limit_bps(&self) -> u64 {
        let kib = match self.mode {
            TrafficMode::Unlimited => 0,
            TrafficMode::High => self.high_kib,
            TrafficMode::Medium => self.medium_kib,
            TrafficMode::Low => self.low_kib,
            TrafficMode::Custom => self.custom_kib,
        };
        kib * 1024
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostAction {
    None,
    Exit,
    Sleep,
    Hibernate,
    Shutdown,
}

impl PostAction {
    pub const ALL: [PostAction; 5] =
        [PostAction::None, PostAction::Exit, PostAction::Sleep, PostAction::Hibernate, PostAction::Shutdown];

    pub fn label(self) -> &'static str {
        match self {
            PostAction::None => "Do nothing",
            PostAction::Exit => "Quit rfdm",
            PostAction::Sleep => "Sleep",
            PostAction::Hibernate => "Hibernate",
            PostAction::Shutdown => "Shut down",
        }
    }

    pub fn from_label(s: &str) -> PostAction {
        Self::ALL.iter().copied().find(|a| a.label() == s).unwrap_or(PostAction::None)
    }

}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    /// Window start, `HH:MM` (24h, local time).
    pub start: String,
    /// Window end, `HH:MM`. A window may cross midnight.
    pub stop: String,
    /// Monday .. Sunday.
    pub days: [bool; 7],
    /// Speed limit applied during the window in KiB/s (0 = no extra limit).
    pub limit_kib: u64,
}

impl Default for Schedule {
    fn default() -> Self {
        Self { enabled: false, start: "01:00".into(), stop: "07:00".into(), days: [true; 7], limit_kib: 0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub enabled: bool,
    pub port: u16,
    /// Shared secret that browser integrations must send in the `X-Token` header.
    pub token: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let token: String = rand::thread_rng()
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(24)
            .map(char::from)
            .collect();
        Self { enabled: true, port: 9614, token }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// Path to yt-dlp; empty means "look in PATH or the data directory".
    pub ytdlp_path: String,
    /// Path to ffmpeg; empty means "look in PATH".
    pub ffmpeg_path: String,
    /// Download yt-dlp automatically when it is missing.
    pub auto_install_ytdlp: bool,
    pub defaults: VideoOptions,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self { ytdlp_path: String::new(), ffmpeg_path: String::new(), auto_install_ytdlp: true, defaults: VideoOptions::default() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub download_dir: PathBuf,
    pub organize_by_category: bool,
    /// Maximum number of simultaneously running downloads.
    pub max_active: usize,
    pub default_connections: u32,
    pub max_retries: u32,
    pub retry_delay_secs: u64,
    pub timeout_secs: u64,
    pub user_agent: String,
    /// `http://host:port`, `https://...` or `socks5://host:port`; empty disables the proxy.
    pub proxy: String,
    pub accept_invalid_certs: bool,
    pub preallocate: bool,
    pub resume_on_start: bool,
    pub bell_on_complete: bool,
    /// Shell command run after each completed download (env: RFDM_PATH, RFDM_NAME, RFDM_URL).
    pub on_complete_command: String,
    pub clipboard_monitor: bool,
    pub traffic: Traffic,
    pub schedule: Schedule,
    /// Action executed once the whole queue has finished.
    pub after_queue: PostAction,
    pub server: ServerConfig,
    pub video: VideoSettings,
}

impl Default for Config {
    fn default() -> Self {
        let download_dir = directories::UserDirs::new()
            .and_then(|d| d.download_dir().map(Path::to_path_buf))
            .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("downloads"));
        Self {
            download_dir,
            organize_by_category: true,
            max_active: 3,
            default_connections: 8,
            max_retries: 5,
            retry_delay_secs: 3,
            timeout_secs: 30,
            user_agent: format!("Mozilla/5.0 (compatible; rfdm/{})", env!("CARGO_PKG_VERSION")),
            proxy: String::new(),
            accept_invalid_certs: false,
            preallocate: true,
            resume_on_start: true,
            bell_on_complete: true,
            on_complete_command: String::new(),
            clipboard_monitor: false,
            traffic: Traffic::default(),
            schedule: Schedule::default(),
            after_queue: PostAction::None,
            server: ServerConfig::default(),
            video: VideoSettings::default(),
        }
    }
}

impl Config {
    /// Loads the configuration, creating a default file on first run.
    pub fn load(paths: &Paths) -> Result<Config> {
        match std::fs::read_to_string(&paths.config_file) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid configuration file {}", paths.config_file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let cfg = Config::default();
                cfg.save(paths)?;
                Ok(cfg)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        if let Some(parent) = paths.config_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        crate::store::write_private(&paths.config_file, text.as_bytes())
    }
}
