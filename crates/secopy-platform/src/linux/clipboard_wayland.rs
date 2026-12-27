// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use secopy_core::{
    ClipboardContent, MIME_IMAGE_JPEG, MIME_IMAGE_PNG, MIME_IMAGE_WEBP, MIME_TEXT_HTML,
    MIME_TEXT_PLAIN, MIME_TEXT_PLAIN_UTF8,
};
use tokio::sync::mpsc;
use tracing::{debug, warn};
use wl_clipboard_rs::copy::{MimeSource, MimeType as CopyMime, Options as CopyOptions, Source};
use wl_clipboard_rs::paste::{
    get_contents, get_mime_types, ClipboardType, Error as PasteError, MimeType as PasteMime, Seat,
};

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardEngine, ClipboardEvent};

const POLL_INTERVAL: Duration = Duration::from_millis(450);

pub struct WaylandClipboardEngine;

impl ClipboardEngine for WaylandClipboardEngine {
    fn backend_name(&self) -> &'static str {
        "wayland-data-control"
    }

    fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        let mut sources = Vec::new();
        for (mime, bytes) in &content.formats {
            sources.push(MimeSource {
                source: Source::Bytes(bytes.clone().into_boxed_slice()),
                mime_type: CopyMime::Specific(mime.clone()),
            });
            if mime == MIME_TEXT_PLAIN {
                sources.push(MimeSource {
                    source: Source::Bytes(bytes.clone().into_boxed_slice()),
                    mime_type: CopyMime::Specific(MIME_TEXT_PLAIN_UTF8.to_string()),
                });
            }
        }
        if sources.is_empty() {
            return Ok(());
        }

        let mut opts = CopyOptions::new();
        opts.foreground(false);
        opts.copy_multi(sources)
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))
    }

    fn get_current(&self) -> Result<Option<ClipboardContent>> {
        read_wayland_clipboard()
    }
}

/// Synchronously probes whether the active Wayland compositor exposes
/// `ext-data-control-v1` or `zwlr_data_control_v1`.
#[must_use]
pub fn is_data_control_available() -> bool {
    matches!(
        get_mime_types(ClipboardType::Regular, Seat::Unspecified),
        Ok(_) | Err(PasteError::ClipboardEmpty | PasteError::NoSeats)
    )
}

pub fn try_start(
    tx: mpsc::UnboundedSender<ClipboardEvent>,
    last_written_hash: Arc<Mutex<Option<String>>>,
) -> Result<Arc<dyn ClipboardEngine>> {
    // Probe whether compositor exposes ext-data-control-v1 or zwlr_data_control_v1.
    match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(_) | Err(PasteError::ClipboardEmpty | PasteError::NoSeats) => {}
        Err(err) => {
            return Err(PlatformError::ClipboardUnavailable(format!(
                "Wayland data-control probe failed: {err}"
            )));
        }
    }

    tokio::spawn(async move {
        let mut last_seen_hash: Option<String> = None;
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        loop {
            interval.tick().await;
            let read_result = tokio::task::spawn_blocking(read_wayland_clipboard).await;
            match read_result {
                Ok(Ok(Some(content))) => {
                    let hash = content.compute_hash();
                    if is_self_written(&last_written_hash, &hash) {
                        debug!("skipping Wayland clipboard event caused by Secopy self-copy");
                        last_seen_hash = Some(hash);
                        continue;
                    }
                    if last_seen_hash.as_deref() == Some(hash.as_str()) {
                        continue;
                    }
                    last_seen_hash = Some(hash);
                    if tx.send(ClipboardEvent { content }).is_err() {
                        break;
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => debug!(error = %err, "Wayland clipboard read skipped"),
                Err(err) => {
                    warn!(error = %err, "Wayland clipboard watcher task panicked");
                    break;
                }
            }
        }
    });

    Ok(Arc::new(WaylandClipboardEngine))
}

fn read_wayland_clipboard() -> Result<Option<ClipboardContent>> {
    let mimes = match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(m) => m,
        Err(PasteError::ClipboardEmpty | PasteError::NoSeats | PasteError::NoMimeType) => {
            return Ok(None);
        }
        Err(err) => return Err(PlatformError::ClipboardOperation(err.to_string())),
    };

    let mut formats = BTreeMap::new();

    // Prefer PNG/JPEG/WEBP if present.
    for image_mime in [MIME_IMAGE_PNG, MIME_IMAGE_JPEG, MIME_IMAGE_WEBP] {
        if mimes.contains(image_mime) {
            if let Some(bytes) = read_single_mime(image_mime) {
                formats.insert(image_mime.to_string(), bytes);
                break;
            }
        }
    }

    // Read plain text if present.
    let text_mime = if mimes.contains(MIME_TEXT_PLAIN_UTF8) {
        Some(MIME_TEXT_PLAIN_UTF8)
    } else if mimes.contains(MIME_TEXT_PLAIN) {
        Some(MIME_TEXT_PLAIN)
    } else {
        None
    };
    if let Some(mime) = text_mime {
        if let Some(bytes) = read_single_mime(mime) {
            formats.insert(MIME_TEXT_PLAIN.to_string(), bytes);
        }
    }

    // Read HTML if present and no image was captured.
    if formats.is_empty() && mimes.contains(MIME_TEXT_HTML) {
        if let Some(bytes) = read_single_mime(MIME_TEXT_HTML) {
            formats.insert(MIME_TEXT_HTML.to_string(), bytes);
        }
    }

    if formats.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ClipboardContent::new(formats)))
    }
}

fn read_single_mime(mime: &str) -> Option<Vec<u8>> {
    let (mut pipe, _) = get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        PasteMime::Specific(mime),
    )
    .ok()?;
    let mut buf = Vec::new();
    pipe.read_to_end(&mut buf).ok()?;
    if buf.is_empty() {
        None
    } else {
        Some(buf)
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
