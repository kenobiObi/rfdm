//! BitTorrent engine (magnet links and .torrent files) built on `librqbit`.

use std::net::{SocketAddr, ToSocketAddrs};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions, TorrentStatsState};
use tokio::sync::OnceCell;

use super::{fatal, io_error, target_dir, Job, Meta, Outcome, TorrentListing};
use crate::category::Category;
use crate::config::Config;
use crate::model::TorrentFile;
use crate::{detect, util};

/// One shared session (DHT, listening port) plus the root folder it was created with.
static SESSION: OnceCell<(Arc<Session>, PathBuf)> = OnceCell::const_new();

async fn shared_session(config: &Config) -> Result<(Arc<Session>, PathBuf)> {
    let session = SESSION
        .get_or_try_init(|| async {
            let proxy = config.proxy.trim();
            let opts = SessionOptions {
                disable_dht_persistence: true,
                persistence: None,
                fastresume: false,
                enable_upnp_port_forwarding: false,
                socks_proxy_url: proxy.starts_with("socks5").then(|| proxy.to_string()),
                ..Default::default()
            };
            let root = config.download_dir.clone();
            Ok::<_, anyhow::Error>((Session::new_with_opts(root.clone(), opts).await?, root))
        })
        .await?;
    Ok(session.clone())
}

/// Builds the librqbit input for a magnet link, an http(s) link to a .torrent, or a local file.
async fn torrent_input(source: &str) -> Result<AddTorrent<'static>> {
    if source.starts_with("magnet:") || source.starts_with("http://") || source.starts_with("https://") {
        Ok(AddTorrent::from_url(source.to_string()))
    } else {
        let bytes = tokio::fs::read(PathBuf::from(source)).await.map_err(|e| io_error("reading the .torrent file", e))?;
        Ok(AddTorrent::from_bytes(bytes))
    }
}

fn files_of(info: &librqbit::TorrentMetaV1Info<librqbit::ByteBufOwned>) -> Result<Vec<TorrentFile>> {
    let mut files = Vec::new();
    for details in info.iter_file_details()? {
        let path = details.filename.to_pathbuf()?.to_string_lossy().replace('\\', "/");
        files.push(TorrentFile { path, size: details.len, selected: true });
    }
    Ok(files)
}

/// Reads the name and file list of a torrent without downloading anything. For magnet links
/// this waits until the metadata has been received from peers.
pub async fn inspect(config: &Config, source: &str) -> Result<TorrentListing> {
    let (session, _) = shared_session(config).await?;
    let peers = initial_peers(source);
    let response = session
        .add_torrent(
            torrent_input(source).await?,
            Some(AddTorrentOptions { list_only: true, initial_peers: (!peers.is_empty()).then_some(peers), ..Default::default() }),
        )
        .await?;
    let AddTorrentResponse::ListOnly(listing) = response else {
        return fatal("unexpected response while reading the torrent metadata");
    };
    let name = listing
        .info
        .name
        .as_ref()
        .map(|n| String::from_utf8_lossy(AsRef::<[u8]>::as_ref(n)).to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "torrent".to_string());
    Ok(TorrentListing { name, files: files_of(&listing.info)? })
}

/// Peer hints from the magnet link (`x.pe`) and from the `RFDM_TORRENT_PEERS` environment
/// variable (comma separated `host:port`, handy on isolated networks).
fn initial_peers(source: &str) -> Vec<SocketAddr> {
    let mut hints: Vec<String> = detect::parse_magnet(source).map(|m| m.peers).unwrap_or_default();
    if let Ok(extra) = std::env::var("RFDM_TORRENT_PEERS") {
        hints.extend(extra.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    }
    hints.iter().filter_map(|h| h.to_socket_addrs().ok()).flatten().collect()
}

pub async fn run(job: Job) -> Result<Outcome> {
    let (session, root) = shared_session(&job.config).await?;
    let dir = target_dir(&job.config, &job.dl, Category::Torrent);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| io_error("creating the download folder", e))?;

    let source = job.dl.url.clone();
    let add = torrent_input(&source).await?;
    let peers = initial_peers(&source);
    let initial_peers = (!peers.is_empty()).then_some(peers);

    // Phase 1: resolve the metadata (instant for .torrent files, a swarm lookup for magnets)
    // without starting the transfer, to learn the real name and folder layout.
    job.progress.set_detail("Fetching metadata… (waiting for peers from trackers/DHT; pause and resume to retry)");
    let listing = tokio::select! {
        r = session.add_torrent(
            add,
            Some(AddTorrentOptions { list_only: true, initial_peers: initial_peers.clone(), ..Default::default() }),
        ) => r?,
        _ = job.cancel.cancelled() => return Ok(Outcome::Paused),
    };
    let AddTorrentResponse::ListOnly(listing) = listing else {
        return fatal("unexpected response while reading the torrent metadata");
    };
    // Multi-file torrents live in a folder named after the torrent; single files go straight in `dir`.
    let sub_folder = listing.output_folder.strip_prefix(&root).map(PathBuf::from).unwrap_or_default();
    let output = dir.join(&sub_folder);
    let display_name = listing
        .info
        .name
        .as_ref()
        .map(|n| String::from_utf8_lossy(AsRef::<[u8]>::as_ref(n)).to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "torrent".to_string());
    let name = util::sanitize_filename(&display_name);
    let files = files_of(&listing.info)?;
    // The user's selection applies when it describes this very file list.
    let selection: Vec<bool> = if job.dl.files.len() == files.len() && job.dl.files.iter().zip(&files).all(|(a, b)| a.path == b.path && a.size == b.size) {
        job.dl.files.iter().map(|f| f.selected).collect()
    } else {
        vec![true; files.len()]
    };
    if !selection.iter().any(|&s| s) {
        return fatal("no file selected: choose at least one file of the torrent");
    }
    let only_files: Option<Vec<usize>> =
        (!selection.iter().all(|&s| s)).then(|| selection.iter().enumerate().filter(|(_, &s)| s).map(|(i, _)| i).collect());
    let selected_total: u64 = files.iter().zip(&selection).filter(|(f, &s)| s && !f.is_padding()).map(|(f, _)| f.size).sum();
    let files: Vec<TorrentFile> = files.into_iter().zip(&selection).map(|(f, &s)| TorrentFile { selected: s, ..f }).collect();
    job.progress.total.store(selected_total, Ordering::Relaxed);
    job.emit_meta(Meta {
        name: Some(name),
        dir: Some(dir.clone()),
        category: Some(Category::Torrent),
        total: Some(selected_total),
        files: Some(files.clone()),
        ..Meta::default()
    });

    // Unselected files that already exist belong to the user; any other one the torrent client
    // creates while preparing the transfer is removed again at the end.
    let leftovers: Vec<PathBuf> = files
        .iter()
        .zip(&selection)
        .filter(|(f, &s)| !s && !f.is_padding())
        .map(|(f, _)| output.join(&f.path))
        .filter(|p| !p.exists())
        .collect();

    // Phase 2: the real download, from the metadata we already have.
    let limit = job.effective_limit_bps().min(u32::MAX as u64) as u32;
    let opts = AddTorrentOptions {
        output_folder: Some(output.to_string_lossy().to_string()),
        overwrite: true,
        only_files,
        initial_peers,
        ratelimits: LimitsConfig { upload_bps: None, download_bps: NonZeroU32::new(limit) },
        ..Default::default()
    };
    let response = session.add_torrent(AddTorrent::from_bytes(listing.torrent_bytes.clone()), Some(opts)).await?;
    let (id, handle) = match response {
        AddTorrentResponse::Added(id, h) | AddTorrentResponse::AlreadyManaged(id, h) => (id, h),
        AddTorrentResponse::ListOnly(_) => return fatal("unexpected list-only response"),
    };

    job.progress.external_speed.store(true, Ordering::Relaxed);
    let outcome = loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            _ = job.cancel.cancelled() => break Outcome::Paused,
        }
        let stats = handle.stats();
        if let Some(err) = &stats.error {
            let _ = session.delete(id.into(), false).await;
            remove_leftovers(&leftovers, &output);
            return Err(anyhow!("torrent error: {err}"));
        }
        job.progress.total.store(selected_total, Ordering::Relaxed);
        job.progress.downloaded.store(stats.progress_bytes.min(selected_total), Ordering::Relaxed);
        match &stats.live {
            Some(live) => {
                let speed = (live.download_speed.mbps * 1024.0 * 1024.0) as u64;
                job.progress.speed.store(speed, Ordering::Relaxed);
                let remaining = selected_total.saturating_sub(stats.progress_bytes);
                let eta = if speed > 0 { remaining / speed } else { u64::MAX };
                job.progress.eta.store(eta, Ordering::Relaxed);
                job.progress.connections.store(1, Ordering::Relaxed);
                let peers = &live.snapshot.peer_stats;
                job.progress.set_detail(format!(
                    "Torrent: {} — peers {} connected / {} known — uploaded {}",
                    state_label(&stats.state),
                    peers.live,
                    peers.seen,
                    util::format_bytes(stats.uploaded_bytes)
                ));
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
    remove_leftovers(&leftovers, &output);
    job.progress.connections.store(0, Ordering::Relaxed);
    Ok(outcome)
}

/// Removes the empty placeholder files of unselected torrent files, and the folders that
/// become empty, without ever touching `root` itself.
fn remove_leftovers(files: &[PathBuf], root: &std::path::Path) {
    for file in files {
        let _ = std::fs::remove_file(file);
        let mut dir = file.parent();
        while let Some(d) = dir {
            if d == root || std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
}

fn state_label(state: &TorrentStatsState) -> &'static str {
    match state {
        TorrentStatsState::Initializing => "checking files",
        TorrentStatsState::Live => "downloading",
        TorrentStatsState::Paused => "paused",
        TorrentStatsState::Error => "error",
    }
}
