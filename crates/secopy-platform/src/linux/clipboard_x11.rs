// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use secopy_core::{ClipboardContent, MIME_IMAGE_PNG, MIME_TEXT_PLAIN};
use tokio::sync::mpsc;
use tracing::{debug, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::{self, ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode,
    SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::COPY_DEPTH_FROM_PARENT;

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardEngine, ClipboardEvent};

struct X11Atoms {
    clipboard: Atom,
    targets: Atom,
    utf8_string: Atom,
    text_plain: Atom,
    text_plain_utf8: Atom,
    image_png: Atom,
    property: Atom,
    wake: Atom,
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
            utf8_string: intern(b"UTF8_STRING")?,
            text_plain: intern(b"text/plain")?,
            text_plain_utf8: intern(b"text/plain;charset=utf-8")?,
            image_png: intern(b"image/png")?,
            property: intern(b"SECOPY_SELECTION")?,
            wake: intern(b"SECOPY_WAKE")?,
        })
    }
}

pub struct X11ClipboardEngine {
    write_tx: std::sync::mpsc::Sender<ClipboardContent>,
    helper_window: Window,
    wake_atom: Atom,
}

impl ClipboardEngine for X11ClipboardEngine {
    fn backend_name(&self) -> &'static str {
        "x11-xfixes"
    }

    fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        self.write_tx
            .send(content.clone())
            .map_err(|e| PlatformError::ClipboardOperation(e.to_string()))?;

        // Wake the blocking `wait_for_event()` loop immediately via a lightweight ClientMessage.
        if let Ok((wake_conn, _)) = RustConnection::connect(None) {
            let msg = ClientMessageEvent::new(32, self.helper_window, self.wake_atom, [0u32; 5]);
            let _ = wake_conn.send_event(false, self.helper_window, EventMask::NO_EVENT, msg);
            let _ = wake_conn.flush();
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
    let (conn, screen_num) = RustConnection::connect(None)
        .map_err(|e| PlatformError::ClipboardUnavailable(format!("X11 connect failed: {e}")))?;

    xfixes::query_version(&conn, 5, 0)
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?
        .reply()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let atoms = X11Atoms::intern(&conn)?;
    let window = create_helper_window(&conn, screen_num)?;

    conn.xfixes_select_selection_input(
        window,
        atoms.clipboard,
        SelectionEventMask::SET_SELECTION_OWNER,
    )
    .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;
    conn.flush()
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    let (write_tx, write_rx) = std::sync::mpsc::channel::<ClipboardContent>();
    let wake_atom = atoms.wake;

    thread::Builder::new()
        .name("secopy-x11-clipboard".to_string())
        .spawn(move || {
            let mut owned_content: Option<ClipboardContent> = None;
            let mut last_seen_hash: Option<String> = None;

            // Block in the kernel until an actual XFixes, Selection, or ClientMessage wake event arrives.
            loop {
                match conn.wait_for_event() {
                    Ok(Event::ClientMessage(ev)) if ev.type_ == atoms.wake => {
                        while let Ok(new_content) = write_rx.try_recv() {
                            owned_content = Some(new_content);
                            if let Err(err) = conn.set_selection_owner(
                                window,
                                atoms.clipboard,
                                x11rb::CURRENT_TIME,
                            ) {
                                warn!(error = %err, "failed to claim X11 CLIPBOARD ownership");
                            }
                            let _ = conn.flush();
                        }
                    }
                    Ok(Event::XfixesSelectionNotify(ev)) => {
                        if ev.owner == window || ev.owner == x11rb::NONE {
                            continue;
                        }
                        if let Some(content) = read_x11_clipboard(&conn, window, &atoms) {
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
                    Ok(Event::SelectionRequest(req)) => {
                        handle_selection_request(&conn, &atoms, req, owned_content.as_ref());
                    }
                    Ok(Event::SelectionClear(_)) => {
                        owned_content = None;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "X11 clipboard event loop terminated");
                        return;
                    }
                }
            }
        })
        .map_err(|e| PlatformError::ClipboardUnavailable(e.to_string()))?;

    Ok(Arc::new(X11ClipboardEngine {
        write_tx,
        helper_window: window,
        wake_atom,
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
        0,
        &x11rb::protocol::xproto::CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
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
            let mut supported = vec![atoms.targets];
            if content.primary_text().is_some() {
                supported.extend([atoms.utf8_string, atoms.text_plain, atoms.text_plain_utf8]);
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
        } else if req.target == atoms.utf8_string
            || req.target == atoms.text_plain
            || req.target == atoms.text_plain_utf8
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
