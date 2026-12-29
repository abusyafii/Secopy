<div align="center">

<img src="assets/icons/secopy-128.png" width="112" height="112" alt="Secopy Logo" />

# Secopy

**A secure, keyboard-first clipboard manager written in pure Rust.**

[![CI](https://github.com/abusyafii/Secopy/actions/workflows/ci.yml/badge.svg)](https://github.com/abusyafii/Secopy/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.86%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/License-GPL--3.0--or--later-10B981.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platform-Linux%20%7C%20Windows%20%7C%20macOS-38BDF8.svg)](#architecture)

*Spotlight Quick-Search · Encrypted AES-256-GCM vaults · Fuzzy full-text search · Auto-paste & Quick transforms · Bidirectional folder sync · Sandboxed Rhai scripting*

[Features](#features) · [Installation](#installation) · [Usage & CLI](#usage--cli) · [Rhai Automation](#rhai-automation) · [Security Model](#security-model) · [Architecture](#architecture)

</div>

---

## Why Secopy?

Most clipboard managers either treat passwords and API tokens like plain text, struggle on modern Linux Wayland desktops, or carry heavy runtime dependencies.

**Secopy** is built from scratch in **Rust** to solve all three:

- **Security by default** — Automatically detects copied API tokens, JWTs, private keys, and database credentials, masks them on screen & in the system tray, and permanently purges them after a short TTL. Dedicated **Vault tabs** encrypt everything at rest with **AES-256-GCM + Argon2id**.
- **Fast & lightweight** — Pure Rust GUI built with [Iced](https://iced.rs) and bundled SQLite (WAL mode). No Qt, GTK, or Electron required.
- **Built for modern Linux (and beyond)** — First-class support for **GNOME Wayland**, **wlroots/KDE/COSMIC Wayland**, and **X11/XWayland**, plus native clipboard backends for **Windows** and **macOS**.
- **Scriptable & CLI-friendly** — Control history directly from your terminal or automate clipboard workflows with sandboxed [Rhai](https://rhai.rs) scripts.

---

## Features

### Security & Privacy
- **Envelope-Encrypted Vault Tabs:** Random 256-bit DEK encrypted with a KEK derived via **Argon2id**; changing your master passphrase re-wraps only the DEK without re-encrypting every item.
- **Zeroized Memory:** Vault keys are wiped from RAM automatically on lock or exit (`zeroize`).
- **OS Keyring Integration:** Optional auto-unlock via Linux Secret Service, macOS Keychain, or Windows Credential Manager.
- **Sensitive Secret Detection, TTL & Password Manager Protection:** Heuristically detects PEM keys, JWTs, AWS keys, GitHub/GitLab/Slack/Stripe/OpenAI tokens, DB connection strings, and strong passwords — masking previews (`••••••••`) and expiring them automatically. Honors standard password-manager concealment MIME hints (`x-kde-passwordManagerHint`, `application/x-password`, `org.nspasteboard.ConcealedType`) and supports configurable ignored applications.
- **Vault Auto-Lock & Encrypted Backups:** Automatically locks the vault after configurable inactivity and supports exporting/importing plain JSON or AES-256-GCM passphrase-encrypted backup archives directly from Settings.

### Organization & Productivity
- **Multi-Tab Workspace & Full-Height Settings Tab:** Separate work, code snippets, links, and encrypted secrets into dedicated tabs, with a dedicated full-height Settings tab including a live keyboard **Hotkey Recorder**, **Launch on Login** toggle, and native OS **Browse Folder** picker for Folder Sync.
- **Pin, Tags, Notes & Dynamic Snippets:** Pin important entries to keep them at the top and immune to history eviction or `Clear Unpinned`; label items with `#tags` and inline notes; expand `{{date}}`, `{{time}}`, `{{datetime}}`, `{{isodate}}`, and `{{uuid}}` automatically in pinned snippets.
- **Instant Fuzzy Full-Text Search & Match Highlighting:** Search across full text payloads, notes, tags, tab names, and MIME types with fuzzy subsequence matching and accent match highlighting — either inside the main dashboard or via the **Global Hotkey Quick-Search Popup** (`Super+Shift+V` by default, configurable in Settings). Filter by `Text`, `Images`, `HTML`, `Pinned`, and `#tag`.
- **Auto-Paste, Plain Text Copy & Quick Transforms:** Optionally auto-paste selected items (`Ctrl+V` / `Cmd+V`), press `Shift+Enter` to copy as plain text without HTML formatting, or run 1-click transforms (`Trim`, `UPPER`, `lower`, `1-Line`, `Pretty JSON`, `Clean URL`).
- **Quick Preview, Image Support & Save-As:** Press `Ctrl+Space` for full-text or full-resolution image preview, save clipboard images directly to disk, and deduplicate payloads in a content-addressed BLAKE3 blob store with per-MIME OOM guards.
- **Bidirectional Folder Sync:** Keep any non-encrypted tab in sync with a local directory (encrypted tabs and sensitive items are strictly excluded to prevent plaintext leakage).

### Automation & Desktop Integration
- **Native System Font & Modern Icon-Driven UI:** Automatically resolves your OS UI font (GNOME `gsettings` / `fontconfig`) with crisp SVG toolbar icons, Flame clear action, hover tooltips, and Dark/Light themes.
- **Translucent Quick-Search Popup:** Compact, always-on-top command palette (`520×290`, 90% opacity) triggered globally with `Super+Shift+V` — type immediately to fuzzy-search across all unlocked tabs, press `Enter` to copy (or auto-paste), `Shift+Enter` for plain text, or click the Secopy logo to open the full dashboard.
- **Compact System Tray Daemon:** Closing the window hides Secopy to the tray (`ksni` StatusNotifierItem on Linux) with one-click **Quick Search**, **Dashboard**, **Lock/Unlock Vault**, latest clipboard preview, recent history submenu, and capture toggle.
- **Single-Instance IPC & Full CLI:** Launching `secopy` a second time toggles the window and `secopy search` summons Quick-Search (cold-starting the daemon if offline); every history action is scriptable from the terminal with offline SQLite fallback.
- **Sandboxed Rhai Scripting:** Run automatic on-copy hooks or evaluate inline expressions via `secopy eval`.

---

## Installation

### Prerequisites
- **Rust 1.86+** (`rustup` / `cargo`)
- No C development headers (Qt, GTK, libsqlite, or libdbus) are required — all core dependencies are pure Rust or bundled.

### Quick Install on Linux (Recommended)

The bundled [`install.sh`](install.sh) script builds the optimized `--release` binary and installs Secopy for your user account (no `sudo` required) — including the CLI/GUI binary (`~/.local/bin/secopy`), desktop launcher, hicolor app icons, and login autostart (hidden in tray):

```bash
git clone https://github.com/abusyafii/Secopy.git
cd Secopy
./install.sh
```

Useful installer options:

```bash
./install.sh --no-autostart   # Install without login autostart
./install.sh --skip-build     # Reinstall existing target/release/secopy without rebuilding
./install.sh --uninstall      # Remove binary, icons, launcher & autostart (keeps your history/config)
```

### Build Manually from Source (Linux / Windows / macOS)

```bash
git clone https://github.com/abusyafii/Secopy.git
cd Secopy
cargo build --release -p secopy-app
```

The compiled binary is at `target/release/secopy` (or `target/release/secopy.exe` on Windows).

### Optional: GNOME Wayland Clipboard Extension (GNOME 45–50)

GNOME/Mutter does not expose `zwlr_data_control_v1`. Secopy automatically falls back to XWayland (`x11-xfixes`), or you can install the bundled GNOME Shell extension for native Wayland clipboard monitoring over D-Bus:

```bash
mkdir -p ~/.local/share/gnome-shell/extensions/secopy-clipboard@abusyafii.github.io
cp assets/gnome-extension/* ~/.local/share/gnome-shell/extensions/secopy-clipboard@abusyafii.github.io/
gnome-extensions enable secopy-clipboard@abusyafii.github.io
```

> **Tip (Global Quick-Search Hotkey & Auto-Paste):** On GNOME (42–50, Wayland & X11), Secopy automatically registers its `Super+Shift+V` Quick-Search hotkey in **GNOME Settings → Keyboard → Custom Shortcuts** (`secopy search`). On other Wayland desktops it uses XDG Portal `GlobalShortcuts`, and on pure X11 it dynamically binds the configured shortcut. You can record a new hotkey directly from the **Settings** tab. For optional **Auto-Paste** on Linux, install `wtype`, `ydotool`, or `xdotool`.

---

## Usage & CLI

### Starting Secopy

```bash
# Start GUI + background daemon + system tray
secopy

# Start minimized in the system tray
secopy --start-hidden
```

### Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Super+Shift+V` (Global) | Toggle Spotlight-style Quick-Search popup (customizable in Settings) |
| `↑` / `↓` | Select previous / next item |
| `Enter` | Copy selected item to clipboard (auto-paste if enabled) and hide window / popup |
| `Shift+Enter` | Copy selected item as **Plain Text** (strips HTML formatting) |
| `Ctrl+Space` | Open full-text / full-resolution image preview |
| `Ctrl+1` – `Ctrl+9` | Quick-copy visible item `#1`–`#9` |
| `Ctrl+O` (Quick-Search) | Switch from Quick-Search popup to the full dashboard |
| `Ctrl+F` | Focus search bar |
| `F2` | Edit selected text item inline |
| `Delete` | Delete selected item |
| `Ctrl+↑` / `Ctrl+↓` | Reorder selected item |
| `Esc` | Close popup / close active panel / clear search / hide window to tray |

### CLI Reference

```bash
# Window & daemon control
secopy search              # Toggle Quick-Search popup (cold-starts daemon if offline)
secopy toggle              # Show or hide the main dashboard window
secopy show | hide         # Explicitly show or hide
secopy pause | resume      # Pause or resume clipboard monitoring
secopy lock                # Lock encrypted vault & wipe keys from RAM
secopy quit                # Shut down daemon cleanly

# History inspection & editing
secopy list                # List recent items (masked if sensitive)
secopy read 0              # Print latest item to stdout
secopy add "hello secopy"  # Add text (or pipe via stdin: echo hi | secopy add)
secopy add --sensitive "sk_live_..."
secopy copy --index 0      # Copy item #0 back to OS clipboard

# Organization & sync
secopy tab                 # List all tabs
secopy tab Links           # Switch to or create a tab
secopy tab Secrets --encrypted
secopy pin 0               # Pin item #0 (unpin with `secopy unpin 0`)
secopy tag work --index 0  # Add #work tag (`secopy untag work --index 0`)
secopy note "prod deploy" --index 0
secopy sync --tab Snippets ~/Documents/secopy-snippets

# Rhai scripting evaluation
secopy eval 'read(0).to_upper()'
```

---

## Rhai Automation

Drop any `.rhai` file into `~/.config/secopy/scripts/` (auto-created on first run) to run sandboxed rules whenever you copy text. Click **Settings → Reload Scripts** after editing.

### Example: Auto-Tag GitHub Links & Route to a Tab
`~/.config/secopy/scripts/01-links.rhai`:
```rhai
if text.starts_with("https://github.com/") {
    tag("github");
    move_to_tab("Links");
    set_note("GitHub repository link");
}
```

### Example: Clean Whitespace or Ignore Noisy Copies
`~/.config/secopy/scripts/02-cleanup.rhai`:
```rhai
if text.contains("DO_NOT_RECORD") {
    ignore();
}
```

**Available Hook Variables & Functions:**
- **Variables:** `text` (`String`), `mimes` (`Array`), `is_sensitive` (`bool`)
- **Actions:** `ignore()`, `replace_text(s)`, `move_to_tab(name)`, `tag(name)`, `pin()`, `set_note(s)`, `mark_sensitive()`, `set_ttl(seconds)`

**Available `secopy eval` Functions:**
- `read(idx)`, `read_tab(tab, idx)`, `count()`, `tabs()`, `add(text)`, `add_to(tab, text)`, `pin(idx)`, `tag(idx, name)`, `note(idx, text)`

---

## Security Model

| Layer | Implementation |
|---|---|
| **Cipher** | AES-256-GCM (authenticated encryption with per-item/MIME AAD and random 96-bit nonces) |
| **Key Derivation** | Argon2id (64 MiB memory, 3 iterations, random 128-bit salt per vault) |
| **Key Wrapping** | Envelope encryption — random 256-bit DEK wrapped by KEK |
| **Memory Hygiene** | `zeroize` (`ZeroizeOnDrop`) wipes DEK/KEK from RAM when locked or dropped |
| **Storage Isolation** | Encrypted tabs store `"[Locked — unlock vault to view]"` as placeholder text on disk; plaintext is only decrypted in RAM while unlocked |
| **Sync Guardrail** | Encrypted tabs cannot be bound to Folder Sync, and sensitive/expiring items are never exported to disk |

Configuration and data follow standard XDG/OS directories:
- **Config & Scripts:** `~/.config/secopy/config.toml` & `~/.config/secopy/scripts/`
- **Database & Blobs:** `~/.local/share/secopy/history.db` & `~/.local/share/secopy/blobs/`

---

## Architecture

Secopy is organized as a clean, modular 7-crate Cargo workspace:

| Crate | Responsibility |
|---|---|
| `secopy-core` | Domain models, BLAKE3 deduplication, `ClipboardGuard` MIME/password-hint filtering, fuzzy matcher + highlight mask, `HotkeySpec` parser, text transforms & dynamic snippets, TOML config |
| `secopy-crypto` | AES-256-GCM + Argon2id envelope encryption, `zeroize` key lifecycle, OS keyring, `SensitiveDetector` |
| `secopy-storage` | Bundled SQLite (WAL), encrypted tabs, cross-tab fuzzy full-text search, TTL purging, Pin/Tags/Notes, content-addressed blobs, Folder Sync, and encrypted/plain Backup & Restore |
| `secopy-script` | Sandboxed Rhai engine (50k operation cap) for on-copy hooks and CLI `eval` |
| `secopy-platform` | OS traits with Linux (GNOME D-Bus, Wayland Data-Control, X11 XFixes, `ksni` tray, GNOME/`ashpd`/X11 global shortcuts, native file/folder pickers, auto-paste, active window detection, autostart) & Windows/macOS (`arboard`) |
| `secopy-ipc` | Single-instance Unix domain socket request–reply server & CLI client |
| `secopy-app` | `secopy` binary — CLI entrypoint, Tokio daemon loop, and Iced GUI (Dashboard, Quick-Search Popup, Full-Height Settings Tab & Preview) |

---

## Development & Testing

```bash
# Run all unit & integration tests across the workspace
cargo test --workspace

# Run strict pedantic Clippy lints
cargo clippy --workspace --all-targets -- -D warnings

# Check formatting
cargo fmt --all -- --check
```

---

## License

Licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE) for details.
