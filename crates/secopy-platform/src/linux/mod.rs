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
    let shortcut = shortcut::spawn_global_shortcut(toggle_shortcut, shortcut_tx);

    PlatformServices {
        clipboard,
        clipboard_rx,
        tray,
        tray_rx,
        shortcut,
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

/// Sets compositor-level window opacity (`_NET_WM_WINDOW_OPACITY`) on an X11/`XWayland` window.
pub fn set_x11_window_opacity(window_id: u32, opacity: f32) {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    let clamped = f64::from(opacity.clamp(0.1, 1.0));
    let cardinal = (clamped * f64::from(u32::MAX)).round() as u32;

    let Ok((conn, _)) = RustConnection::connect(None) else {
        return;
    };
    let Ok(atom_cookie) = conn.intern_atom(false, b"_NET_WM_WINDOW_OPACITY") else {
        return;
    };
    let Ok(atom_reply) = atom_cookie.reply() else {
        return;
    };
    let _ = conn.change_property32(
        PropMode::REPLACE,
        window_id,
        atom_reply.atom,
        AtomEnum::CARDINAL,
        &[cardinal],
    );
    let _ = conn.flush();
}

enum PortalPickResult {
    Selected(std::path::PathBuf),
    Cancelled,
    Unavailable,
}

/// Opens a native Linux folder picker dialog (XDG Desktop Portal `FileChooser`, falling back to
/// `zenity` or `kdialog` only when the portal is unavailable). Runs asynchronously so the GUI
/// thread stays responsive.
pub async fn pick_directory(initial_dir: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    match pick_directory_portal(initial_dir.as_deref()).await {
        PortalPickResult::Selected(path) => Some(path),
        PortalPickResult::Cancelled => None,
        PortalPickResult::Unavailable => {
            tokio::task::spawn_blocking(move || pick_directory_cli_fallback(initial_dir.as_deref()))
                .await
                .ok()
                .flatten()
        }
    }
}

async fn pick_directory_portal(initial_dir: Option<&std::path::Path>) -> PortalPickResult {
    use ashpd::desktop::file_chooser::SelectedFiles;
    use ashpd::desktop::ResponseError;

    let base_req = || {
        SelectedFiles::open_file()
            .title("Select Folder Sync Directory")
            .directory(true)
            .modal(true)
    };

    let req = match initial_dir.filter(|p| p.is_dir()) {
        Some(dir) => base_req()
            .current_folder(dir)
            .unwrap_or_else(|_| base_req()),
        None => base_req(),
    };

    let request = match req.send().await {
        Ok(r) => r,
        Err(ashpd::Error::Response(ResponseError::Cancelled | ResponseError::Other)) => {
            return PortalPickResult::Cancelled;
        }
        Err(_) => return PortalPickResult::Unavailable,
    };

    match request.response() {
        Ok(files) => files
            .uris()
            .first()
            .and_then(|uri| uri.to_file_path().ok())
            .map_or(PortalPickResult::Cancelled, PortalPickResult::Selected),
        Err(ashpd::Error::Response(ResponseError::Cancelled | ResponseError::Other)) => {
            PortalPickResult::Cancelled
        }
        Err(_) => PortalPickResult::Unavailable,
    }
}

fn pick_directory_cli_fallback(
    initial_dir: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    use std::process::Command;

    // 1. zenity (GNOME / GTK)
    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection",
        "--directory",
        "--title=Select Folder Sync Directory",
    ]);
    if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
        if let Some(s) = dir.to_str() {
            zenity.arg(format!("--filename={s}/"));
        }
    }
    if let Ok(output) = zenity.output() {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(std::path::PathBuf::from(path));
            }
        }
        return None;
    }

    // 2. kdialog (KDE)
    let start = initial_dir
        .filter(|p| p.is_dir())
        .and_then(|p| p.to_str())
        .unwrap_or(".");
    if let Ok(output) = Command::new("kdialog")
        .args([
            "--getexistingdirectory",
            start,
            "--title",
            "Select Folder Sync Directory",
        ])
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(std::path::PathBuf::from(path));
            }
        }
    }

    None
}
