// SPDX-License-Identifier: GPL-3.0-or-later

use std::env;
use std::thread;

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::traits::ShortcutEvent;

const TOGGLE_SHORTCUT_ID: &str = "toggle-secopy";

pub fn spawn_global_shortcut(preferred_trigger: &str, tx: mpsc::UnboundedSender<ShortcutEvent>) {
    let has_wayland = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());

    if has_wayland {
        let trigger = preferred_trigger.to_string();
        let portal_tx = tx.clone();
        tokio::spawn(async move {
            if let Err(err) = run_portal_shortcut(&trigger, portal_tx).await {
                warn!(error = %err, "XDG Desktop Portal GlobalShortcuts unavailable");
            }
        });
    } else if has_x11 {
        spawn_x11_shortcut(tx);
    }
}

async fn run_portal_shortcut(
    preferred_trigger: &str,
    tx: mpsc::UnboundedSender<ShortcutEvent>,
) -> std::result::Result<(), ashpd::Error> {
    use futures_util_compat::StreamNext;

    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session().await?;

    let shortcut = NewShortcut::new(TOGGLE_SHORTCUT_ID, "Show or hide Secopy")
        .preferred_trigger(Some(preferred_trigger));

    let _ = portal.bind_shortcuts(&session, &[shortcut], None).await?;
    info!(
        trigger = preferred_trigger,
        "registered XDG Portal global shortcut"
    );

    let mut activated = portal.receive_activated().await?;
    while let Some(event) = activated.next_item().await {
        if event.shortcut_id() == TOGGLE_SHORTCUT_ID
            && tx.send(ShortcutEvent::ToggleWindow).is_err()
        {
            break;
        }
    }
    Ok(())
}

/// Minimal stream adapter using `std::future::poll_fn` so we don't need an extra `futures` dependency.
mod futures_util_compat {
    use std::future::poll_fn;
    use std::pin::Pin;

    pub trait StreamNext<T> {
        async fn next_item(&mut self) -> Option<T>;
    }

    impl<S, T> StreamNext<T> for S
    where
        S: ashpd::zbus::export::futures_core::Stream<Item = T> + Unpin,
    {
        async fn next_item(&mut self) -> Option<T> {
            poll_fn(|cx| Pin::new(&mut *self).poll_next(cx)).await
        }
    }
}

fn spawn_x11_shortcut(tx: mpsc::UnboundedSender<ShortcutEvent>) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, ModMask};
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    let _ = thread::Builder::new()
        .name("secopy-x11-shortcut".to_string())
        .spawn(move || {
            let Ok((conn, screen_num)) = RustConnection::connect(None) else {
                warn!("X11 global shortcut unavailable: cannot connect to X server");
                return;
            };
            let root = conn.setup().roots[screen_num].root;
            // Keycode 55 is standard evdev 'V' on X11; grab Ctrl+Alt+V (with NumLock/CapsLock variants).
            let keycode_v: u8 = 55;
            let base_mods = ModMask::CONTROL | ModMask::M1;
            for extra in [
                ModMask::from(0u16),
                ModMask::M2,
                ModMask::LOCK,
                ModMask::M2 | ModMask::LOCK,
            ] {
                let _ = conn.grab_key(
                    false,
                    root,
                    base_mods | extra,
                    keycode_v,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                );
            }
            let _ = conn.flush();
            info!("registered X11 global shortcut (Ctrl+Alt+V)");

            while let Ok(event) = conn.wait_for_event() {
                if let Event::KeyPress(kp) = event {
                    if kp.detail == keycode_v && tx.send(ShortcutEvent::ToggleWindow).is_err() {
                        break;
                    }
                }
            }
        });
}
