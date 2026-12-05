//! BitTorrent support for rfdm: magnet links and `.torrent` files.
//!
//! This module wraps the `librqbit` engine behind a small, UI-friendly API.
//! The rest of the application only needs [`TorrentManager`] and the plain
//! data types [`TorrentInfo`] and [`TorrentState`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, TorrentStatsState,
};

/// Identifier of a torrent inside the current session.
pub type TorrentId = usize;

/// Where a torrent comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TorrentSource {
    /// A `magnet:?xt=urn:btih:...` link.
    Magnet(String),
    /// A local `.torrent` file.
    File(PathBuf),
    /// An HTTP(S) URL pointing to a `.torrent` file.
    Url(String),
}

impl TorrentSource {
    /// Detects the kind of source from user input (pasted text or a path).
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim().trim_matches(|c| c == '"' || c == '\'');
        if input.is_empty() {
            bail!("empty torrent source");
        }
        if input.to_ascii_lowercase().starts_with("magnet:") {
            return Ok(Self::Magnet(input.to_string()));
        }
        let lower = input.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Ok(Self::Url(input.to_string()));
        }
        let path = PathBuf::from(input);
        if path.is_file() {
            return Ok(Self::File(path));
        }
        bail!("not a magnet link, a URL or an existing .torrent file: {input}")
    }

    /// Returns true if the text looks like something this module can handle.
    pub fn looks_like_torrent(input: &str) -> bool {
        let lower = input.trim().to_ascii_lowercase();
        lower.starts_with("magnet:") || lower.ends_with(".torrent")
    }
}

/// Simplified torrent state for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentState {
    /// Fetching metadata or checking existing files.
    Initializing,
    /// Downloading or seeding.
    Live,
    Paused,
    Error,
}

/// A read-only snapshot of one torrent, ready to be drawn in the UI.
#[derive(Debug, Clone)]
pub struct TorrentInfo {
    pub id: TorrentId,
    pub name: String,
    pub state: TorrentState,
    pub finished: bool,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    pub uploaded_bytes: u64,
    /// Download speed in bytes per second.
    pub download_bps: u64,
    /// Upload speed in bytes per second.
    pub upload_bps: u64,
    /// Human readable remaining time, when known.
    pub eta: Option<String>,
    pub error: Option<String>,
}

impl TorrentInfo {
    /// Progress between 0.0 and 1.0.
    pub fn progress(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.progress_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }
}

/// Owns the BitTorrent session (DHT, peers, trackers, disk I/O).
#[derive(Clone)]
pub struct TorrentManager {
    session: Arc<Session>,
}

impl TorrentManager {
    /// Starts a session that stores downloaded files in `download_dir`.
    pub async fn new(download_dir: impl Into<PathBuf>) -> Result<Self> {
        let download_dir = download_dir.into();
        std::fs::create_dir_all(&download_dir)
            .with_context(|| format!("cannot create {}", download_dir.display()))?;
        let session = Session::new(download_dir)
            .await
            .context("cannot start the torrent session")?;
        Ok(Self { session })
    }

    /// Adds a torrent from a magnet link.
    pub async fn add_magnet(&self, uri: &str) -> Result<TorrentId> {
        self.add(AddTorrent::from_url(uri.trim().to_string())).await
    }

    /// Adds a torrent from a local `.torrent` file.
    pub async fn add_file(&self, path: &Path) -> Result<TorrentId> {
        let bytes = tokio::fs::read(path)
            .await
            .with_context(|| format!("cannot read {}", path.display()))?;
        self.add(AddTorrent::from_bytes(bytes)).await
    }

    /// Adds a torrent from any supported source.
    pub async fn add_source(&self, source: &TorrentSource) -> Result<TorrentId> {
        match source {
            TorrentSource::Magnet(uri) => self.add_magnet(uri).await,
            TorrentSource::File(path) => self.add_file(path).await,
            TorrentSource::Url(url) => self.add(AddTorrent::from_url(url.clone())).await,
        }
    }

    /// Parses user input (magnet, URL or file path) and adds it.
    pub async fn add_input(&self, input: &str) -> Result<TorrentId> {
        let source = TorrentSource::parse(input)?;
        self.add_source(&source).await
    }

    async fn add(&self, add: AddTorrent<'_>) -> Result<TorrentId> {
        let options = AddTorrentOptions {
            // Allow resuming on top of files that already exist on disk.
            overwrite: true,
            ..Default::default()
        };
        match self
            .session
            .add_torrent(add, Some(options))
            .await
            .context("cannot add the torrent")?
        {
            AddTorrentResponse::Added(id, _) | AddTorrentResponse::AlreadyManaged(id, _) => Ok(id),
            AddTorrentResponse::ListOnly(_) => bail!("unexpected list-only response"),
        }
    }

    /// Pauses a torrent.
    pub async fn pause(&self, id: TorrentId) -> Result<()> {
        let handle = self.handle(id)?;
        self.session.pause(&handle).await
    }

    /// Resumes a paused torrent.
    pub async fn resume(&self, id: TorrentId) -> Result<()> {
        let handle = self.handle(id)?;
        self.session.unpause(&handle).await
    }

    /// Removes a torrent, optionally deleting the downloaded files.
    pub async fn remove(&self, id: TorrentId, delete_files: bool) -> Result<()> {
        self.session
            .delete(TorrentIdOrHash::Id(id), delete_files)
            .await
    }

    /// Returns a snapshot of all torrents, sorted by id.
    pub fn list(&self) -> Vec<TorrentInfo> {
        let mut infos: Vec<TorrentInfo> = self.session.with_torrents(|iter| {
            iter.map(|(id, handle)| {
                let stats = handle.stats();
                let (download_bps, upload_bps, eta) = match &stats.live {
                    Some(live) => (
                        live.download_speed.as_bytes(),
                        live.upload_speed.as_bytes(),
                        live.time_remaining.as_ref().map(|t| t.to_string()),
                    ),
                    None => (0, 0, None),
                };
                TorrentInfo {
                    id,
                    name: handle
                        .name()
                        .unwrap_or_else(|| format!("torrent {id} (fetching metadata)")),
                    state: match stats.state {
                        TorrentStatsState::Initializing { .. } => TorrentState::Initializing,
                        TorrentStatsState::Live => TorrentState::Live,
                        TorrentStatsState::Paused => TorrentState::Paused,
                        TorrentStatsState::Error => TorrentState::Error,
                    },
                    finished: stats.finished,
                    progress_bytes: stats.progress_bytes,
                    total_bytes: stats.total_bytes,
                    uploaded_bytes: stats.uploaded_bytes,
                    download_bps,
                    upload_bps,
                    eta,
                    error: stats.error,
                }
            })
            .collect()
        });
        infos.sort_by_key(|info| info.id);
        infos
    }

    /// Stops the session cleanly. Call it when the application quits.
    pub async fn shutdown(&self) {
        self.session.stop().await;
    }

    fn handle(&self, id: TorrentId) -> Result<Arc<librqbit::ManagedTorrent>> {
        self.session
            .get(TorrentIdOrHash::Id(id))
            .with_context(|| format!("torrent {id} not found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAGNET: &str = "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862";

    #[test]
    fn parses_magnet_links() {
        assert_eq!(
            TorrentSource::parse(MAGNET).unwrap(),
            TorrentSource::Magnet(MAGNET.to_string())
        );
        assert!(matches!(
            TorrentSource::parse(&format!("  \"{MAGNET}\"  ")).unwrap(),
            TorrentSource::Magnet(_)
        ));
    }

    #[test]
    fn parses_http_urls() {
        assert!(matches!(
            TorrentSource::parse("https://example.com/a.torrent").unwrap(),
            TorrentSource::Url(_)
        ));
    }

    #[test]
    fn parses_existing_torrent_files() {
        let path = std::env::temp_dir().join("rfdm_parse_test.torrent");
        std::fs::write(&path, b"d4:infod4:name1:aee").unwrap();
        let source = TorrentSource::parse(path.to_str().unwrap()).unwrap();
        assert_eq!(source, TorrentSource::File(path.clone()));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_invalid_input() {
        assert!(TorrentSource::parse("").is_err());
        assert!(TorrentSource::parse("   ").is_err());
        assert!(TorrentSource::parse("/no/such/file.torrent").is_err());
    }

    #[test]
    fn detects_torrent_like_text() {
        assert!(TorrentSource::looks_like_torrent(MAGNET));
        assert!(TorrentSource::looks_like_torrent("/tmp/linux.TORRENT"));
        assert!(!TorrentSource::looks_like_torrent("https://example.com/file.zip"));
    }

    #[test]
    fn progress_is_clamped() {
        let mut info = TorrentInfo {
            id: 0,
            name: String::new(),
            state: TorrentState::Live,
            finished: false,
            progress_bytes: 50,
            total_bytes: 200,
            uploaded_bytes: 0,
            download_bps: 0,
            upload_bps: 0,
            eta: None,
            error: None,
        };
        assert!((info.progress() - 0.25).abs() < f64::EPSILON);
        info.total_bytes = 0;
        assert_eq!(info.progress(), 0.0);
        info.total_bytes = 10;
        info.progress_bytes = 99;
        assert_eq!(info.progress(), 1.0);
    }
}
