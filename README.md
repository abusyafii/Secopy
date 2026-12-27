# Secopy

**Secopy** is a fast, lightweight, keyboard-first clipboard manager rewritten from scratch in **Rust** (inspired by CopyQ, architected for modern Linux Wayland & X11 desktops with cross-platform extensibility).

## Architecture

Secopy is organized as a modular Cargo workspace:

- `crates/secopy-core`: Domain models (`ClipboardItem`, `Tab`, `MimePayload`), BLAKE3 content deduplication, per-MIME size guard (`ClipboardGuard`), search/filter engine, and TOML configuration.
- `crates/secopy-crypto`: Envelope encryption (`AES-256-GCM` + `Argon2id` + `zeroize` RAM wiping), OS keyring integration (`keyring` via pure-Rust Secret Service/Keychain/Credential Manager), and sensitive secret heuristics (`SensitiveDetector`).
- `crates/secopy-storage`: Persistent SQLite database (`rusqlite` bundled, WAL mode) with encrypted tabs, sensitive item TTL auto-expiration, Pin/Tags/Notes, bidirectional folder sync, content-addressed image blob storage, and automatic eviction.
- `crates/secopy-script`: Sandboxed **Rhai** automation engine for `~/.config/secopy/scripts/*.rhai` on-copy hooks (auto-tag, auto-pin, tab routing, text transform, ignore) and `secopy eval`.
- `crates/secopy-platform`: OS abstraction traits (`ClipboardBackend`, `TrayBackend`, `GlobalShortcutBackend`) with Linux, Windows, and macOS implementations:
  - Linux: Wayland Data-Control (`wl-clipboard-rs`), GNOME Shell D-Bus Extension (`zbus`, GNOME 45–50), X11/XWayland (`x11rb` + `XFixes`), `ksni` tray, `ashpd`/X11 global shortcuts
  - Windows & macOS: Native Win32 / NSPasteboard text & image clipboard monitoring (`arboard` + `image`)
- `crates/secopy-ipc`: Single-instance Unix domain socket server & CLI control (`toggle`, `show`, `hide`, `pause`, `resume`, `quit`).
- `crates/secopy-app`: Native Rust desktop GUI built with **Iced** (daemon mode, dark/light themes, tabs, live search, image thumbnails, inline text editing, keyboard shortcuts).

## Quick Start

```bash
# Build workspace
cargo build

# Run Secopy (starts daemon + GUI + tray)
cargo run -p secopy-app

# Control running instance & query history from terminal
cargo run -p secopy-app -- toggle
cargo run -p secopy-app -- list
cargo run -p secopy-app -- read 0
cargo run -p secopy-app -- add "hello secopy"
cargo run -p secopy-app -- add --sensitive "ghp_secret_token"
cargo run -p secopy-app -- copy --index 0
cargo run -p secopy-app -- pin 0
cargo run -p secopy-app -- tag work --index 0
cargo run -p secopy-app -- note "production command" --index 0
cargo run -p secopy-app -- sync --tab Snippets ~/Documents/secopy-snippets
cargo run -p secopy-app -- eval 'read(0).to_upper()'
cargo run -p secopy-app -- tab
cargo run -p secopy-app -- lock
cargo run -p secopy-app -- quit

# Run tests & lints
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## GNOME Wayland Clipboard Extension

On GNOME Wayland (Shell 45–50), install the bundled extension so Secopy can monitor background clipboard changes natively via D-Bus:

```bash
mkdir -p ~/.local/share/gnome-shell/extensions/secopy-clipboard@abusyafii.github.io
cp assets/gnome-extension/* ~/.local/share/gnome-shell/extensions/secopy-clipboard@abusyafii.github.io/
gnome-extensions enable secopy-clipboard@abusyafii.github.io
```

## Keyboard Shortcuts (Inside Secopy)

| Shortcut | Action |
|---|---|
| `↑` / `↓` | Select previous / next item |
| `Enter` | Copy selected item to clipboard & hide window |
| `Ctrl+1` .. `Ctrl+9` | Quick-copy item by position |
| `Ctrl+F` | Focus search bar |
| `F2` | Edit selected text item inline |
| `Delete` | Delete selected item |
| `Ctrl+↑` / `Ctrl+↓` | Reorder selected item |
| `Esc` | Close editor / clear search / hide window to tray |

## License

GPL-3.0-or-later (see [LICENSE](LICENSE)). The original CopyQ C++ codebase is preserved in git history under tag `archive/copyq-cpp`.
