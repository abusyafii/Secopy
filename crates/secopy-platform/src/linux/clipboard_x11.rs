// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use secopy_core::{ClipboardContent, MIME_IMAGE_PNG, MIME_TEXT_HTML, MIME_TEXT_PLAIN};
use tokio::sync::mpsc;
use tracing::{debug, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::{self, ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, EventMask, PropMode, SelectionNotifyEvent,
    SelectionRequestEvent, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::COPY_DEPTH_FROM_PARENT;

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardEngine, ClipboardEvent};

#[derive(Clone, Copy)]
struct X11Atoms {
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    utf8_string: Atom,
    string: Atom,
    text_plain: Atom,
    text_plain_utf8: Atom,
    text_html: Atom,
    image_png: Atom,
    property: Atom,
}

impl X11Atoms {
    fn intern(conn: &RustConnection) -> Result<Self> {
        let intern = |name: &[u8]| -> Result<Atom> {
            conn.intern_atom(false, name)
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?
                .reply()
                .map(|r| r.atom)
                .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))
        };
        Ok(Self {
            clipboard: intern(b"CLIPBOARD")?,
            targets: intern(b"TARGETS")?,
            timestamp: intern(b"TIMESTAMP")?,
            utf8_string: intern(b"UTF8_STRING")?,
            string: Atom::from(AtomEnum::STRING),
            text_plain: intern(b"text/plain")?,
            text_plain_utf8: intern(b"text/plain;charset=utf-8")?,
            text_html: intern(b"text/html")?,
            image_png: intern(b"image/png")?,
            property: intern(b"SECOPY_SELECTION")?,
        })
    }
}

pub struct X11ClipboardEngine {
    owner_conn: Arc<RustConnection>,
    owner_window: Window,
    atoms: X11Atoms,
    owned_content: Arc<RwLock<Option<ClipboardContent>>>,
    selection_served: Arc<(Mutex<u64>, Condvar)>,
}

impl ClipboardEngine for X11ClipboardEngine {
    fn backend_name(&self) -> &'static str {
        "x11-xfixes"
    }

    fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        let served_before = self.selection_served.0.lock().map_or(0, |guard| *guard);

        {
            let mut guard = self
                .owned_content
                .write()
                .map_err(|_| PlatformError::ClipboardOperation("clipboard lock poisoned".into()))?;
            *guard = Some(content.clone());
        }

        // Claim CLIPBOARD synchronously while the calling window (e.g. Quick-Search popup)
        // is still open and focused — required on XWayland/Mutter so the Wayland bridge
        // accepts the selection transfer before the popup closes.
        self.owner_conn
            .set_selection_owner(self.owner_window, self.atoms.clipboard, x11rb::CURRENT_TIME)
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;
        self.owner_conn
            .flush()
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

        let owner = self
            .owner_conn
            .get_selection_owner(self.atoms.clipboard)
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?
            .reply()
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?
            .owner;
        if owner != self.owner_window {
            warn!(
                expected = self.owner_window,
                actual = owner,
                "X11 CLIPBOARD ownership was not granted to Secopy helper window"
            );
        }

        // Wait briefly for compositor bridges (e.g. GNOME/Mutter XWayland) to query TARGETS
        // and any immediate follow-up format while the popup window still holds focus.
        let (lock, cvar) = &*self.selection_served;
        if let Ok(guard) = lock.lock() {
            let (guard, _) = cvar
                .wait_timeout_while(guard, Duration::from_millis(80), |count| {
                    *count == served_before
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *guard > served_before {
                drop(guard);
                thread::sleep(Duration::from_millis(20));
            }
        }

        Ok(())
    }

    fn get_current(&self) -> Result<Option<ClipboardContent>> {
        let (conn, screen_num) = RustConnection::connect(None)
            .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
        let atoms = X11Atoms::intern(&conn)?;
        let win = create_helper_window(&conn, screen_num)?;
        Ok(read_x11_clipboard(&conn, win, &atoms))
    }
}

pub fn try_start(
    tx: mpsc::UnboundedSender<ClipboardEvent>,
    last_written_hash: Arc<Mutex<Option<String>>>,
) -> Result<Arc<dyn ClipboardEngine>> {
    // Dedicated connection #1: owns CLIPBOARD and serves SelectionRequest events immediately.
    let (owner_conn_raw, owner_screen) = RustConnection::connect(None)
        .map_err(|e| PlatformError::ClipboardUnavailable(format!("X11 connect failed: {e}")))?;
    let owner_atoms = X11Atoms::intern(&owner_conn_raw)?;
    let owner_window = create_helper_window(&owner_conn_raw, owner_screen)?;
    let owner_conn = Arc::new(owner_conn_raw);

    // Dedicated connection #2: monitors external CLIPBOARD changes via XFixes without
    // ever blocking or consuming SelectionRequest events meant for `owner_window`.
    let (watch_conn, watch_screen) = RustConnection::connect(None).map_err(|e| {
        PlatformError::ClipboardUnavailable(format!("X11 watcher connect failed: {e}"))
    })?;
    xfixes::query_version(&watch_conn, 5, 0)
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?
        .reply()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    let watch_atoms = X11Atoms::intern(&watch_conn)?;
    let watch_window = create_helper_window(&watch_conn, watch_screen)?;

    watch_conn
        .xfixes_select_selection_input(
            watch_window,
            watch_atoms.clipboard,
            SelectionEventMask::SET_SELECTION_OWNER,
        )
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    watch_conn
        .flush()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let owned_content: Arc<RwLock<Option<ClipboardContent>>> = Arc::new(RwLock::new(None));
    let selection_served = Arc::new((Mutex::new(0u64), Condvar::new()));

    // Thread #1: serve X11 SelectionRequest / SelectionClear for `owner_window`.
    {
        let conn = Arc::clone(&owner_conn);
        let owned = Arc::clone(&owned_content);
        let served = Arc::clone(&selection_served);
        thread::Builder::new()
            .name("secopy-x11-owner".to_string())
            .spawn(move || loop {
                match conn.wait_for_event() {
                    Ok(Event::SelectionRequest(req)) => {
                        let content_guard = owned.read().ok();
                        handle_selection_request(
                            &conn,
                            &owner_atoms,
                            req,
                            content_guard.as_deref().and_then(Option::as_ref),
                        );
                        let (lock, cvar) = &*served;
                        if let Ok(mut count) = lock.lock() {
                            *count = count.wrapping_add(1);
                            cvar.notify_all();
                        }
                    }
                    Ok(Event::SelectionClear(ev)) if ev.selection == owner_atoms.clipboard => {
                        let still_owner = conn
                            .get_selection_owner(owner_atoms.clipboard)
                            .ok()
                            .and_then(|c| c.reply().ok())
                            .is_some_and(|r| r.owner == owner_window);
                        if !still_owner {
                            if let Ok(mut guard) = owned.write() {
                                *guard = None;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "X11 clipboard owner loop terminated");
                        return;
                    }
                }
            })
            .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    }

    // Thread #2: watch external clipboard ownership changes via XFixes.
    thread::Builder::new()
        .name("secopy-x11-clipboard".to_string())
        .spawn(move || {
            let mut last_seen_hash: Option<String> = None;

            loop {
                match watch_conn.wait_for_event() {
                    Ok(Event::XfixesSelectionNotify(ev)) => {
                        if ev.owner == owner_window
                            || ev.owner == watch_window
                            || ev.owner == x11rb::NONE
                        {
                            continue;
                        }
                        if let Some(content) =
                            read_x11_clipboard(&watch_conn, watch_window, &watch_atoms)
                        {
                            let hash = content.compute_hash();
                            if is_self_written(&last_written_hash, &hash) {
                                debug!("skipping X11 clipboard event caused by Secopy self-copy");
                                last_seen_hash = Some(hash);
                                continue;
                            }
                            if last_seen_hash.as_deref() == Some(hash.as_str()) {
                                continue;
                            }
                            last_seen_hash = Some(hash);
                            if tx.send(ClipboardEvent { content }).is_err() {
                                return;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "X11 clipboard watcher loop terminated");
                        return;
                    }
                }
            }
        })
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    Ok(Arc::new(X11ClipboardEngine {
        owner_conn,
        owner_window,
        atoms: owner_atoms,
        owned_content,
        selection_served,
    }))
}

fn create_helper_window(conn: &RustConnection, screen_num: usize) -> Result<Window> {
    let screen = &conn.setup().roots[screen_num];
    let window = conn
        .generate_id()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        screen.root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &x11rb::protocol::xproto::CreateWindowAux::new()
            .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
    )
    .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    conn.flush()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    Ok(window)
}

fn read_x11_clipboard(
    conn: &RustConnection,
    window: Window,
    atoms: &X11Atoms,
) -> Option<ClipboardContent> {
    let mut formats = BTreeMap::new();

    if let Some(png) = request_selection_target(
        conn,
        window,
        atoms.clipboard,
        atoms.image_png,
        atoms.property,
    ) {
        if !png.is_empty() {
            formats.insert(MIME_IMAGE_PNG.to_string(), png);
        }
    }

    let text = request_selection_target(
        conn,
        window,
        atoms.clipboard,
        atoms.utf8_string,
        atoms.property,
    )
    .or_else(|| {
        request_selection_target(
            conn,
            window,
            atoms.clipboard,
            atoms.text_plain_utf8,
            atoms.property,
        )
    })
    .or_else(|| {
        request_selection_target(
            conn,
            window,
            atoms.clipboard,
            atoms.text_plain,
            atoms.property,
        )
    });
    if let Some(bytes) = text {
        if !bytes.is_empty() {
            formats.insert(MIME_TEXT_PLAIN.to_string(), bytes);
        }
    }

    if formats.is_empty() {
        None
    } else {
        Some(ClipboardContent::new(formats))
    }
}

fn request_selection_target(
    conn: &RustConnection,
    window: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
) -> Option<Vec<u8>> {
    conn.delete_property(window, property).ok()?;
    conn.convert_selection(window, selection, target, property, x11rb::CURRENT_TIME)
        .ok()?;
    conn.flush().ok()?;

    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        match conn.poll_for_event().ok()? {
            Some(Event::SelectionNotify(ev))
                if ev.selection == selection && ev.target == target =>
            {
                if ev.property == x11rb::NONE {
                    return None;
                }
                let reply = conn
                    .get_property(true, window, property, AtomEnum::ANY, 0, 16 * 1024 * 1024)
                    .ok()?
                    .reply()
                    .ok()?;
                return Some(reply.value);
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    None
}

fn handle_selection_request(
    conn: &RustConnection,
    atoms: &X11Atoms,
    req: SelectionRequestEvent,
    owned: Option<&ClipboardContent>,
) {
    let property = if req.property == x11rb::NONE {
        req.target
    } else {
        req.property
    };

    let mut fulfilled = false;
    if let Some(content) = owned {
        if req.target == atoms.targets {
            let mut supported = vec![atoms.targets, atoms.timestamp];
            if content.primary_text().is_some() {
                supported.extend([
                    atoms.utf8_string,
                    atoms.text_plain_utf8,
                    atoms.text_plain,
                    atoms.string,
                ]);
            }
            if content.formats.contains_key(MIME_TEXT_HTML) {
                supported.push(atoms.text_html);
            }
            if content.formats.contains_key(MIME_IMAGE_PNG) {
                supported.push(atoms.image_png);
            }
            fulfilled = conn
                .change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    AtomEnum::ATOM,
                    &supported,
                )
                .is_ok();
        } else if req.target == atoms.timestamp {
            fulfilled = conn
                .change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[req.time],
                )
                .is_ok();
        } else if req.target == atoms.utf8_string
            || req.target == atoms.text_plain
            || req.target == atoms.text_plain_utf8
            || req.target == atoms.string
        {
            if let Some(text) = content.primary_text() {
                fulfilled = conn
                    .change_property8(
                        PropMode::REPLACE,
                        req.requestor,
                        property,
                        req.target,
                        text.as_bytes(),
                    )
                    .is_ok();
            }
        } else if req.target == atoms.text_html {
            if let Some(html) = content.formats.get(MIME_TEXT_HTML) {
                fulfilled = conn
                    .change_property8(PropMode::REPLACE, req.requestor, property, req.target, html)
                    .is_ok();
            }
        } else if req.target == atoms.image_png {
            if let Some(png) = content.formats.get(MIME_IMAGE_PNG) {
                fulfilled = conn
                    .change_property8(PropMode::REPLACE, req.requestor, property, req.target, png)
                    .is_ok();
            }
        }
    }

    let notify = SelectionNotifyEvent {
        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: if fulfilled { property } else { x11rb::NONE },
    };
    let _ = conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify);
    let _ = conn.flush();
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
