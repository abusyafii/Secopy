// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod desktop;
pub mod error;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub mod stub;
pub mod traits;

pub use error::{PlatformError, Result};
pub use traits::{
    ClipboardEngine, ClipboardEvent, ClipboardHandle, NoopClipboard, NoopShortcut, NoopTray,
    PlatformServices, ShortcutController, ShortcutEvent, ShortcutHandle, ShortcutStatus,
    TrayController, TrayEvent, TrayHandle, TrayMenuEntry,
};

/// Returns `true` on Linux when the active Wayland compositor exposes a
/// data-control clipboard protocol (`ext-data-control-v1` or `zwlr_data_control_v1`).
#[must_use]
pub fn wayland_data_control_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::clipboard_wayland::is_data_control_available()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Sets compositor-level opacity (`0.1`..=`1.0`) for an X11/`XWayland` window on Linux.
pub fn set_x11_window_opacity(window_id: u32, opacity: f32) {
    #[cfg(target_os = "linux")]
    {
        linux::set_x11_window_opacity(window_id, opacity);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window_id, opacity);
    }
}

/// Opens a native OS folder chooser dialog and returns the selected directory path, if any.
#[allow(clippy::unused_async)]
pub async fn pick_directory(initial_dir: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        linux::pick_directory(initial_dir).await
    }
    #[cfg(target_os = "macos")]
    {
        let _ = initial_dir;
        tokio::task::spawn_blocking(|| {
            let out = std::process::Command::new("osascript")
                .args([
                    "-e",
                    "POSIX path of (choose folder with prompt \"Select Folder Sync Directory\")",
                ])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(s))
            }
        })
        .await
        .ok()
        .flatten()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = initial_dir;
        None
    }
}

/// Initializes OS-native clipboard monitoring, system tray, and global shortcuts.
pub async fn init_platform(toggle_shortcut: &str) -> PlatformServices {
    #[cfg(target_os = "linux")]
    {
        linux::init_linux_platform(toggle_shortcut).await
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        desktop::init_desktop_platform(toggle_shortcut).await
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        stub::init_stub_platform(toggle_shortcut).await
    }
}
