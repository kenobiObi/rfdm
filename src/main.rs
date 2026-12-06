//! rfdm — a cross-platform terminal download manager.

mod batch;
mod category;
mod checksum;
mod cli;
mod clipboard;
mod config;
mod detect;
mod engine;
mod import;
mod limiter;
mod logging;
mod manager;
mod model;
mod power;
mod scheduler;
mod server;
mod sources;
mod spider;
mod store;
mod tools;
mod tui;
mod util;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use clap::Parser;

use crate::cli::{Cli, Command};
use crate::config::{Config, Paths};
use crate::manager::Manager;
use crate::model::{KindChoice, NewDownload, Status, VideoOptions, VideoQuality};

#[tokio::main]
async fn main() {
    if let Err(e) = real_main().await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let mut paths = Paths::discover(cli.portable, cli.config.clone())?;
    logging::init(&paths.log_file);
    let config = Config::load(&paths)?;

    match cli.command {
        Some(Command::Doctor) => return doctor(&config, &paths).await,
        Some(Command::UpdateYtdlp) => {
            println!("{}", tools::update_ytdlp(&config, &paths).await?);
            return Ok(());
        }
        Some(Command::List) => return list(&paths),
        Some(Command::Get { urls, output, connections, limit, video, quality, checksum }) => {
            // The headless mode keeps its own state so it never touches the interface's queue.
            paths.state_file = paths.state_file.with_file_name("headless.json");
            let _ = std::fs::remove_file(&paths.state_file);
            if std::env::var_os("RUST_LOG").is_some() {
                tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
            }
            let mut template = NewDownload { dir: output, connections, speed_limit_kib: limit.unwrap_or(0), start: true, ..NewDownload::default() };
            if let Some(c) = checksum {
                template.checksum = Some(c.parse()?);
            }
            if video {
                template.kind = KindChoice::Video;
            }
            if let Some(q) = quality {
                let mut opts = config.video.defaults.clone();
                opts.quality = parse_quality(&q);
                template.video = Some(opts);
            }
            return headless(Arc::new(paths), config, urls, template).await;
        }
        Some(Command::Add { urls }) => return run_tui(paths, config, urls, true).await,
        None => {}
    }
    run_tui(paths, config, cli.urls, false).await
}

fn parse_quality(q: &str) -> VideoQuality {
    let q = q.trim().to_ascii_lowercase();
    if q == "audio" {
        return VideoQuality::AudioOnly;
    }
    let digits: u32 = q.trim_end_matches('p').parse().unwrap_or(0);
    VideoQuality::ALL.iter().copied().find(|v| v.height() == Some(digits)).unwrap_or(VideoQuality::Best)
}

async fn run_tui(paths: Paths, config: Config, urls: Vec<String>, forward: bool) -> Result<()> {
    // `rfdm add` hands the links to a running instance when there is one.
    let urls: Vec<String> = urls.iter().map(|u| sources::normalize(u)).collect();
    if forward && !urls.is_empty() && config.server.enabled && server::send_to_running(config.server.port, &config.server.token, &urls).await? {
        println!("Sent {} link(s) to the running instance.", urls.len());
        return Ok(());
    }
    let paths = Arc::new(paths);
    let (manager, rx) = Manager::new(paths.clone(), config.clone())?;
    manager.start(rx);
    let mut server_error = None;
    if config.server.enabled {
        let (m, port, token) = (manager.clone(), config.server.port, config.server.token.clone());
        // Bind eagerly so that a busy port is reported instead of silently ignored.
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => {
                drop(listener);
                tokio::spawn(async move {
                    let _ = server::run(m, port, token).await;
                });
            }
            Err(e) => server_error = Some(format!("Browser integration disabled: port {port} unavailable ({e})")),
        }
    }
    if let Some(msg) = server_error {
        manager.log(manager::LogLevel::Warn, msg);
    }
    let result = tui::run(manager.clone(), urls).await;
    manager.shutdown().await;
    result
}

async fn headless(paths: Arc<Paths>, config: Config, urls: Vec<String>, template: NewDownload) -> Result<()> {
    if urls.is_empty() {
        bail!("no link given");
    }
    let (manager, rx) = Manager::new(paths, config)?;
    manager.start(rx);
    let report = manager.add_items(urls.iter().map(|u| sources::normalize(u)).collect(), &template);
    for e in &report.errors {
        eprintln!("skipped: {e}");
    }
    if report.ids.is_empty() {
        bail!("nothing to download");
    }
    let failed = loop {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let mut pending = 0;
        {
            let st = manager.lock();
            for id in &report.ids {
                let Some(d) = st.find(*id) else { continue };
                match d.status {
                    Status::Completed | Status::Failed => {}
                    _ => pending += 1,
                }
                let pct = d.fraction().map(|f| format!("{:5.1}%", f * 100.0)).unwrap_or_else(|| "  ?  %".into());
                println!(
                    "[{}] {:<40} {} {:>10} {:>12} eta {:>7}  {}{}",
                    d.id,
                    util::truncate_middle(&d.display_name(), 40),
                    pct,
                    util::format_bytes(d.downloaded),
                    util::format_speed(d.speed),
                    util::format_eta(d.eta),
                    d.status.label(),
                    d.error.as_deref().map(|e| format!(": {e}")).unwrap_or_default()
                );
                if !d.detail.is_empty() {
                    println!("      {}", d.detail);
                }
            }
        }
        if pending == 0 {
            let st = manager.lock();
            break report.ids.iter().filter_map(|i| st.find(*i)).any(|d| d.status == Status::Failed);
        }
    };
    manager.shutdown().await;
    if failed {
        bail!("some downloads failed");
    }
    Ok(())
}

fn list(paths: &Paths) -> Result<()> {
    let (downloads, _) = store::load(paths)?;
    for d in downloads {
        println!(
            "#{:<4} {:<11} {:>6} {:>10}  {}",
            d.id,
            d.status.label(),
            d.fraction().map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_else(|| "-".into()),
            d.total.map(util::format_bytes).unwrap_or_else(|| "?".into()),
            d.display_name()
        );
    }
    Ok(())
}

async fn doctor(config: &Config, paths: &Paths) -> Result<()> {
    println!("rfdm {}", env!("CARGO_PKG_VERSION"));
    println!("config file : {}", paths.config_file.display());
    println!("state file  : {}", paths.state_file.display());
    println!("log file    : {}", paths.log_file.display());
    println!("downloads   : {}", config.download_dir.display());
    match tools::find_ytdlp(config, paths) {
        Some(p) => {
            let v = tools::ytdlp_version(&p).await.unwrap_or_else(|_| "?".into());
            println!("yt-dlp      : {} (version {v})", p.display());
        }
        None => println!("yt-dlp      : not found (installed automatically on the first video download)"),
    }
    match tools::find_ffmpeg(config, paths) {
        Some(p) => println!("ffmpeg      : {}", p.display()),
        None => println!("ffmpeg      : not found (needed to merge video+audio and convert audio)"),
    }
    let _ = VideoOptions::default();
    Ok(())
}
