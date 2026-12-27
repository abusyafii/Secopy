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
    ClipboardEngine, ClipboardEvent, ClipboardHandle, NoopClipboard, NoopTray, PlatformServices,
    ShortcutEvent, TrayController, TrayEvent, TrayHandle, TrayMenuEntry,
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
