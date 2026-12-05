//! Command line interface.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "rfdm", version, about = "A terminal download manager inspired by Free Download Manager", args_conflicts_with_subcommands = true)]
pub struct Cli {
    /// Keep all data next to the executable instead of the user directories.
    #[arg(long, global = true)]
    pub portable: bool,

    /// Use an alternative configuration file.
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Command>,

    /// Links (or magnet links, .torrent/.metalink files) to add at startup.
    pub urls: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Send links to the running instance (or start the interface with them).
    Add { urls: Vec<String> },
    /// Download links without the interface and exit when done.
    Get {
        urls: Vec<String>,
        /// Destination directory.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Connections per download.
        #[arg(short = 'c', long)]
        connections: Option<u32>,
        /// Speed limit per download in KiB/s.
        #[arg(long)]
        limit: Option<u64>,
        /// Force the video engine (yt-dlp).
        #[arg(long)]
        video: bool,
        /// Maximum video height (e.g. 720) or "audio".
        #[arg(long)]
        quality: Option<String>,
        /// Expected checksum, `sha256:<hex>` or a bare digest.
        #[arg(long)]
        checksum: Option<String>,
    },
    /// Print the download list.
    List,
    /// Show the detected paths and helper tools.
    Doctor,
    /// Install or update yt-dlp.
    UpdateYtdlp,
}
