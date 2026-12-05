//! Discovery and installation of the external helpers: yt-dlp and ffmpeg.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::config::{Config, Paths};

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn find_tool(configured: &str, base: &str, paths: &Paths) -> Option<PathBuf> {
    if !configured.trim().is_empty() {
        let p = PathBuf::from(configured.trim());
        return p.exists().then_some(p);
    }
    let local = paths.bin_dir.join(exe_name(base));
    if local.exists() {
        return Some(local);
    }
    which::which(base).ok()
}

pub fn find_ytdlp(cfg: &Config, paths: &Paths) -> Option<PathBuf> {
    find_tool(&cfg.video.ytdlp_path, "yt-dlp", paths)
}

pub fn find_ffmpeg(cfg: &Config, paths: &Paths) -> Option<PathBuf> {
    find_tool(&cfg.video.ffmpeg_path, "ffmpeg", paths)
}

/// Name of the official yt-dlp release asset for the current platform.
fn ytdlp_asset() -> Result<&'static str> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "yt-dlp.exe",
        ("windows", "x86") => "yt-dlp_x86.exe",
        ("windows", "aarch64") => "yt-dlp_arm64.exe",
        ("linux", "x86_64") => "yt-dlp_linux",
        ("linux", "aarch64") => "yt-dlp_linux_aarch64",
        ("macos", _) => "yt-dlp_macos",
        (os, arch) => bail!("no official yt-dlp binary for {os}/{arch}; install it manually and set its path in the settings"),
    })
}

/// Downloads the latest yt-dlp release into the application data directory.
pub async fn install_ytdlp(cfg: &Config, paths: &Paths) -> Result<PathBuf> {
    let asset = ytdlp_asset()?;
    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/latest/download/{asset}");
    tokio::fs::create_dir_all(&paths.bin_dir).await?;
    let target = paths.bin_dir.join(exe_name("yt-dlp"));
    let client = crate::engine::http::build_client(cfg)?;
    let resp = client.get(&url).send().await.context("downloading yt-dlp")?;
    if !resp.status().is_success() {
        bail!("downloading yt-dlp failed: HTTP {}", resp.status());
    }
    let bytes = resp.bytes().await.context("downloading yt-dlp")?;
    let tmp = target.with_extension("download");
    tokio::fs::write(&tmp, &bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await?;
    }
    tokio::fs::rename(&tmp, &target).await?;
    Ok(target)
}

/// Returns the yt-dlp path, installing it first when allowed and missing.
pub async fn ensure_ytdlp(cfg: &Config, paths: &Paths) -> Result<PathBuf> {
    if let Some(p) = find_ytdlp(cfg, paths) {
        return Ok(p);
    }
    if !cfg.video.auto_install_ytdlp {
        bail!("yt-dlp was not found: install it or enable auto-install in the settings");
    }
    install_ytdlp(cfg, paths).await
}

/// Updates yt-dlp in place (`yt-dlp -U`). Returns its output.
pub async fn update_ytdlp(cfg: &Config, paths: &Paths) -> Result<String> {
    let path = ensure_ytdlp(cfg, paths).await?;
    let output = run_capture(&path, &["-U"]).await?;
    Ok(output.trim().to_string())
}

pub async fn ytdlp_version(path: &Path) -> Result<String> {
    Ok(run_capture(path, &["--version"]).await?.trim().to_string())
}

async fn run_capture(program: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).kill_on_drop(true);
    hide_window(&mut cmd);
    let output = cmd.output().await.with_context(|| format!("running {}", program.display()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        return Err(anyhow!("{} failed: {}", program.display(), text.trim()));
    }
    Ok(text)
}

/// Avoids flashing a console window on Windows.
pub fn hide_window(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Information about a video, used by the "fetch info" feature of the add dialog.
#[derive(Debug, Clone, Default)]
pub struct VideoInfo {
    pub title: String,
    pub uploader: String,
    pub duration: Option<u64>,
    /// Distinct video heights available, descending.
    pub heights: Vec<u32>,
    pub is_playlist: bool,
    pub entries: usize,
}

/// Queries yt-dlp for metadata without downloading anything.
pub async fn fetch_video_info(cfg: &Config, paths: &Paths, url: &str) -> Result<VideoInfo> {
    let ytdlp = ensure_ytdlp(cfg, paths).await?;
    let mut args: Vec<String> = vec!["-J".into(), "--flat-playlist".into(), "--no-warnings".into(), "--ignore-config".into()];
    if !cfg.proxy.trim().is_empty() {
        args.push("--proxy".into());
        args.push(cfg.proxy.trim().into());
    }
    args.push("--".into());
    args.push(url.into());
    let mut cmd = tokio::process::Command::new(&ytdlp);
    cmd.args(&args).kill_on_drop(true);
    hide_window(&mut cmd);
    let output = tokio::time::timeout(std::time::Duration::from_secs(90), cmd.output())
        .await
        .map_err(|_| anyhow!("yt-dlp timed out"))??;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("yt-dlp failed");
        bail!("{}", line.trim());
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).context("parsing yt-dlp output")?;
    let mut info = VideoInfo {
        title: json["title"].as_str().unwrap_or_default().to_string(),
        uploader: json["uploader"].as_str().or(json["channel"].as_str()).unwrap_or_default().to_string(),
        duration: json["duration"].as_f64().map(|d| d as u64),
        ..VideoInfo::default()
    };
    if json["_type"] == "playlist" {
        info.is_playlist = true;
        info.entries = json["entries"].as_array().map(|e| e.len()).unwrap_or(0);
    }
    if let Some(formats) = json["formats"].as_array() {
        let mut heights: Vec<u32> = formats
            .iter()
            .filter(|f| f["vcodec"].as_str().map(|v| v != "none").unwrap_or(false))
            .filter_map(|f| f["height"].as_u64().map(|h| h as u32))
            .collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        heights.dedup();
        info.heights = heights;
    }
    Ok(info)
}
