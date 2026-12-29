// SPDX-License-Identifier: GPL-3.0-or-later

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arboard::{Clipboard, ImageData};
use image::{ImageBuffer, ImageFormat, Rgba};
use secopy_core::{ClipboardContent, MIME_IMAGE_PNG, MIME_TEXT_PLAIN};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::error::{PlatformError, Result};
use crate::traits::{
    ClipboardEngine, ClipboardEvent, ClipboardHandle, NoopShortcut, NoopTray, PlatformServices,
    ShortcutHandle, TrayHandle,
};

const POLL_INTERVAL: Duration = Duration::from_millis(400);

struct DesktopClipboardEngine;

impl ClipboardEngine for DesktopClipboardEngine {
    fn backend_name(&self) -> &'static str {
        #[cfg(target_os = "windows")]
        {
            "windows-clipboard"
        }
        #[cfg(target_os = "macos")]
        {
            "macos-pasteboard"
        }
    }

    fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        let mut clipboard =
            Clipboard::new().map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

        if let Some((_, bytes)) = content.primary_image() {
            let decoded = image::load_from_memory(bytes)
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?
                .to_rgba8();
            let (width, height) = decoded.dimensions();
            let img_data = ImageData {
                width: width as usize,
                height: height as usize,
                bytes: Cow::Owned(decoded.into_raw()),
            };
            clipboard
                .set_image(img_data)
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;
            return Ok(());
        }

        if let Some(text) = content.primary_text() {
            clipboard
                .set_text(text)
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;
        }
        Ok(())
    }

    fn get_current(&self) -> Result<Option<ClipboardContent>> {
        read_desktop_clipboard()
    }
}

#[allow(clippy::unused_async)]
pub async fn init_desktop_platform(_toggle_shortcut: &str) -> PlatformServices {
    let (clipboard_tx, clipboard_rx) = mpsc::unbounded_channel();
    let (_tray_tx, tray_rx) = mpsc::unbounded_channel();
    let (_short_tx, shortcut_rx) = mpsc::unbounded_channel();

    let last_written_hash: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let watcher_hash = Arc::clone(&last_written_hash);

    tokio::spawn(async move {
        let mut last_seen_hash: Option<String> = None;
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        loop {
            interval.tick().await;
            let result = tokio::task::spawn_blocking(read_desktop_clipboard).await;
            match result {
                Ok(Ok(Some(content))) => {
                    let hash = content.compute_hash();
                    if is_self_written(&watcher_hash, &hash) {
                        debug!("skipping desktop clipboard event caused by Secopy self-copy");
                        last_seen_hash = Some(hash);
                        continue;
                    }
                    if last_seen_hash.as_deref() == Some(hash.as_str()) {
                        continue;
                    }
                    last_seen_hash = Some(hash);
                    if clipboard_tx.send(ClipboardEvent { content }).is_err() {
                        break;
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => debug!(error = %err, "desktop clipboard poll error"),
                Err(err) => {
                    warn!(error = %err, "desktop clipboard watcher task panicked");
                    break;
                }
            }
        }
    });

    let engine = Arc::new(DesktopClipboardEngine);
    info!(
        backend = engine.backend_name(),
        "desktop clipboard backend initialized"
    );

    let shortcut = ShortcutHandle::new(Arc::new(NoopShortcut::new(
        _toggle_shortcut,
        "Global hotkey registration on this OS uses system shortcut settings.",
    )));

    PlatformServices {
        clipboard: ClipboardHandle::new(engine, last_written_hash),
        clipboard_rx,
        tray: TrayHandle::new(Arc::new(NoopTray)),
        tray_rx,
        shortcut,
        shortcut_rx,
    }
}

fn read_desktop_clipboard() -> Result<Option<ClipboardContent>> {
    let mut clipboard =
        Clipboard::new().map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let mut formats = BTreeMap::new();

    if let Ok(text) = clipboard.get_text() {
        if !text.is_empty() {
            formats.insert(MIME_TEXT_PLAIN.to_string(), text.into_bytes());
        }
    }

    if formats.is_empty() {
        if let Ok(img) = clipboard.get_image() {
            if let Some(rgba) = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(
                img.width as u32,
                img.height as u32,
                img.bytes.into_owned(),
            ) {
                let mut png_bytes = Cursor::new(Vec::new());
                if rgba.write_to(&mut png_bytes, ImageFormat::Png).is_ok() {
                    formats.insert(MIME_IMAGE_PNG.to_string(), png_bytes.into_inner());
                }
            }
        }
    }

    if formats.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ClipboardContent::new(formats)))
    }
}

fn is_self_written(last_written: &Mutex<Option<String>>, hash: &str) -> bool {
    if let Ok(mut guard) = last_written.lock() {
        if guard.as_deref() == Some(hash) {
            *guard = None;
            return true;
        }
    }
    false
}
