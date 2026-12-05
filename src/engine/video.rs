//! Video engine: downloads from YouTube and ~1000 other sites through yt-dlp.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use super::{fatal, target_dir, Job, Meta, Outcome, Progress};
use crate::category::Category;
use crate::model::{VideoOptions, VideoQuality};
use crate::tools;

fn push(args: &mut Vec<String>, items: &[&str]) {
    args.extend(items.iter().map(|s| s.to_string()));
}

/// Builds the yt-dlp argument list for a download.
pub fn build_args(job: &Job, opts: &VideoOptions, dir: &Path, ffmpeg: Option<&Path>) -> Vec<String> {
    let dl = &job.dl;
    let cfg = &job.config;
    let mut args: Vec<String> = Vec::new();

    push(&mut args, &["--ignore-config", "--newline", "--no-colors", "--quiet", "--progress", "--no-simulate"]);
    push(&mut args, &["--windows-filenames", "--continue", "--no-mtime"]);
    push(&mut args, &[
        "--progress-template",
        "download:RFDM|%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s|%(info.playlist_index)s|%(info.n_entries)s",
        "--progress-template",
        "postprocess:RFDMPP|%(progress.postprocessor)s|%(progress.status)s",
        "--print",
        "after_move:RFDMFILE|%(filepath)s",
    ]);
    args.push("--paths".into());
    args.push(dir.to_string_lossy().to_string());
    let template = if opts.playlist {
        "%(playlist_title|Playlist)s/%(playlist_index)s - %(title)s.%(ext)s"
    } else {
        "%(title)s.%(ext)s"
    };
    push(&mut args, &["-o", template]);
    push(&mut args, &[if opts.playlist { "--yes-playlist" } else { "--no-playlist" }]);
    let retries = cfg.max_retries.to_string();
    push(&mut args, &["--retries", &retries, "--fragment-retries", &retries]);
    let conns = dl.connections.clamp(1, 16).to_string();
    push(&mut args, &["--concurrent-fragments", &conns]);

    // Format selection.
    let have_ffmpeg = ffmpeg.is_some();
    if let Some(p) = ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(p.to_string_lossy().to_string());
    }
    if !opts.custom_format.trim().is_empty() {
        push(&mut args, &["-f", opts.custom_format.trim()]);
    } else if opts.quality == VideoQuality::AudioOnly {
        push(&mut args, &["-f", "ba/b"]);
        if have_ffmpeg {
            let fmt = if opts.audio_format.trim().is_empty() { "mp3" } else { opts.audio_format.trim() };
            push(&mut args, &["-x", "--audio-format", fmt, "--audio-quality", "0"]);
        }
    } else {
        let selector = match (opts.quality.height(), have_ffmpeg) {
            (Some(h), true) => format!("bv*[height<={h}]+ba/b[height<={h}]/bv*+ba/b"),
            (None, true) => "bv*+ba/b".to_string(),
            (Some(h), false) => format!("b[height<={h}]/b"),
            (None, false) => "b".to_string(),
        };
        args.push("-f".into());
        args.push(selector);
        if have_ffmpeg {
            push(&mut args, &["-S", "res,ext:mp4:m4a", "--merge-output-format", "mp4/mkv"]);
        }
    }
    if opts.subtitles {
        push(&mut args, &["--write-subs", "--write-auto-subs", "--sub-langs", opts.sub_langs.trim()]);
        if have_ffmpeg {
            push(&mut args, &["--embed-subs"]);
        }
    }
    if have_ffmpeg && opts.embed_thumbnail {
        push(&mut args, &["--embed-thumbnail"]);
    }
    if have_ffmpeg && opts.embed_metadata {
        push(&mut args, &["--embed-metadata"]);
    }

    // Network options.
    if !cfg.proxy.trim().is_empty() {
        push(&mut args, &["--proxy", cfg.proxy.trim()]);
    }
    if cfg.accept_invalid_certs {
        push(&mut args, &["--no-check-certificates"]);
    }
    if !opts.cookies_from_browser.trim().is_empty() {
        push(&mut args, &["--cookies-from-browser", opts.cookies_from_browser.trim()]);
    }
    if let Some(r) = &dl.referer {
        push(&mut args, &["--referer", r]);
    }
    let ua = dl.user_agent.as_deref().unwrap_or(&cfg.user_agent);
    push(&mut args, &["--user-agent", ua]);
    if let Some(c) = &dl.cookies {
        args.push("--add-headers".into());
        args.push(format!("Cookie:{c}"));
    }
    for (k, v) in &dl.headers {
        args.push("--add-headers".into());
        args.push(format!("{k}:{v}"));
    }
    if let Some(u) = &dl.username {
        push(&mut args, &["--username", u, "--password", dl.password.as_deref().unwrap_or("")]);
    }
    let limit = job.effective_limit_bps();
    if limit > 0 {
        args.push("--limit-rate".into());
        args.push(limit.to_string());
    }
    args.extend(opts.extra_args.split_whitespace().map(str::to_string));
    args.push("--".into());
    args.push(dl.url.clone());
    args
}

/// Tracks yt-dlp progress across the several streams (video, audio, ...) of one item.
#[derive(Default)]
struct Tracker {
    base: u64,
    last_dl: u64,
    max_total: u64,
    files: Vec<PathBuf>,
    playlist: bool,
}

fn number(field: Option<&&str>) -> Option<f64> {
    field.and_then(|s| s.trim().parse::<f64>().ok())
}

impl Tracker {
    fn handle_line(&mut self, line: &str, progress: &Progress) {
        if let Some(rest) = line.strip_prefix("RFDM|") {
            let f: Vec<&str> = rest.split('|').collect();
            let downloaded = number(f.get(1)).unwrap_or(0.0) as u64;
            let total = number(f.get(2)).or_else(|| number(f.get(3))).unwrap_or(0.0) as u64;
            if downloaded < self.last_dl {
                // A new stream started: keep what the previous ones downloaded.
                self.base += self.last_dl;
            }
            self.last_dl = downloaded;
            progress.downloaded.store(self.base + downloaded, Ordering::Relaxed);
            if self.playlist {
                progress.total.store(0, Ordering::Relaxed);
            } else {
                self.max_total = self.max_total.max(self.base + total);
                progress.total.store(if total > 0 { self.max_total } else { 0 }, Ordering::Relaxed);
            }
            progress.speed.store(number(f.get(4)).unwrap_or(0.0) as u64, Ordering::Relaxed);
            progress.eta.store(number(f.get(5)).map(|e| e as u64).unwrap_or(u64::MAX), Ordering::Relaxed);
            progress.connections.store(1, Ordering::Relaxed);
            if let (Some(idx), Some(n)) = (number(f.get(6)), number(f.get(7))) {
                if n > 1.0 {
                    progress.set_detail(format!("Playlist item {}/{}", idx as u64, n as u64));
                }
            }
        } else if let Some(rest) = line.strip_prefix("RFDMPP|") {
            let f: Vec<&str> = rest.split('|').collect();
            let started = f.get(1).map(|s| s.trim() == "started").unwrap_or(false);
            if started {
                let label = match f.first().map(|s| s.trim()).unwrap_or("") {
                    "Merger" => "Merging video and audio…".to_string(),
                    "ExtractAudio" => "Converting audio…".to_string(),
                    "EmbedSubtitle" | "FFmpegEmbedSubtitle" => "Embedding subtitles…".to_string(),
                    "EmbedThumbnail" | "FFmpegThumbnailsConvertor" => "Embedding thumbnail…".to_string(),
                    "MoveFiles" => "Moving files…".to_string(),
                    other => format!("Post-processing ({other})…"),
                };
                progress.processing.store(true, Ordering::Relaxed);
                progress.set_detail(label);
            } else {
                progress.processing.store(false, Ordering::Relaxed);
            }
        } else if let Some(path) = line.strip_prefix("RFDMFILE|") {
            let path = PathBuf::from(path.trim());
            if !self.files.contains(&path) {
                self.files.push(path);
            }
        }
    }
}

/// Reads one line (without the terminator), tolerating invalid UTF-8.
async fn read_line<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Option<String> {
    let mut buf = Vec::new();
    match reader.read_until(b'\n', &mut buf).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string()),
    }
}

pub async fn run(job: Job) -> Result<Outcome> {
    let cfg = job.config.clone();
    if tools::find_ytdlp(&cfg, &job.paths).is_none() {
        job.progress.set_detail("Installing yt-dlp…");
    }
    let ytdlp = tools::ensure_ytdlp(&cfg, &job.paths).await.map_err(|e| anyhow::Error::new(super::Fatal(format!("{e:#}"))))?;
    job.progress.set_detail("");
    let ffmpeg = tools::find_ffmpeg(&cfg, &job.paths);

    let opts = job.dl.video.clone().unwrap_or_else(|| cfg.video.defaults.clone());
    let category = if opts.quality == VideoQuality::AudioOnly { Category::Audio } else { Category::Video };
    let dir = target_dir(&cfg, &job.dl, category);
    tokio::fs::create_dir_all(&dir).await.with_context(|| format!("creating {}", dir.display()))?;
    job.emit_meta(Meta { dir: Some(dir.clone()), category: Some(category), resumable: Some(true), ..Meta::default() });
    if ffmpeg.is_none() && opts.quality != VideoQuality::AudioOnly {
        job.progress.set_detail("ffmpeg not found: using a single pre-merged stream (install ffmpeg for best quality)");
    }

    let args = build_args(&job, &opts, &dir, ffmpeg.as_deref());
    let mut cmd = Command::new(&ytdlp);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    tools::hide_window(&mut cmd);
    let mut child = cmd.spawn().with_context(|| format!("starting {}", ytdlp.display()))?;

    job.progress.external_speed.store(true, Ordering::Relaxed);
    let stderr_lines = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let sink = stderr_lines.clone();
        tokio::spawn(async move {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text).await;
            let text = String::from_utf8_lossy(&text).to_string();
            let mut lines = sink.lock().unwrap();
            lines.extend(text.lines().map(str::to_string));
        });
    }
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("cannot capture yt-dlp output"))?;
    let mut reader = BufReader::new(stdout);
    let mut tracker = Tracker { playlist: opts.playlist, ..Tracker::default() };
    loop {
        tokio::select! {
            line = read_line(&mut reader) => match line {
                Some(l) => tracker.handle_line(&l, &job.progress),
                None => break,
            },
            _ = job.cancel.cancelled() => {
                let _ = child.kill().await;
                return Ok(Outcome::Paused);
            }
        }
    }
    let status = tokio::select! {
        s = child.wait() => s?,
        _ = job.cancel.cancelled() => {
            let _ = child.kill().await;
            return Ok(Outcome::Paused);
        }
    };
    // Give the stderr collector a moment to finish.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    job.progress.processing.store(false, Ordering::Relaxed);
    job.progress.connections.store(0, Ordering::Relaxed);

    let errors: Vec<String> = stderr_lines.lock().unwrap().clone();
    let files: Vec<PathBuf> = tracker.files.iter().filter(|p| p.exists()).cloned().collect();
    if !status.success() && files.is_empty() {
        let msg = errors
            .iter()
            .rev()
            .find(|l| l.contains("ERROR"))
            .or_else(|| errors.last())
            .map(|l| l.trim().trim_start_matches("ERROR:").trim().to_string())
            .unwrap_or_else(|| format!("yt-dlp exited with {status}"));
        return fatal(msg);
    }

    // Report the result.
    if let Some(first) = files.first() {
        let total: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        let (name, folder) = if opts.playlist && files.len() > 1 {
            let playlist_dir = first.parent().unwrap_or(&dir);
            (
                playlist_dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                playlist_dir.parent().unwrap_or(&dir).to_path_buf(),
            )
        } else {
            (
                first.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                first.parent().unwrap_or(&dir).to_path_buf(),
            )
        };
        let category = Category::from_name(&name);
        job.emit_meta(Meta {
            name: Some(name),
            dir: Some(folder),
            category: Some(if category == Category::Other { category_for(&opts) } else { category }),
            total: Some(total),
            ..Meta::default()
        });
        job.progress.downloaded.store(total, Ordering::Relaxed);
        job.progress.total.store(total, Ordering::Relaxed);
    }
    Ok(Outcome::Completed)
}

fn category_for(opts: &VideoOptions) -> Category {
    if opts.quality == VideoQuality::AudioOnly {
        Category::Audio
    } else {
        Category::Video
    }
}
