//! HTTP/HTTPS engine: multi-connection downloads split into pieces, with resume,
//! mirror rotation, retries and bandwidth limiting.

use std::io::SeekFrom;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use reqwest::header::{
    HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, COOKIE, ETAG,
    IF_RANGE, LAST_MODIFIED, RANGE, REFERER, USER_AGENT,
};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{
    backoff, fatal, io_error, is_fatal, sleep_or_cancel, target_dir, verify_checksum, Fatal, Job, Meta, Outcome,
    Progress,
};
use crate::category::Category;
use crate::config::Config;
use crate::limiter::RateLimiter;
use crate::model::{Download, Piece};
use crate::util;

const MIB: u64 = 1 << 20;

/// Builds an HTTP client honouring the proxy, TLS and timeout settings.
pub fn build_client(cfg: &Config) -> Result<Client> {
    let timeout = Duration::from_secs(cfg.timeout_secs.max(5));
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::limited(20))
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .danger_accept_invalid_certs(cfg.accept_invalid_certs)
        .pool_idle_timeout(Duration::from_secs(30));
    if !cfg.proxy.trim().is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(cfg.proxy.trim())?);
    }
    Ok(builder.build()?)
}

/// Creates a GET request carrying the per-download headers (referer, cookies, auth, ...).
pub fn request(client: &Client, cfg: &Config, dl: &Download, url: &str) -> RequestBuilder {
    let ua = dl.user_agent.as_deref().unwrap_or(&cfg.user_agent);
    let mut rb = client.get(url).header(USER_AGENT, ua).header(ACCEPT_ENCODING, "identity");
    if let Some(r) = &dl.referer {
        rb = rb.header(REFERER, r);
    }
    if let Some(c) = &dl.cookies {
        rb = rb.header(COOKIE, c);
    }
    for (k, v) in &dl.headers {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            rb = rb.header(name, value);
        }
    }
    if let Some(user) = &dl.username {
        rb = rb.basic_auth(user, dl.password.as_deref());
    }
    rb
}

fn status_error(status: StatusCode) -> anyhow::Error {
    let msg = match status.as_u16() {
        401 => "HTTP 401 Unauthorized (set a user name and password in the download properties)".to_string(),
        403 => "HTTP 403 Forbidden (try setting a referer or cookies)".to_string(),
        _ => format!("HTTP {status}"),
    };
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::REQUEST_TIMEOUT {
        anyhow!(msg)
    } else {
        anyhow::Error::new(Fatal(msg))
    }
}

/// What the server told us about the resource.
struct Probe {
    total: Option<u64>,
    resumable: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    name: Option<String>,
    is_html: bool,
    /// Kept when the server ignored the Range header, so the body can be streamed directly.
    response: Option<Response>,
}

fn header_string(resp: &Response, name: HeaderName) -> Option<String> {
    resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn probe_from(resp: &Response) -> Probe {
    let name = header_string(resp, CONTENT_DISPOSITION)
        .and_then(|v| util::filename_from_content_disposition(&v))
        .or_else(|| util::filename_from_url(resp.url()));
    Probe {
        total: None,
        resumable: false,
        etag: header_string(resp, ETAG),
        last_modified: header_string(resp, LAST_MODIFIED),
        name,
        is_html: header_string(resp, CONTENT_TYPE).map(|c| c.to_ascii_lowercase().starts_with("text/html")).unwrap_or(false),
        response: None,
    }
}

/// Parses the total size out of `Content-Range: bytes 0-0/12345`.
fn parse_content_range_total(value: &str) -> Option<u64> {
    value.rsplit('/').next()?.trim().parse().ok()
}

async fn probe(client: &Client, job: &Job, url: &str) -> Result<Probe> {
    let ranged = request(client, &job.config, &job.dl, url).header(RANGE, "bytes=0-0");
    let resp = ranged.send().await?;
    let status = resp.status();
    if status == StatusCode::PARTIAL_CONTENT {
        let total = header_string(&resp, CONTENT_RANGE).and_then(|v| parse_content_range_total(&v));
        let mut p = probe_from(&resp);
        p.total = total;
        p.resumable = total.is_some();
        return Ok(p);
    }
    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        let mut p = probe_from(&resp);
        p.total = Some(0);
        return Ok(p);
    }
    if status.is_success() {
        let mut p = probe_from(&resp);
        p.total = resp.content_length();
        p.response = Some(resp);
        return Ok(p);
    }
    if matches!(status.as_u16(), 401 | 404 | 410) || status.is_server_error() {
        return Err(status_error(status));
    }
    // Some servers reject Range requests outright: retry with a plain GET.
    let resp = request(client, &job.config, &job.dl, url).send().await?;
    if !resp.status().is_success() {
        return Err(status_error(resp.status()));
    }
    let mut p = probe_from(&resp);
    p.total = resp.content_length();
    p.response = Some(resp);
    Ok(p)
}

/// Splits a file into pieces that connections pull from a shared queue.
pub fn make_pieces(total: u64, connections: u32) -> Vec<Piece> {
    let piece_size = (total / (connections.max(1) as u64 * 4)).clamp(MIB, 32 * MIB);
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < total {
        let end = (start + piece_size - 1).min(total - 1);
        pieces.push(Piece { start, end, done: 0 });
        start = end + 1;
    }
    pieces
}

pub async fn run(job: Job) -> Result<Outcome> {
    let mut attempt = 0u32;
    loop {
        match run_once(&job).await {
            Ok(outcome) => return Ok(outcome),
            Err(_) if job.cancel.is_cancelled() => return Ok(Outcome::Paused),
            Err(e) if is_fatal(&e) => return Err(e),
            Err(e) => {
                attempt += 1;
                if attempt > job.config.max_retries {
                    return Err(e.context(format!("giving up after {} retries", job.config.max_retries)));
                }
                job.progress.set_detail(format!("Retry {attempt}/{}: {}", job.config.max_retries, util::one_line(&e)));
                if sleep_or_cancel(&job.cancel, backoff(attempt, job.config.retry_delay_secs)).await {
                    return Ok(Outcome::Paused);
                }
            }
        }
    }
}

fn validators_match(old: &Option<String>, new: &Option<String>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

async fn run_once(job: &Job) -> Result<Outcome> {
    let client = build_client(&job.config)?;
    let mut urls = vec![job.dl.url.clone()];
    urls.extend(job.dl.mirrors.iter().cloned());

    // 1. Ask the server about the file (the first reachable mirror wins).
    let mut chosen = None;
    let mut first_error = None;
    for (i, url) in urls.iter().enumerate() {
        match probe(&client, job, url).await {
            Ok(p) => {
                chosen = Some((i, p));
                break;
            }
            Err(e) => {
                if job.cancel.is_cancelled() {
                    return Ok(Outcome::Paused);
                }
                first_error.get_or_insert(e);
            }
        }
    }
    let Some((chosen_idx, probe)) = chosen else {
        return Err(first_error.unwrap_or_else(|| anyhow!("no reachable URL")));
    };
    urls.swap(0, chosen_idx);
    if probe.is_html && job.dl.detect_video {
        return Ok(Outcome::SwitchToVideo);
    }

    // 2. Is the data we already have still valid?
    let had_progress = job.progress.has_pieces() && job.progress.downloaded.load(Ordering::Relaxed) > 0;
    let unchanged = probe.resumable
        && probe.total == job.dl.total
        && validators_match(&job.dl.etag, &probe.etag)
        && validators_match(&job.dl.last_modified, &probe.last_modified);
    if had_progress && !unchanged {
        job.progress.clear_pieces();
        job.progress.downloaded.store(0, Ordering::Relaxed);
        job.emit_meta(Meta { reset: true, ..Meta::default() });
    }

    // 3. Resolve name and directory.
    let (name, dir) = if job.dl.name.is_empty() {
        let raw = probe.name.clone().unwrap_or_else(|| "download".to_string());
        let clean = util::sanitize_filename(&raw);
        let category = Category::from_name(&clean);
        let dir = target_dir(&job.config, &job.dl, category);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| io_error("creating the download folder", e))?;
        let name = util::unique_name(&dir, &clean);
        job.emit_meta(Meta {
            name: Some(name.clone()),
            dir: Some(dir.clone()),
            category: Some(category),
            ..Meta::default()
        });
        (name, dir)
    } else {
        tokio::fs::create_dir_all(&job.dl.dir).await.map_err(|e| io_error("creating the download folder", e))?;
        (job.dl.name.clone(), job.dl.dir.clone())
    };
    let part = dir.join(format!("{name}.part"));

    // 4. Disk space check.
    if let Some(total) = probe.total {
        let remaining = total.saturating_sub(job.progress.downloaded.load(Ordering::Relaxed));
        if let Ok(free) = fs2::available_space(&dir) {
            if free < remaining {
                return fatal(format!(
                    "not enough disk space: {} needed, {} available",
                    util::format_bytes(remaining),
                    util::format_bytes(free)
                ));
            }
        }
    }
    job.progress.total.store(probe.total.unwrap_or(0), Ordering::Relaxed);
    job.emit_meta(Meta {
        total: probe.total,
        resumable: Some(probe.resumable),
        etag: probe.etag.clone(),
        last_modified: probe.last_modified.clone(),
        ..Meta::default()
    });

    // 5. Transfer.
    let outcome = match probe.total {
        Some(0) => {
            tokio::fs::File::create(&part).await.map_err(|e| io_error("creating the file", e))?;
            Outcome::Completed
        }
        Some(total) if probe.resumable => download_pieces(job, &client, &urls, &probe, &part, total).await?,
        _ => download_single(job, &client, &urls[0], probe, &part).await?,
    };
    if outcome != Outcome::Completed {
        return Ok(outcome);
    }
    finalize(job, &dir, &name).await
}

/// State shared by the connection workers of one download.
struct Shared {
    client: Client,
    urls: Vec<String>,
    dl: Download,
    cfg: Arc<Config>,
    part: std::path::PathBuf,
    validator: Option<String>,
    progress: Arc<Progress>,
    global: Arc<RateLimiter>,
    task: Arc<RateLimiter>,
    stop: CancellationToken,
}

impl Shared {
    async fn throttle(&self, n: u64) {
        self.global.acquire(n, &self.stop).await;
        self.task.acquire(n, &self.stop).await;
    }
}

async fn download_pieces(
    job: &Job,
    client: &Client,
    urls: &[String],
    probe: &Probe,
    part: &Path,
    total: u64,
) -> Result<Outcome> {
    // Make sure the part file and the piece table exist and agree with each other.
    if job.progress.has_pieces() && !part.exists() {
        job.progress.clear_pieces();
        job.progress.downloaded.store(0, Ordering::Relaxed);
    }
    if !job.progress.has_pieces() {
        let pieces = make_pieces(total, job.dl.connections);
        job.progress.set_pieces(pieces.clone());
        job.emit_meta(Meta { pieces: Some(pieces), ..Meta::default() });
        let file = tokio::fs::File::create(part).await.map_err(|e| io_error("creating the part file", e))?;
        if job.config.preallocate {
            file.set_len(total).await.map_err(|e| io_error("allocating disk space", e))?;
        }
    }

    let validator = match (&probe.etag, &probe.last_modified) {
        (Some(e), _) if !e.starts_with("W/") => Some(e.clone()),
        (_, Some(l)) => Some(l.clone()),
        _ => None,
    };
    let stop = job.cancel.child_token();
    let shared = Arc::new(Shared {
        client: client.clone(),
        urls: urls.to_vec(),
        dl: job.dl.clone(),
        cfg: job.config.clone(),
        part: part.to_path_buf(),
        validator,
        progress: job.progress.clone(),
        global: job.global_limiter.clone(),
        task: job.task_limiter.clone(),
        stop: stop.clone(),
    });

    let pending = job.progress.piece_snapshot().iter().filter(|p| !p.is_complete()).count();
    let workers = (job.dl.connections.clamp(1, 32) as usize).min(pending.max(1));
    let mut set = JoinSet::new();
    for index in 0..workers {
        set.spawn(worker(shared.clone(), index));
    }
    let mut first_error: Option<anyhow::Error> = None;
    while let Some(joined) = set.join_next().await {
        let result = joined.unwrap_or_else(|e| Err(anyhow!("worker crashed: {e}")));
        if let Err(e) = result {
            if first_error.is_none() {
                first_error = Some(e);
                stop.cancel();
            }
        }
    }
    job.progress.connections.store(0, Ordering::Relaxed);
    if let Some(e) = first_error {
        return if job.cancel.is_cancelled() { Ok(Outcome::Paused) } else { Err(e) };
    }
    if job.cancel.is_cancelled() {
        return Ok(Outcome::Paused);
    }
    if !job.progress.all_pieces_complete() {
        return Err(anyhow!("download incomplete"));
    }
    Ok(Outcome::Completed)
}

async fn worker(sh: Arc<Shared>, index: usize) -> Result<()> {
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&sh.part)
        .await
        .map_err(|e| io_error("opening the part file", e))?;
    let mut failures = 0u32;
    loop {
        if sh.stop.is_cancelled() {
            return Ok(());
        }
        let Some((idx, piece)) = sh.progress.claim_piece() else { return Ok(()) };
        let url = sh.urls[(index + failures as usize) % sh.urls.len()].clone();
        sh.progress.connections.fetch_add(1, Ordering::Relaxed);
        let result = fetch_piece(&sh, &mut file, idx, piece, &url).await;
        sh.progress.connections.fetch_sub(1, Ordering::Relaxed);
        sh.progress.release_piece(idx);
        match result {
            Ok(()) => failures = 0,
            Err(_) if sh.stop.is_cancelled() => return Ok(()),
            Err(e) if is_fatal(&e) => return Err(e),
            Err(e) => {
                failures += 1;
                if failures > sh.cfg.max_retries {
                    return Err(e.context("too many connection failures"));
                }
                sh.progress.set_detail(format!("Retry {failures}/{}: {}", sh.cfg.max_retries, util::one_line(&e)));
                if sleep_or_cancel(&sh.stop, backoff(failures, sh.cfg.retry_delay_secs)).await {
                    return Ok(());
                }
            }
        }
    }
}

async fn fetch_piece(sh: &Shared, file: &mut tokio::fs::File, idx: usize, piece: Piece, url: &str) -> Result<()> {
    let offset = piece.start + piece.done;
    let mut rb = request(&sh.client, &sh.cfg, &sh.dl, url).header(RANGE, format!("bytes={offset}-{}", piece.end));
    if let Some(v) = &sh.validator {
        rb = rb.header(IF_RANGE, v);
    }
    let resp = tokio::select! {
        r = rb.send() => r?,
        _ = sh.stop.cancelled() => return Ok(()),
    };
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {}
        StatusCode::OK => return fatal("the file changed on the server or ignores range requests; restart the download"),
        s => return Err(status_error(s)),
    }
    file.seek(SeekFrom::Start(offset)).await.map_err(|e| io_error("seeking in the part file", e))?;
    let mut remaining = piece.end - offset + 1;
    let mut stream = resp.bytes_stream();
    while remaining > 0 {
        let item = tokio::select! {
            i = stream.next() => i,
            _ = sh.stop.cancelled() => return Ok(()),
        };
        let Some(chunk) = item else { break };
        let chunk = chunk?;
        let take = (chunk.len() as u64).min(remaining);
        file.write_all(&chunk[..take as usize]).await.map_err(|e| io_error("writing to disk", e))?;
        remaining -= take;
        sh.progress.advance_piece(idx, take);
        sh.throttle(take).await;
    }
    if remaining > 0 {
        return Err(anyhow!("connection closed before the piece was complete"));
    }
    Ok(())
}

/// Fallback for servers without range support or without a known size.
async fn download_single(job: &Job, client: &Client, url: &str, probe: Probe, part: &Path) -> Result<Outcome> {
    let resp = match probe.response {
        Some(r) => r,
        None => {
            let r = request(client, &job.config, &job.dl, url).send().await?;
            if !r.status().is_success() {
                return Err(status_error(r.status()));
            }
            r
        }
    };
    let total = probe.total;
    job.progress.clear_pieces();
    job.progress.downloaded.store(0, Ordering::Relaxed);
    job.progress.connections.store(1, Ordering::Relaxed);
    let mut file = tokio::fs::File::create(part).await.map_err(|e| io_error("creating the part file", e))?;
    let mut stream = resp.bytes_stream();
    let mut written = 0u64;
    loop {
        let item = tokio::select! {
            i = stream.next() => i,
            _ = job.cancel.cancelled() => {
                job.progress.connections.store(0, Ordering::Relaxed);
                return Ok(Outcome::Paused);
            }
        };
        let Some(chunk) = item else { break };
        let chunk = chunk?;
        file.write_all(&chunk).await.map_err(|e| io_error("writing to disk", e))?;
        written += chunk.len() as u64;
        job.progress.downloaded.store(written, Ordering::Relaxed);
        job.throttle(chunk.len() as u64).await;
    }
    job.progress.connections.store(0, Ordering::Relaxed);
    if let Some(t) = total {
        if written != t {
            return Err(anyhow!("connection closed early ({written} of {t} bytes)"));
        }
    } else {
        job.progress.total.store(written, Ordering::Relaxed);
        job.emit_meta(Meta { total: Some(written), ..Meta::default() });
    }
    file.flush().await.map_err(|e| io_error("flushing", e))?;
    Ok(Outcome::Completed)
}

async fn finalize(job: &Job, dir: &Path, name: &str) -> Result<Outcome> {
    let part = dir.join(format!("{name}.part"));
    verify_checksum(job, &part).await?;
    let final_name = util::unique_final_name(dir, name);
    tokio::fs::rename(&part, dir.join(&final_name)).await.map_err(|e| io_error("renaming the finished file", e))?;
    let size = tokio::fs::metadata(dir.join(&final_name)).await.map(|m| m.len()).ok();
    job.emit_meta(Meta {
        name: if final_name != name { Some(final_name) } else { None },
        total: size,
        ..Meta::default()
    });
    Ok(Outcome::Completed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_cover_the_whole_file_without_gaps() {
        for total in [1u64, 1000, MIB, MIB + 1, 100 * MIB + 7, 5_000 * MIB] {
            let pieces = make_pieces(total, 8);
            assert_eq!(pieces[0].start, 0);
            assert_eq!(pieces.last().unwrap().end, total - 1);
            for w in pieces.windows(2) {
                assert_eq!(w[0].end + 1, w[1].start);
            }
        }
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(parse_content_range_total("bytes 0-0/12345"), Some(12345));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
    }
}
