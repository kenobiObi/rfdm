# rfdm

[![CI](https://github.com/kenobiObi/rfdm/actions/workflows/ci.yml/badge.svg)](https://github.com/kenobiObi/rfdm/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust](https://img.shields.io/badge/rust-1.85%2B-orange)

**English** | [Français](README.fr.md)

`rfdm` is a terminal download manager written in Rust, inspired by
[Free Download Manager](https://www.freedownloadmanager.org/). It runs in your
terminal on Linux, macOS and Windows, and it is the Rust counterpart of the
Python project [fdm-tui](https://github.com/kenobiObi/fdm-tui).

## Features

- Full-screen terminal user interface
- Fast, resumable downloads
- Download queue and management
- Video downloads from the web
- BitTorrent downloads from magnet links and `.torrent` files (DHT, trackers, pause/resume)
- Cross-platform: Linux, macOS, Windows

> The feature set follows the Free Download Manager model and is still growing.
> See the [changelog](CHANGELOG.md) for what each version provides.

## Installation

### From a release (no Rust needed)

Download the archive for your system from the
[Releases page](https://github.com/kenobiObi/rfdm/releases), extract it and put
`rfdm` (or `rfdm.exe`) in a directory that is in your `PATH`.

### From source with the install scripts

The scripts install the build dependencies and a recent Rust toolchain, build the
project and add the `rfdm` command to your system.

**Linux (Ubuntu/Debian, Fedora) and macOS**

```bash
git clone https://github.com/kenobiObi/rfdm.git && cd rfdm
chmod +x install.sh
bash install.sh
```

**Windows (PowerShell)**

```powershell
git clone https://github.com/kenobiObi/rfdm.git && cd rfdm
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

Open a new terminal, then run:

```bash
rfdm
```

To uninstall: `./install.sh --uninstall` or `.\install.ps1 -Uninstall`.

### Manual build

Requirements: Rust **1.85 or newer** (install it with [rustup](https://rustup.rs);
the `cargo` package of older distributions is too old).

```bash
cargo build --release
./target/release/rfdm
```

On Ubuntu/Debian you may also need `sudo apt install build-essential pkg-config libssl-dev`
and on Fedora `sudo dnf install gcc pkgconf-pkg-config openssl-devel`.

## Troubleshooting

| Error | Fix |
|-------|-----|
| `feature edition2024 is required` | Your Cargo is older than 1.85. Install Rust with rustup and make sure `~/.cargo/bin` comes first in your `PATH`. |
| `Could not find openssl via pkg-config` | Install `libssl-dev` (Ubuntu/Debian) or `openssl-devel` (Fedora). |
| `rfdm: command not found` | Open a new terminal, or add `~/.local/bin` (Linux/macOS) to your `PATH`. |

## Development

```bash
cargo fmt
cargo clippy --all-targets
cargo test
cargo run
```

Contributions are welcome, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Released under the [MIT License](LICENSE).
