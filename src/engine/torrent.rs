//! BitTorrent engine (magnet links and .torrent files) built on `librqbit`.

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions, TorrentStatsState};
use tokio::sync::OnceCell;

use super::{fatal, io_error, target_dir, Job, Meta, Outcome};
use crate::category::Category;
use crate::util;

static SESSION: OnceCell<Arc<Session>> = OnceCell::const_new();

async fn session(job: &Job) -> Result<Arc<Session>> {
    let session = SESSION
        .get_or_try_init(|| async {
            let proxy = job.config.proxy.trim();
            let opts = SessionOptions {
                disable_dht_persistence: true,
                persistence: None,
                fastresume: false,
                enable_upnp_port_forwarding: false,
                socks_proxy_url: proxy.starts_with("socks5").then(|| proxy.to_string()),
                ..Default::default()
            };
            Session::new_with_opts(job.config.download_dir.clone(), opts).await
        })
        .await?;
    Ok(session.clone())
}

pub async fn run(job: Job) -> Result<Outcome> {
    let session = session(&job).await?;
    let dir = target_dir(&job.config, &job.dl, Category::Torrent);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| io_error("creating the download folder", e))?;

    let source = job.dl.url.clone();
    let add = if source.starts_with("magnet:") || source.starts_with("http://") || source.starts_with("https://") {
        AddTorrent::from_url(source)
    } else {
        let bytes = tokio::fs::read(PathBuf::from(&source)).await.map_err(|e| io_error("reading the .torrent file", e))?;
        AddTorrent::from_bytes(bytes)
    };
    let limit = job.effective_limit_bps().min(u32::MAX as u64) as u32;
    let opts = AddTorrentOptions {
        output_folder: Some(dir.to_string_lossy().to_string()),
        overwrite: true,
        ratelimits: LimitsConfig { upload_bps: None, download_bps: NonZeroU32::new(limit) },
        ..Default::default()
    };
    job.progress.set_detail("Fetching metadata…");
    let response = tokio::select! {
        r = session.add_torrent(add, Some(opts)) => r?,
        _ = job.cancel.cancelled() => return Ok(Outcome::Paused),
    };
    let (id, handle) = match response {
        AddTorrentResponse::Added(id, h) | AddTorrentResponse::AlreadyManaged(id, h) => (id, h),
        AddTorrentResponse::ListOnly(_) => return fatal("unexpected list-only response"),
    };

    job.progress.external_speed.store(true, Ordering::Relaxed);
    let mut announced: Option<String> = None;
    let outcome = loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = job.cancel.cancelled() => break Outcome::Paused,
        }
        if let Some(name) = handle.name() {
            if announced.as_deref() != Some(name.as_str()) {
                let name = util::sanitize_filename(&name);
                job.emit_meta(Meta {
                    name: Some(name.clone()),
                    dir: Some(dir.clone()),
                    category: Some(Category::Torrent),
                    ..Meta::default()
                });
                announced = Some(name);
            }
        }
        let stats = handle.stats();
        if let Some(err) = &stats.error {
            let _ = session.delete(id.into(), false).await;
            return Err(anyhow!("torrent error: {err}"));
        }
        job.progress.total.store(stats.total_bytes, Ordering::Relaxed);
        job.progress.downloaded.store(stats.progress_bytes, Ordering::Relaxed);
        match &stats.live {
            Some(live) => {
                let speed = (live.download_speed.mbps * 1024.0 * 1024.0) as u64;
                job.progress.speed.store(speed, Ordering::Relaxed);
                let remaining = stats.total_bytes.saturating_sub(stats.progress_bytes);
                let eta = if speed > 0 { remaining / speed } else { u64::MAX };
                job.progress.eta.store(eta, Ordering::Relaxed);
                job.progress.connections.store(1, Ordering::Relaxed);
                job.progress.set_detail(format!("Torrent: {}", state_label(&stats.state)));
            }
            None => {
                job.progress.speed.store(0, Ordering::Relaxed);
                job.progress.set_detail(format!("Torrent: {}", state_label(&stats.state)));
            }
        }
        if stats.finished {
            break Outcome::Completed;
        }
    };
    // Stop the torrent (files stay on disk); a later resume re-checks them.
    let _ = session.delete(id.into(), false).await;
    job.progress.connections.store(0, Ordering::Relaxed);
    Ok(outcome)
}

fn state_label(state: &TorrentStatsState) -> &'static str {
    match state {
        TorrentStatsState::Initializing => "checking files",
        TorrentStatsState::Live => "downloading",
        TorrentStatsState::Paused => "paused",
        TorrentStatsState::Error => "error",
    }
}
