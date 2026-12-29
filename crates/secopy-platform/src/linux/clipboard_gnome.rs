// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use secopy_core::{
    ClipboardContent, MIME_IMAGE_JPEG, MIME_IMAGE_PNG, MIME_IMAGE_WEBP, MIME_TEXT_HTML,
    MIME_TEXT_PLAIN, MIME_TEXT_PLAIN_UTF8,
};
use tokio::sync::mpsc;
use tracing::{debug, warn};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{interface, proxy, Connection};

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardEngine, ClipboardEvent};

const SERVICE_NAME: &str = "io.github.abusyafii.secopy.GnomeClipboard";
const OBJECT_PATH: &str = "/io/github/abusyafii/secopy/GnomeClipboard";
const CLIENT_OBJECT_PATH: &str = "/io/github/abusyafii/secopy/GnomeClipboardClient";
const CLIPBOARD_TYPE_CLIPBOARD: i32 = 0;

const INTERESTING_MIMES: &[&str] = &[
    MIME_TEXT_PLAIN_UTF8,
    MIME_TEXT_PLAIN,
    MIME_TEXT_HTML,
    MIME_IMAGE_PNG,
    MIME_IMAGE_JPEG,
    MIME_IMAGE_WEBP,
];

#[proxy(
    interface = "io.github.abusyafii.Secopy.GnomeClipboard1",
    default_service = "io.github.abusyafii.secopy.GnomeClipboard",
    default_path = "/io/github/abusyafii/secopy/GnomeClipboard"
)]
trait GnomeClipboardService {
    fn register_clipboard_client(&self, clipboard_types: i32) -> zbus::Result<()>;
    fn unregister_clipboard_client(&self) -> zbus::Result<()>;
    fn set_clipboard_data(
        &self,
        clipboard_type: i32,
        format: &str,
        value: &Value<'_>,
    ) -> zbus::Result<()>;
    fn get_clipboard_data(
        &self,
        clipboard_type: i32,
        formats: Vec<String>,
    ) -> zbus::Result<HashMap<String, OwnedValue>>;
    fn get_clipboard_formats(&self, clipboard_type: i32) -> zbus::Result<Vec<String>>;
}

struct GnomeClientReceiver {
    notify_tx: mpsc::UnboundedSender<i32>,
}

#[interface(name = "io.github.abusyafii.Secopy.GnomeClipboardClient1")]
impl GnomeClientReceiver {
    fn clipboard_changed(&self, clipboard_type: i32) {
        let _ = self.notify_tx.send(clipboard_type);
    }
}

pub struct GnomeClipboardEngine {
    runtime: tokio::runtime::Handle,
    connection: Connection,
}

impl ClipboardEngine for GnomeClipboardEngine {
    fn backend_name(&self) -> &'static str {
        "gnome-dbus"
    }

    fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        let conn = self.connection.clone();
        let formats = content.formats.clone();
        self.runtime.block_on(async move {
            let proxy = GnomeClipboardServiceProxy::new(&conn)
                .await
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

            // Write primary format (prefer image/png or UTF-8 text/plain for Wayland/XWayland compatibility).
            if let Some((mime, bytes)) = select_primary_write_format(&formats) {
                let wire_mime = if mime == MIME_TEXT_PLAIN {
                    MIME_TEXT_PLAIN_UTF8
                } else {
                    mime
                };
                let value = Value::from(bytes.to_vec());
                proxy
                    .set_clipboard_data(CLIPBOARD_TYPE_CLIPBOARD, wire_mime, &value)
                    .await
                    .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;
            }
            Ok(())
        })
    }

    fn get_current(&self) -> Result<Option<ClipboardContent>> {
        let conn = self.connection.clone();
        self.runtime
            .block_on(async move { fetch_gnome_clipboard(&conn).await })
    }
}

pub async fn try_start(
    tx: mpsc::UnboundedSender<ClipboardEvent>,
    last_written_hash: Arc<Mutex<Option<String>>>,
) -> Result<Arc<dyn ClipboardEngine>> {
    let connection = Connection::session()
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(format!("D-Bus session error: {e}")))?;

    let dbus_proxy = zbus::fdo::DBusProxy::new(&connection)
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    let name = zbus::names::BusName::try_from(SERVICE_NAME)
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    let has_owner = dbus_proxy
        .name_has_owner(name)
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    if !has_owner {
        return Err(PlatformError::ClipboardUnavailable(format!(
            "D-Bus service {SERVICE_NAME} has no owner"
        )));
    }

    let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<i32>();
    connection
        .object_server()
        .at(CLIENT_OBJECT_PATH, GnomeClientReceiver { notify_tx })
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let proxy = GnomeClipboardServiceProxy::new(&connection)
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    proxy
        .register_clipboard_client(CLIPBOARD_TYPE_CLIPBOARD)
        .await
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let watch_conn = connection.clone();
    tokio::spawn(async move {
        let mut last_seen_hash: Option<String> = None;
        while let Some(clipboard_type) = notify_rx.recv().await {
            if clipboard_type != CLIPBOARD_TYPE_CLIPBOARD {
                continue;
            }
            match fetch_gnome_clipboard(&watch_conn).await {
                Ok(Some(content)) => {
                    let hash = content.compute_hash();
                    if is_self_written(&last_written_hash, &hash) {
                        debug!("skipping GNOME clipboard event caused by Secopy self-copy");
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
                Ok(None) => {}
                Err(err) => warn!(error = %err, "failed to read GNOME clipboard"),
            }
        }
    });

    Ok(Arc::new(GnomeClipboardEngine {
        runtime: tokio::runtime::Handle::current(),
        connection,
    }))
}

async fn fetch_gnome_clipboard(conn: &Connection) -> Result<Option<ClipboardContent>> {
    let proxy = GnomeClipboardServiceProxy::builder(conn)
        .destination(SERVICE_NAME)
        .and_then(|b| b.path(OBJECT_PATH))
        .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?
        .build()
        .await
        .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

    let advertised = proxy
        .get_clipboard_formats(CLIPBOARD_TYPE_CLIPBOARD)
        .await
        .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

    let requested: Vec<String> = INTERESTING_MIMES
        .iter()
        .filter(|mime| advertised.iter().any(|a| a == *mime))
        .map(|s| (*s).to_string())
        .collect();

    if requested.is_empty() {
        return Ok(None);
    }

    let raw_map = proxy
        .get_clipboard_data(CLIPBOARD_TYPE_CLIPBOARD, requested)
        .await
        .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

    let mut formats = BTreeMap::new();
    for (mime, owned_val) in raw_map {
        if let Ok(bytes) = Vec::<u8>::try_from(owned_val) {
            if !bytes.is_empty() {
                formats.insert(normalize_mime(&mime), bytes);
            }
        }
    }

    if formats.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ClipboardContent::new(formats)))
    }
}

fn normalize_mime(mime: &str) -> String {
    if mime == MIME_TEXT_PLAIN_UTF8 {
        MIME_TEXT_PLAIN.to_string()
    } else {
        mime.to_string()
    }
}

fn select_primary_write_format(formats: &BTreeMap<String, Vec<u8>>) -> Option<(&str, &[u8])> {
    for mime in [
        MIME_IMAGE_PNG,
        MIME_IMAGE_JPEG,
        MIME_IMAGE_WEBP,
        MIME_TEXT_PLAIN_UTF8,
        MIME_TEXT_PLAIN,
        MIME_TEXT_HTML,
    ] {
        if let Some(bytes) = formats.get(mime) {
            return Some((mime, bytes.as_slice()));
        }
    }
    formats
        .iter()
        .next()
        .map(|(m, b)| (m.as_str(), b.as_slice()))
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
