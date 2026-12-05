# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the
project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- BitTorrent support (`src/torrent.rs`): add torrents from magnet links, `.torrent` files or `.torrent` URLs, with pause, resume, removal and live statistics
- Installation scripts for Linux (Ubuntu/Debian, Fedora), macOS (`install.sh`) and Windows (`install.ps1`)
- `rust-toolchain.toml` to use the stable Rust toolchain
- README (English and French), license, continuous integration and release workflows
