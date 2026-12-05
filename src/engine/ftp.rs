//! FTP engine (single connection, resumable through `REST`).

use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{anyhow, Result};
use suppaftp::tokio::AsyncFtpStream;
use suppaftp::types::FileType;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use url::Url;

use super::{backoff, fatal, io_error, is_fatal, sleep_or_cancel, target_dir, verify_checksum, Job, Meta, Outcome};
use crate::category::Category;
use crate::util;

pub async fn run(job: Job) -> Result<Outcome> {
    let mut attempt = 0u32;
    loop {
        match run_once(&job).await {
            Ok(o) => return Ok(o),
            Err(_) if job.cancel.is_cancelled() => return Ok(Outcome::Paused),
            Err(e) if is_fatal(&e) => return Err(e),
            Err(e) => {
                attempt += 1;
                if attempt > job.config.max_retries {
                    return Err(e.context("giving up"));
                }
                job.progress.set_detail(format!("Retry {attempt}/{}: {}", job.config.max_retries, util::one_line(&e)));
                if sleep_or_cancel(&job.cancel, backoff(attempt, job.config.retry_delay_secs)).await {
                    return Ok(Outcome::Paused);
                }
            }
        }
    }
}

async fn run_once(job: &Job) -> Result<Outcome> {
    let url = Url::parse(&job.dl.url)?;
    if url.scheme() != "ftp" {
        return fatal("only plain ftp:// links are supported (no FTPS/SFTP)");
    }
    let host = url.host_str().ok_or_else(|| anyhow!("missing FTP host"))?.to_string();
    let port = url.port().unwrap_or(21);
    let path = percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy().to_string();
    let (user, pass) = match (&job.dl.username, &job.dl.password) {
        (Some(u), p) => (u.clone(), p.clone().unwrap_or_default()),
        _ => ("anonymous".to_string(), "anonymous@".to_string()),
    };

    let connect = AsyncFtpStream::connect(format!("{host}:{port}"));
    let mut ftp = tokio::time::timeout(Duration::from_secs(job.config.timeout_secs.max(5)), connect)
        .await
        .map_err(|_| anyhow!("FTP connection timed out"))?
        .map_err(|e| anyhow!("FTP connection failed: {e}"))?;
    if let Err(e) = ftp.login(user.as_str(), pass.as_str()).await {
        return fatal(format!("FTP login failed: {e}"));
    }
    ftp.transfer_type(FileType::Binary).await.map_err(|e| anyhow!("FTP: {e}"))?;
    let total = match ftp.size(&path).await {
        Ok(n) => Some(n as u64),
        Err(e) => {
            if e.to_string().contains("550") {
                return fatal("FTP: file not found");
            }
            None
        }
    };

    // Name and directory.
    let (name, dir) = if job.dl.name.is_empty() {
        let raw = util::filename_from_url(&url).unwrap_or_else(|| "download".into());
        let clean = util::sanitize_filename(&raw);
        let category = Category::from_name(&clean);
        let dir = target_dir(&job.config, &job.dl, category);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| io_error("creating the download folder", e))?;
        let name = util::unique_name(&dir, &clean);
        job.emit_meta(Meta { name: Some(name.clone()), dir: Some(dir.clone()), category: Some(category), ..Meta::default() });
        (name, dir)
    } else {
        tokio::fs::create_dir_all(&job.dl.dir).await.map_err(|e| io_error("creating the download folder", e))?;
        (job.dl.name.clone(), job.dl.dir.clone())
    };
    let part = dir.join(format!("{name}.part"));
    job.emit_meta(Meta { total, resumable: Some(true), ..Meta::default() });
    job.progress.total.store(total.unwrap_or(0), Ordering::Relaxed);

    // Resume from the end of the part file when possible.
    let existing = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let mut offset = if existing > 0 && total.map(|t| existing < t).unwrap_or(true) { existing } else { 0 };
    if offset > 0 && ftp.resume_transfer(offset as usize).await.is_err() {
        offset = 0;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .open(&part)
        .await
        .map_err(|e| io_error("opening the part file", e))?;
    file.seek(std::io::SeekFrom::Start(offset)).await.map_err(|e| io_error("seeking", e))?;
    job.progress.downloaded.store(offset, Ordering::Relaxed);
    job.progress.connections.store(1, Ordering::Relaxed);

    let mut stream = ftp.retr_as_stream(&path).await.map_err(|e| anyhow!("FTP transfer failed: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut written = offset;
    loop {
        let n = tokio::select! {
            r = stream.read(&mut buf) => r.map_err(|e| anyhow!("FTP read error: {e}"))?,
            _ = job.cancel.cancelled() => {
                job.progress.connections.store(0, Ordering::Relaxed);
                return Ok(Outcome::Paused);
            }
        };
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).await.map_err(|e| io_error("writing to disk", e))?;
        written += n as u64;
        job.progress.downloaded.store(written, Ordering::Relaxed);
        job.throttle(n as u64).await;
    }
    job.progress.connections.store(0, Ordering::Relaxed);
    let _ = ftp.finalize_retr_stream(stream).await;
    let _ = ftp.quit().await;
    if let Some(t) = total {
        if written != t {
            return Err(anyhow!("FTP connection closed early ({written} of {t} bytes)"));
        }
    }
    file.flush().await.map_err(|e| io_error("flushing", e))?;
    drop(file);

    verify_checksum(job, &part).await?;
    let final_name = util::unique_final_name(&dir, &name);
    tokio::fs::rename(&part, dir.join(&final_name)).await.map_err(|e| io_error("renaming the finished file", e))?;
    job.emit_meta(Meta {
        name: if final_name != name { Some(final_name) } else { None },
        total: Some(written),
        ..Meta::default()
    });
    Ok(Outcome::Completed)
}
