# Contributing

Thanks for your interest in rfdm!

## Setup

1. Install Rust 1.85 or newer with [rustup](https://rustup.rs).
2. Fork and clone the repository.
3. Create a branch: `git checkout -b feature/my-change`.

## Before opening a pull request

```bash
cargo fmt
cargo clippy --all-targets
cargo test
```

CI runs these checks on Linux, macOS and Windows.

## Guidelines

- Write all code, names and comments in English.
- Keep modules small and focused.
- Update `CHANGELOG.md` under `[Unreleased]`.
- Use clear commit messages (for example `feat: add download queue`, `fix: resume on 206 responses`).

## Reporting bugs

Open an issue with your OS, the output of `rfdm --version` or the commit hash,
the steps to reproduce, and the log output if any.
