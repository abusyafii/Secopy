// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use tracing::warn;

use crate::traits::{
    ClipboardHandle, NoopClipboard, NoopShortcut, NoopTray, PlatformServices, ShortcutHandle,
    TrayHandle,
};

/// Placeholder platform backend for unsupported OS targets.
#[allow(clippy::unused_async)]
pub async fn init_stub_platform(toggle_shortcut: &str) -> PlatformServices {
    warn!("Native platform backend is not yet implemented for this OS; running with noop services");
    let (_clip_tx, clipboard_rx) = mpsc::unbounded_channel();
    let (_tray_tx, tray_rx) = mpsc::unbounded_channel();
    let (_short_tx, shortcut_rx) = mpsc::unbounded_channel();

    PlatformServices {
        clipboard: ClipboardHandle::new(Arc::new(NoopClipboard), Arc::new(Mutex::new(None))),
        clipboard_rx,
        tray: TrayHandle::new(Arc::new(NoopTray)),
        tray_rx,
        shortcut: ShortcutHandle::new(Arc::new(NoopShortcut::new(
            toggle_shortcut,
            "Global hotkeys are not implemented on this platform.",
        ))),
        shortcut_rx,
    }
}
