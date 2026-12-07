//! Download engines. Each engine turns a [`Download`] into bytes on disk and reports progress
//! through a shared [`Progress`] object and a channel of [`Event`]s.

pub mod ftp;
pub mod http;
#[cfg(feature = "torrent")]
pub mod torrent;
pub mod video;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::category::Category;
use crate::config::{Config, Paths};
use crate::limiter::RateLimiter;
use crate::model::{Download, DownloadId, Kind, Piece, TorrentFile};

/// How a task ended when it did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    /// Stopped on request; resumable later.
    Paused,
    /// The HTTP link is a web page: hand it over to the video engine.
    SwitchToVideo,
}

/// Information discovered by an engine that must be stored on the download.
#[derive(Debug, Default, Clone)]
pub struct Meta {
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    pub category: Option<Category>,
    pub total: Option<u64>,
    pub resumable: Option<bool>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub pieces: Option<Vec<Piece>>,
    /// Files of a torrent, reported once its metadata is known.
    pub files: Option<Vec<TorrentFile>>,
    /// Forget previously downloaded data (the remote file changed).
    pub reset: bool,
}

pub enum Event {
    Meta(DownloadId, Meta),
    Finished(DownloadId, Result<Outcome>),
}

/// Live progress shared between an engine task and the manager.
#[derive(Default)]
pub struct Progress {
    pub downloaded: AtomicU64,
    /// Zero when unknown.
    pub total: AtomicU64,
    /// Engines that measure their own speed set `external_speed` and fill `speed`.
    pub speed: AtomicU64,
    pub external_speed: AtomicBool,
    /// `u64::MAX` means unknown (only used with `external_speed`).
    pub eta: AtomicU64,
    pub connections: AtomicU32,
    /// True while verifying, merging, etc.
    pub processing: AtomicBool,
    table: Mutex<PieceTable>,
    detail: Mutex<String>,
}

#[derive(Default)]
struct PieceTable {
    pieces: Vec<Piece>,
    claimed: Vec<bool>,
}

impl Progress {
    pub fn new(dl: &Download) -> Arc<Self> {
        let p = Progress::default();
        p.downloaded.store(dl.downloaded, Ordering::Relaxed);
        p.total.store(dl.total.unwrap_or(0), Ordering::Relaxed);
        p.eta.store(u64::MAX, Ordering::Relaxed);
        if !dl.pieces.is_empty() {
            p.set_pieces(dl.pieces.clone());
        }
        Arc::new(p)
    }

    pub fn set_pieces(&self, pieces: Vec<Piece>) {
        let done: u64 = pieces.iter().map(|p| p.done.min(p.len())).sum();
        self.downloaded.store(done, Ordering::Relaxed);
        let mut t = self.table.lock().unwrap();
        t.claimed = vec![false; pieces.len()];
        t.pieces = pieces;
    }

    pub fn clear_pieces(&self) {
        let mut t = self.table.lock().unwrap();
        t.pieces.clear();
        t.claimed.clear();
    }

    pub fn has_pieces(&self) -> bool {
        !self.table.lock().unwrap().pieces.is_empty()
    }

    /// Claims the next unfinished, unclaimed piece. Returns its index and current state.
    pub fn claim_piece(&self) -> Option<(usize, Piece)> {
        let mut t = self.table.lock().unwrap();
        let idx = (0..t.pieces.len()).find(|&i| !t.claimed[i] && !t.pieces[i].is_complete())?;
        t.claimed[idx] = true;
        Some((idx, t.pieces[idx]))
    }

    pub fn release_piece(&self, idx: usize) {
        let mut t = self.table.lock().unwrap();
        if idx < t.claimed.len() {
            t.claimed[idx] = false;
        }
    }

    /// Records `n` freshly written bytes for a piece.
    pub fn advance_piece(&self, idx: usize, n: u64) {
        let mut t = self.table.lock().unwrap();
        if let Some(p) = t.pieces.get_mut(idx) {
            p.done = (p.done + n).min(p.len());
        }
        drop(t);
        self.downloaded.fetch_add(n, Ordering::Relaxed);
    }

    pub fn piece_snapshot(&self) -> Vec<Piece> {
        self.table.lock().unwrap().pieces.clone()
    }

    pub fn all_pieces_complete(&self) -> bool {
        let t = self.table.lock().unwrap();
        !t.pieces.is_empty() && t.pieces.iter().all(|p| p.is_complete())
    }

    pub fn set_detail(&self, text: impl Into<String>) {
        *self.detail.lock().unwrap() = text.into();
    }

    pub fn detail(&self) -> String {
        self.detail.lock().unwrap().clone()
    }
}

/// Everything an engine needs to run one download.
pub struct Job {
    pub dl: Download,
    pub progress: Arc<Progress>,
    pub global_limiter: Arc<RateLimiter>,
    pub task_limiter: Arc<RateLimiter>,
    pub cancel: CancellationToken,
    pub config: Arc<Config>,
    pub paths: Arc<Paths>,
    pub events: mpsc::UnboundedSender<Event>,
}

impl Job {
    pub fn emit_meta(&self, meta: Meta) {
        let _ = self.events.send(Event::Meta(self.dl.id, meta));
    }

    /// Applies both the global and the per-download limit to `n` transferred bytes.
    pub async fn throttle(&self, n: u64) {
        self.global_limiter.acquire(n, &self.cancel).await;
        self.task_limiter.acquire(n, &self.cancel).await;
    }

    /// Effective speed limit in bytes/s for engines that delegate throttling (0 = none).
    pub fn effective_limit_bps(&self) -> u64 {
        let (a, b) = (self.global_limiter.rate(), self.task_limiter.rate());
        match (a, b) {
            (0, x) | (x, 0) => x,
            (a, b) => a.min(b),
        }
    }
}

/// Error that must not be retried (bad status, missing file, disk full, ...).
#[derive(Debug)]
pub struct Fatal(pub String);

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Fatal {}

pub fn fatal<T>(msg: impl Into<String>) -> Result<T> {
    Err(anyhow::Error::new(Fatal(msg.into())))
}

pub fn is_fatal(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Fatal>().is_some()
}

/// Maps I/O errors that retrying cannot fix to [`Fatal`].
pub fn io_error(context: &str, err: std::io::Error) -> anyhow::Error {
    use std::io::ErrorKind::*;
    let hard = matches!(err.kind(), PermissionDenied | NotFound | StorageFull | ReadOnlyFilesystem | QuotaExceeded);
    let msg = format!("{context}: {err}");
    if hard {
        anyhow::Error::new(Fatal(msg))
    } else {
        anyhow!(msg)
    }
}

/// Sleeps for `d`; returns true if the token was cancelled first.
pub async fn sleep_or_cancel(token: &CancellationToken, d: Duration) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => false,
        _ = token.cancelled() => true,
    }
}

/// Exponential backoff: base, 2*base, 4*base ... capped at one minute.
pub fn backoff(attempt: u32, base_secs: u64) -> Duration {
    let secs = base_secs.max(1).saturating_mul(1u64 << attempt.saturating_sub(1).min(6));
    Duration::from_secs(secs.min(60))
}

/// Picks the target directory for a file once its category is known.
pub fn target_dir(config: &Config, dl: &Download, category: Category) -> PathBuf {
    if dl.dir_fixed || !config.organize_by_category {
        dl.dir.clone()
    } else {
        config.download_dir.join(category.folder())
    }
}

/// What a torrent contains, read from its metadata.
pub struct TorrentListing {
    pub name: String,
    pub files: Vec<TorrentFile>,
}

/// Reads the file list of a magnet link or `.torrent` file without downloading anything.
pub async fn inspect_torrent(config: &Config, source: &str) -> Result<TorrentListing> {
    #[cfg(feature = "torrent")]
    {
        torrent::inspect(config, source).await
    }
    #[cfg(not(feature = "torrent"))]
    {
        let _ = (config, source);
        fatal("this build of rfdm does not include BitTorrent support (feature `torrent`)")
    }
}

/// Runs the engine matching the download kind.
pub async fn run(job: Job) -> Result<Outcome> {
    match job.dl.kind {
        Kind::Http => http::run(job).await,
        Kind::Ftp => ftp::run(job).await,
        Kind::Video => video::run(job).await,
        #[cfg(feature = "torrent")]
        Kind::Torrent => torrent::run(job).await,
        #[cfg(not(feature = "torrent"))]
        Kind::Torrent => fatal("this build of rfdm does not include BitTorrent support (feature `torrent`)"),
    }
}

/// Verifies the checksum of a finished file, if one was provided.
pub async fn verify_checksum(job: &Job, path: &std::path::Path) -> Result<()> {
    let Some(expected) = job.dl.checksum.clone() else { return Ok(()) };
    job.progress.processing.store(true, Ordering::Relaxed);
    job.progress.set_detail(format!("Verifying {}…", expected.algo.name()));
    let path = path.to_path_buf();
    let exp = expected.clone();
    let ok = tokio::task::spawn_blocking(move || crate::checksum::verify_file(&path, &exp))
        .await
        .map_err(|e| anyhow!(e))??;
    job.progress.processing.store(false, Ordering::Relaxed);
    job.progress.set_detail("");
    if ok {
        Ok(())
    } else {
        fatal(format!("checksum mismatch (expected {expected})"))
    }
}
