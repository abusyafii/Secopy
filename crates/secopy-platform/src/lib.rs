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
