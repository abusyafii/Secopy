// SPDX-License-Identifier: GPL-3.0-or-later

pub mod clipboard_gnome;
pub mod clipboard_wayland;
pub mod clipboard_x11;
pub mod shortcut;
pub mod tray;

use std::env;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::traits::{
    ClipboardEvent, ClipboardHandle, NoopClipboard, PlatformServices, ShortcutEvent, TrayEvent,
};

pub async fn init_linux_platform(toggle_shortcut: &str) -> PlatformServices {
    let (clipboard_tx, clipboard_rx) = mpsc::unbounded_channel::<ClipboardEvent>();
    let (tray_tx, tray_rx) = mpsc::unbounded_channel::<TrayEvent>();
    let (shortcut_tx, shortcut_rx) = mpsc::unbounded_channel::<ShortcutEvent>();

    let last_written_hash = Arc::new(Mutex::new(None));
    let clipboard = init_clipboard_backend(clipboard_tx, Arc::clone(&last_written_hash)).await;
    info!(
        backend = clipboard.backend_name(),
        "clipboard backend initialized"
    );

    let tray = tray::spawn_tray(tray_tx).await;
    shortcut::spawn_global_shortcut(toggle_shortcut, shortcut_tx);

    PlatformServices {
        clipboard,
        clipboard_rx,
        tray,
        tray_rx,
        shortcut_rx,
    }
}

async fn init_clipboard_backend(
    tx: mpsc::UnboundedSender<ClipboardEvent>,
    last_written_hash: Arc<Mutex<Option<String>>>,
) -> ClipboardHandle {
    let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let is_wayland_session = has_wayland
        || env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"));
    let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

    if is_wayland_session {
        // 1. Prefer the Secopy GNOME Shell extension on GNOME Wayland when active.
        match clipboard_gnome::try_start(tx.clone(), Arc::clone(&last_written_hash)).await {
            Ok(engine) => return ClipboardHandle::new(engine, last_written_hash),
            Err(err) => {
                info!(reason = %err, "GNOME clipboard extension not active; checking Wayland data-control");
            }
        }
    }

    if has_wayland {
        // 2. Try Wayland data-control (ext-data-control-v1 / zwlr_data_control_v1).
        match clipboard_wayland::try_start(tx.clone(), Arc::clone(&last_written_hash)) {
            Ok(engine) => return ClipboardHandle::new(engine, last_written_hash),
            Err(err) => {
                info!(reason = %err, "Wayland data-control unavailable; checking X11/XWayland fallback");
            }
        }
    }

    // 3. X11 or XWayland backend (x11rb + XFixes).
    if has_x11 {
        match clipboard_x11::try_start(tx, Arc::clone(&last_written_hash)) {
            Ok(engine) => return ClipboardHandle::new(engine, last_written_hash),
            Err(err) => {
                warn!(error = %err, "failed to start X11 clipboard backend");
            }
        }
    }

    warn!(
        "No supported Linux clipboard backend detected. On GNOME Wayland, install and enable \
         assets/gnome-extension (secopy-clipboard@abusyafii.github.io)."
    );
    ClipboardHandle::new(Arc::new(NoopClipboard), last_written_hash)
}
