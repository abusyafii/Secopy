# Secopy — Developer & Agent Guide

## Build & Test Commands

```bash
# Check compilation across all workspace crates
cargo check --workspace --all-targets

# Run all unit and integration tests
cargo test --workspace

# Run Clippy with warnings as errors
cargo clippy --workspace --all-targets -- -D warnings

# Verify formatting
cargo fmt --all -- --check

# Run the desktop application
cargo run -p secopy-app
```

## Workspace Structure

- `crates/secopy-core`: UI-agnostic domain types, MIME/password-hint guard, fuzzy search & highlight mask, `HotkeySpec` parser, text transforms & dynamic snippets, TOML config (`AppConfig`).
- `crates/secopy-crypto`: Envelope encryption (`AES-256-GCM` + `Argon2id` + `zeroize`), OS keyring (`KeyringStore`), and sensitive data heuristics (`SensitiveDetector`).
- `crates/secopy-storage`: SQLite (`rusqlite` bundled) persistence, encrypted tabs, cross-tab fuzzy full-text search, vault metadata, TTL expiry purging, Pin/Tags/Notes, bidirectional folder sync, encrypted/plain backup & restore, and blob store for images/large payloads.
- `crates/secopy-script`: Sandboxed Rhai scripting engine for automatic on-copy hooks (`~/.config/secopy/scripts/*.rhai`) and CLI `eval`.
- `crates/secopy-platform`: OS traits with Linux Wayland/GNOME/X11 clipboard, `ksni` tray, GNOME/`ashpd`/X11 global shortcuts, native file/folder pickers, auto-paste, active window detection, autostart, and Windows/macOS clipboard backends.
- `crates/secopy-ipc`: Unix domain socket IPC for single-instance enforcement and CLI control commands.
- `crates/secopy-app`: `secopy` binary with Iced GUI daemon (Dashboard, Quick-Search Popup, Settings Tab, Preview) and Tokio background tasks.
- `assets/`: Icons, `.desktop` file, and GNOME Shell extension (`secopy-clipboard@abusyafii.github.io`).
