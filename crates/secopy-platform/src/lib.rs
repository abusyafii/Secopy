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

/// Opens a native OS save-file dialog and returns the chosen path, if any.
#[allow(clippy::unused_async)]
pub async fn pick_save_file(
    title: impl Into<String>,
    suggested_name: impl Into<String>,
) -> Option<std::path::PathBuf> {
    let title = title.into();
    let suggested = suggested_name.into();
    #[cfg(target_os = "linux")]
    {
        linux::pick_save_file(title, suggested).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (title, suggested);
        None
    }
}

/// Opens a native OS open-file dialog and returns the chosen path, if any.
#[allow(clippy::unused_async)]
pub async fn pick_open_file(title: impl Into<String>) -> Option<std::path::PathBuf> {
    let title = title.into();
    #[cfg(target_os = "linux")]
    {
        linux::pick_open_file(title).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = title;
        None
    }
}

/// Triggers an OS paste keystroke (`Ctrl+V` / `Cmd+V`) after a brief focus delay.
pub fn trigger_paste() {
    #[cfg(target_os = "linux")]
    {
        linux::trigger_paste();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let _ = std::process::Command::new("osascript")
                .args([
                    "-e",
                    "tell application \"System Events\" to keystroke \"v\" using command down",
                ])
                .status();
        });
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let _ = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait('^v')",
                ])
                .status();
        });
    }
}

/// Best-effort identifier (`WM_CLASS` / app name) of the currently focused desktop window.
#[must_use]
pub fn active_window_app_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        linux::active_window_app_id()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Returns `true` if Secopy is configured to launch automatically on user login.
#[must_use]
pub fn is_autostart_enabled() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::is_autostart_enabled()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Enables or disables automatic startup on user login.
pub fn set_autostart_enabled(enabled: bool) -> std::result::Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        linux::set_autostart_enabled(enabled)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = enabled;
        Err("Autostart toggle is only implemented on Linux.".to_string())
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
