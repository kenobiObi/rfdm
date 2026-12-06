# rfdm — terminal download manager (Rust)

*Version française plus bas / French version below.*

A cross-platform (Linux, Windows, macOS) terminal download manager inspired by
Free Download Manager: multi-connection downloads, resume, queue, scheduler, speed limits,
video downloads from 1000+ sites, BitTorrent, FTP, batch downloads, Metalink and more.

## Build & install

```bash
cargo build --release            # needs a recent stable Rust toolchain
./target/release/rfdm            # Linux / macOS
.\target\release\rfdm.exe        # Windows
cargo install --path .           # installs the `rfdm` command
cargo build --release --no-default-features   # smaller/faster build without BitTorrent
```

Optional helpers (video features): **yt-dlp** is downloaded automatically on the first video
download; **ffmpeg** must be installed by you (it merges video+audio and converts audio).
Run `rfdm doctor` to see what was detected.

## Features

| FDM feature | rfdm |
|---|---|
| Accelerated downloads | N connections per file (1-32), work-stealing pieces, mirrors rotation |
| Resume | across restarts, validated with ETag / Last-Modified (`If-Range`) |
| HTTP / HTTPS / FTP | yes (basic auth, referer, cookies, custom user agent, proxy HTTP/HTTPS/SOCKS5) |
| Video downloads | YouTube & 1000+ sites through yt-dlp: quality, audio-only (mp3/m4a/opus/flac/wav), subtitles, playlists, thumbnails, metadata, browser cookies; web pages are auto-detected |
| BitTorrent / magnet | built-in client (librqbit): magnet links, `.torrent` files (local paths, URLs, whole folders) mixed in one dialog (`T`); single and multi-file torrents, resume, speed limit, peer hints (`x.pe`) |
| Metalink | `.metalink` / `.meta4` import with mirrors and checksums |
| Queue | max simultaneous downloads, reorder (K/J), pause/resume all |
| Scheduler | time window, days of the week, speed limit in window |
| End-of-queue action | quit, sleep, hibernate, shut down (30 s cancellable countdown) |
| Speed limiter | global traffic modes (unlimited/high/medium/low/custom) + per-download limit |
| Batch downloads | patterns `img[001-100].jpg`, `[a-e]`, `[1-20:5]`, `file.[png,jpg]` |
| Grab links of a page | `w` key (extension filter, pick the links) |
| Import / export | text list, JSON, Metalink, .torrent |
| File type folders | Video / Music / Archives / Documents / Images / Programs / Torrents |
| Integrity | MD5 / SHA-1 / SHA-256 / SHA-512 verification |
| Clipboard monitor | offers to add copied links |
| Browser integration | local API on `127.0.0.1:9614` (token protected) |
| Completion hook | shell command with `RFDM_PATH`, `RFDM_NAME`, `RFDM_URL` (e.g. antivirus scan) |
| Misc | disk-space check, retries with back-off, portable mode (`--portable`), log file |

### Not included (compared to the GUI of FDM)
SFTP/FTPS, a ready-made browser extension (the local API is provided), remote control from a
phone, HTML spider crawling several levels deep (only one page at a time), auto-start with the OS.

## Usage

```text
rfdm                          start the interface
rfdm <links...>               start the interface and add links
rfdm add <links...>           send links to a running instance (or start one)
rfdm get <links...> [-o DIR] [-c N] [--limit KiB/s] [--video] [--quality 720|audio] [--checksum sha256:HEX]
rfdm list | doctor | update-ytdlp
```

Three tailored dialogs: `a` direct link (HTTP/HTTPS/FTP, batch patterns, mirrors, checksum), `v` video (quality, audio only, playlist, subtitles, `Ctrl+F` info) and `T` torrent (magnet links and `.torrent` files together, `Ctrl+O` lists the `.torrent` files found on disk). Pasting a magnet link or dropping a `.torrent` file into the terminal opens the torrent dialog automatically.

Keys: press `?` in the application. Main ones: `a` add · `v` add video · `T` add torrent · `Space` pause/resume ·
`d` remove · `Enter` properties · `/` search · `t` traffic mode · `z` schedule · `,` settings · `q` quit.

Browser integration example:

```bash
<<<<<<< HEAD
git clone https://github.com/kenobiObi/rfdm.git && cd rfdm
chmod +x install.sh
bash install.sh
=======
curl -X POST -H "X-Token: <token from config.toml>" \
     -d '{"url":"https://example.org/file.zip","referer":"https://example.org/"}' \
     http://127.0.0.1:9614/add
>>>>>>> 6687744 (.. .)
```

## Files

<<<<<<< HEAD
```powershell
git clone https://github.com/kenobiObi/rfdm.git && cd rfdm
powershell -ExecutionPolicy Bypass -File .\install.ps1
=======
* configuration: `config.toml` (user config dir) · list: `downloads.json` · log: `rfdm.log`
* `downloads.json` may contain credentials/cookies: on Unix it is created with mode 0600.

## Source layout

```text
src/main.rs        entry point, headless mode
src/cli.rs         command line
src/config.rs      settings and paths        src/model.rs     data model
src/manager.rs     queue, limits, schedule   src/store.rs     persistence
src/engine/        http.rs ftp.rs video.rs torrent.rs (+ shared progress/job types)
src/tui/           app.rs (state, keys) ui.rs (drawing) form.rs dialogs.rs
src/sources.rs (paths, quotes, file:// and folders of .torrent files)
src/batch.rs · import.rs · spider.rs · server.rs · scheduler.rs · power.rs
src/tools.rs (yt-dlp/ffmpeg) · checksum.rs · limiter.rs · detect.rs · category.rs · util.rs
>>>>>>> 6687744 (.. .)
```

---

# rfdm — gestionnaire de téléchargements en terminal (Rust)

Gestionnaire de téléchargements multiplateforme (Linux, Windows, macOS) en interface terminal,
inspiré de Free Download Manager : téléchargements multi-connexions, reprise, file d'attente,
planificateur, limitation de débit, vidéos de 1000+ sites, BitTorrent, FTP, téléchargements par
lots, Metalink, etc.

## Compilation

```bash
cargo build --release
./target/release/rfdm                              # Linux / macOS
.\target\release\rfdm.exe                          # Windows
cargo build --release --no-default-features        # sans BitTorrent (build plus rapide)
```

**yt-dlp** est téléchargé automatiquement au premier téléchargement vidéo ; **ffmpeg** doit être
installé séparément (fusion vidéo+audio, conversion audio). `rfdm doctor` affiche ce qui est détecté.

## Utilisation rapide

* `a` ajouter un lien · `v` ajouter une vidéo · `T` ajouter un torrent (liens magnet et fichiers .torrent ensemble, `Ctrl+O` pour choisir des fichiers) · `Espace` pause/reprise · `d` supprimer
* `Entrée` propriétés · `/` rechercher · `t` mode de trafic · `z` planificateur · `,` réglages
* `?` aide complète · `q` quitter (les téléchargements sont repris au prochain lancement)
* Lots : `img[001-100].jpg`, `[a-e]`, `[1-20:5]`, `fichier.[png,jpg]`
* Sans interface : `rfdm get <liens> -o DOSSIER -c 8 --limit 2000`

## Limites par rapport à FDM
Pas de SFTP/FTPS, pas d'extension navigateur fournie (mais une API locale protégée par jeton),
pas de télécommande mobile, araignée HTML limitée à une page, pas de démarrage automatique avec l'OS.
