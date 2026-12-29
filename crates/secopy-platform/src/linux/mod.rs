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

/// Opens a native Linux save-file dialog (XDG Desktop Portal `FileChooser`, falling back to
/// `zenity` or `kdialog` only when the portal is unavailable).
pub async fn pick_save_file(title: String, suggested_name: String) -> Option<std::path::PathBuf> {
    match pick_save_file_portal(&title, &suggested_name).await {
        PortalPickResult::Selected(path) => Some(path),
        PortalPickResult::Cancelled => None,
        PortalPickResult::Unavailable => tokio::task::spawn_blocking(move || {
            pick_save_file_cli_fallback(&title, &suggested_name)
        })
        .await
        .ok()
        .flatten(),
    }
}

async fn pick_save_file_portal(title: &str, suggested_name: &str) -> PortalPickResult {
    use ashpd::desktop::file_chooser::SelectedFiles;
    use ashpd::desktop::ResponseError;

    let req = SelectedFiles::save_file()
        .title(title)
        .current_name(suggested_name)
        .modal(true);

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

fn pick_save_file_cli_fallback(title: &str, suggested_name: &str) -> Option<std::path::PathBuf> {
    use std::process::Command;

    if let Ok(output) = Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            &format!("--title={title}"),
            &format!("--filename={suggested_name}"),
        ])
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
        return None;
    }

    if let Ok(output) = Command::new("kdialog")
        .args(["--getsavefilename", suggested_name, "--title", title])
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
    }

    None
}

/// Opens a native Linux open-file dialog (XDG Desktop Portal `FileChooser`, falling back to
/// `zenity` or `kdialog` only when the portal is unavailable).
pub async fn pick_open_file(title: String) -> Option<std::path::PathBuf> {
    match pick_open_file_portal(&title).await {
        PortalPickResult::Selected(path) => Some(path),
        PortalPickResult::Cancelled => None,
        PortalPickResult::Unavailable => {
            tokio::task::spawn_blocking(move || pick_open_file_cli_fallback(&title))
                .await
                .ok()
                .flatten()
        }
    }
}

async fn pick_open_file_portal(title: &str) -> PortalPickResult {
    use ashpd::desktop::file_chooser::SelectedFiles;
    use ashpd::desktop::ResponseError;

    let req = SelectedFiles::open_file().title(title).modal(true);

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

fn pick_open_file_cli_fallback(title: &str) -> Option<std::path::PathBuf> {
    use std::process::Command;

    if let Ok(output) = Command::new("zenity")
        .args(["--file-selection", &format!("--title={title}")])
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
        return None;
    }

    if let Ok(output) = Command::new("kdialog")
        .args(["--getopenfilename", ".", "--title", title])
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
    }

    None
}

/// Triggers a paste keystroke (`Ctrl+V`) into the previously focused application after a short
/// focus-transfer delay using `wtype`, `ydotool`, or `xdotool` (whichever is available).
pub fn trigger_paste() {
    let _ = std::thread::Builder::new()
        .name("secopy-auto-paste".to_string())
        .spawn(|| {
            use std::process::Command;
            use std::time::Duration;

            std::thread::sleep(Duration::from_millis(120));

            let is_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
                || env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"));

            if is_wayland {
                if Command::new("wtype")
                    .args(["-M", "ctrl", "-k", "v", "-m", "ctrl"])
                    .status()
                    .is_ok_and(|s| s.success())
                {
                    return;
                }
                if Command::new("ydotool")
                    .args(["key", "29:1", "47:1", "47:0", "29:0"])
                    .status()
                    .is_ok_and(|s| s.success())
                {
                    return;
                }
            }

            if Command::new("xdotool")
                .args(["key", "--clearmodifiers", "ctrl+v"])
                .status()
                .is_ok_and(|s| s.success())
            {
                return;
            }

            warn!("Auto-paste unavailable: install wtype, ydotool, or xdotool to enable automatic Ctrl+V");
        });
}

/// Best-effort lookup of the currently focused window's `WM_CLASS` on X11/`XWayland` so Secopy
/// can skip recording copies from excluded apps (e.g. password managers).
#[must_use]
pub fn active_window_app_id() -> Option<String> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    use x11rb::rust_connection::RustConnection;

    if env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }

    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots[screen_num].root;
    let active_atom = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;

    let active_reply = conn
        .get_property(false, root, active_atom, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let active_win = active_reply.value32()?.next()?;
    if active_win == 0 {
        return None;
    }

    let class_reply = conn
        .get_property(
            false,
            active_win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            0,
            128,
        )
        .ok()?
        .reply()
        .ok()?;
    if class_reply.value.is_empty() {
        return None;
    }

    let joined: Vec<String> = class_reply
        .value
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join(" "))
    }
}

fn autostart_desktop_path() -> Option<std::path::PathBuf> {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(
        config_home
            .join("autostart")
            .join(format!("{}.desktop", secopy_core::APP_ID)),
    )
}

#[must_use]
pub fn is_autostart_enabled() -> bool {
    let Some(path) = autostart_desktop_path() else {
        return false;
    };
    if !path.is_file() {
        return false;
    }
    std::fs::read_to_string(&path).map_or(true, |content| {
        !content
            .lines()
            .any(|l| l.trim().eq_ignore_ascii_case("Hidden=true"))
            && !content.lines().any(|l| {
                l.trim()
                    .eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
            })
    })
}

pub fn set_autostart_enabled(enabled: bool) -> std::result::Result<(), String> {
    let path = autostart_desktop_path()
        .ok_or_else(|| "Could not determine XDG autostart directory.".to_string())?;

    if !enabled {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|err| format!("Failed to remove autostart entry: {err}"))?;
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create autostart directory: {err}"))?;
    }

    let exe = env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(ToString::to_string))
        .unwrap_or_else(|| "secopy".to_string());
    let exec_line = if exe.contains(char::is_whitespace) {
        format!("\"{exe}\" --start-hidden")
    } else {
        format!("{exe} --start-hidden")
    };

    let desktop_entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Secopy\n\
         Comment=Secure clipboard manager with encrypted vaults\n\
         Exec={exec_line}\n\
         Icon=secopy\n\
         Terminal=false\n\
         Categories=Utility;\n\
         StartupNotify=false\n\
         X-GNOME-Autostart-enabled=true\n"
    );

    std::fs::write(&path, desktop_entry)
        .map_err(|err| format!("Failed to write autostart entry: {err}"))?;
    Ok(())
}
