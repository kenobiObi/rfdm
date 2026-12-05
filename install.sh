#!/usr/bin/env bash
# rfdm installer for Ubuntu/Debian, Fedora and macOS.
#
# - installs build dependencies
# - installs/updates Rust through rustup (Cargo >= 1.85 is required)
# - builds the project in release mode
# - installs the `rfdm` command into ~/.local/bin and adds it to the PATH
#
# Usage:
#   ./install.sh              install or update rfdm
#   ./install.sh --uninstall  remove the rfdm command

set -euo pipefail

BIN_NAME="rfdm"
MIN_RUST="1.85.0"
INSTALL_DIR="${HOME}/.local/bin"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PATH_MARKER="# added by rfdm installer"

info() { printf '\033[1;34m[rfdm]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[rfdm]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[rfdm]\033[0m %s\n' "$*" >&2; exit 1; }

as_root() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    die "root privileges are required (install sudo or run as root)"
  fi
}

# Returns 0 if version $1 >= version $2 (both like 1.85.0).
version_ge() {
  local IFS=.
  local -a a b
  read -r -a a <<< "$1"
  read -r -a b <<< "$2"
  local i x y
  for i in 0 1 2; do
    x="${a[i]:-0}"
    y="${b[i]:-0}"
    if [ "$x" -gt "$y" ]; then return 0; fi
    if [ "$x" -lt "$y" ]; then return 1; fi
  done
  return 0
}

detect_os() {
  case "$(uname -s)" in
    Darwin)
      OS="macos"
      ;;
    Linux)
      [ -r /etc/os-release ] || die "cannot detect the Linux distribution"
      # shellcheck disable=SC1091
      . /etc/os-release
      case " ${ID:-} ${ID_LIKE:-} " in
        *" ubuntu "*|*" debian "*) OS="debian" ;;
        *" fedora "*|*" rhel "*|*" centos "*) OS="fedora" ;;
        *) OS="other" ;;
      esac
      ;;
    *)
      die "unsupported OS: $(uname -s) (use install.ps1 on Windows)"
      ;;
  esac
  info "Detected platform: ${OS}"
}

install_system_deps() {
  case "$OS" in
    debian)
      as_root apt-get update
      as_root apt-get install -y build-essential pkg-config libssl-dev curl ca-certificates git
      ;;
    fedora)
      as_root dnf install -y gcc gcc-c++ make pkgconf-pkg-config openssl-devel curl ca-certificates git
      ;;
    macos)
      if ! xcode-select -p >/dev/null 2>&1; then
        info "Installing Xcode Command Line Tools..."
        xcode-select --install || true
        die "Finish the Command Line Tools installation, then run this script again."
      fi
      ;;
    *)
      warn "Unknown distribution: make sure a C compiler, pkg-config, OpenSSL headers and curl are installed."
      ;;
  esac
}

ensure_rust() {
  # rustup binaries must come first, otherwise an old system cargo
  # (e.g. /usr/bin/cargo 1.75 from apt) shadows the new one.
  export PATH="${HOME}/.cargo/bin:${PATH}"

  if command -v rustup >/dev/null 2>&1; then
    info "Updating the Rust toolchain..."
    rustup update stable
    rustup default stable
  else
    info "Installing Rust with rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain stable
  fi

  if [ -f "${HOME}/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "${HOME}/.cargo/env"
  fi
  export PATH="${HOME}/.cargo/bin:${PATH}"
  hash -r

  local current
  current="$(cargo --version | awk '{print $2}')"
  current="${current%%-*}"
  if ! version_ge "$current" "$MIN_RUST"; then
    die "Cargo ${current} found at $(command -v cargo); Cargo >= ${MIN_RUST} is required."
  fi
  info "Using Cargo ${current} ($(command -v cargo))"
}

build_project() {
  cd "$SCRIPT_DIR"
  [ -f Cargo.toml ] || die "Cargo.toml not found in ${SCRIPT_DIR}"

  info "Building in release mode..."
  local json
  json="$(cargo build --release --message-format=json-render-diagnostics)"

  BUILT_BIN="$(printf '%s\n' "$json" \
    | grep -o '"executable":"[^"]*"' \
    | tail -n1 \
    | cut -d'"' -f4 || true)"

  [ -n "${BUILT_BIN}" ] && [ -f "${BUILT_BIN}" ] \
    || die "could not locate the built executable (does the package define a binary target?)"
}

install_binary() {
  mkdir -p "$INSTALL_DIR"
  install -m 755 "$BUILT_BIN" "${INSTALL_DIR}/${BIN_NAME}"
  info "Installed ${INSTALL_DIR}/${BIN_NAME}"
}

append_once() {
  local file="$1" content="$2"
  mkdir -p "$(dirname "$file")"
  touch "$file"
  if ! grep -qF "$PATH_MARKER" "$file"; then
    printf '\n%s\n%s\n' "$PATH_MARKER" "$content" >> "$file"
    info "Updated ${file}"
  fi
}

ensure_path() {
  local line='export PATH="$HOME/.local/bin:$PATH"'
  if [ "$OS" = "macos" ]; then
    append_once "${HOME}/.zshrc" "$line"
    [ -f "${HOME}/.bash_profile" ] && append_once "${HOME}/.bash_profile" "$line"
  else
    append_once "${HOME}/.bashrc" "$line"
    if command -v zsh >/dev/null 2>&1 || [ -f "${HOME}/.zshrc" ]; then
      append_once "${HOME}/.zshrc" "$line"
    fi
  fi
  if [ -d "${HOME}/.config/fish" ]; then
    append_once "${HOME}/.config/fish/conf.d/rfdm.fish" 'fish_add_path $HOME/.local/bin'
  fi
}

uninstall() {
  rm -f "${INSTALL_DIR}/${BIN_NAME}"
  info "Removed ${INSTALL_DIR}/${BIN_NAME}"
  info "Rust and the PATH entry were left untouched."
}

main() {
  if [ "${1:-}" = "--uninstall" ]; then
    uninstall
    exit 0
  fi
  detect_os
  install_system_deps
  ensure_rust
  build_project
  install_binary
  ensure_path
  info "Done. Open a new terminal (or run: export PATH=\"\$HOME/.local/bin:\$PATH\") and type: ${BIN_NAME}"
}

main "$@"
