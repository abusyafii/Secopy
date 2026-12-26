// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use iced::futures::stream;
use iced::Subscription;
use secopy_core::ClipboardContent;
use secopy_ipc::IpcCommand;
use secopy_platform::{PlatformServices, ShortcutEvent, TrayEvent};
use tokio::sync::mpsc;

/// Unified background event delivered into the Iced UI update loop.
#[derive(Debug, Clone)]
pub enum AppEvent {
    ClipboardChanged(ClipboardContent),
    Tray(TrayEvent),
    Shortcut(ShortcutEvent),
    Ipc(IpcCommand),
}

/// Shared holder allowing Iced's subscription builder to take ownership of the receiver once.
#[derive(Clone)]
pub struct EventBridge {
    rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<AppEvent>>>>,
}

impl EventBridge {
    #[must_use]
    pub fn spawn(
        mut services: PlatformServices,
        mut ipc_rx: mpsc::UnboundedReceiver<IpcCommand>,
        runtime: &tokio::runtime::Handle,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();

        let tx_clip = tx.clone();
        runtime.spawn(async move {
            while let Some(ev) = services.clipboard_rx.recv().await {
                if tx_clip
                    .send(AppEvent::ClipboardChanged(ev.content))
                    .is_err()
                {
                    break;
                }
            }
        });

        let tx_tray = tx.clone();
        runtime.spawn(async move {
            while let Some(ev) = services.tray_rx.recv().await {
                if tx_tray.send(AppEvent::Tray(ev)).is_err() {
                    break;
                }
            }
        });

        let tx_short = tx.clone();
        runtime.spawn(async move {
            while let Some(ev) = services.shortcut_rx.recv().await {
                if tx_short.send(AppEvent::Shortcut(ev)).is_err() {
                    break;
                }
            }
        });

        runtime.spawn(async move {
            while let Some(cmd) = ipc_rx.recv().await {
                if tx.send(AppEvent::Ipc(cmd)).is_err() {
                    break;
                }
            }
        });

        Self {
            rx: Arc::new(Mutex::new(Some(rx))),
        }
    }

    pub fn subscription(&self) -> Subscription<AppEvent> {
        let rx_holder = Arc::clone(&self.rx);
        Subscription::run_with_id(
            "secopy-background-events",
            stream::unfold(rx_holder, |holder| async move {
                let mut taken = holder.lock().ok().and_then(|mut g| g.take());
                if let Some(ref mut rx) = taken {
                    let event = rx.recv().await;
                    if let Ok(mut g) = holder.lock() {
                        *g = taken;
                    }
                    event.map(|ev| (ev, holder))
                } else {
                    std::future::pending().await
                }
            }),
        )
    }
}
