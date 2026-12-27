// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::futures::stream;
use iced::Subscription;
use secopy_core::ClipboardContent;
use secopy_ipc::IpcRequest;
use secopy_platform::{PlatformServices, ShortcutEvent, TrayEvent};
use secopy_storage::Storage;
use tokio::sync::mpsc;

const HOUSEKEEPING_INTERVAL: Duration = Duration::from_secs(15);
const SYNC_EVERY_N_TICKS: u64 = 2; // every 30s (only when a tab has sync_dir)

/// Cloneable wrapper around a single-use `IpcRequest` so it can flow through Iced `Message`.
#[derive(Debug, Clone)]
pub struct SharedIpcRequest(Arc<Mutex<Option<IpcRequest>>>);

impl SharedIpcRequest {
    #[must_use]
    pub fn new(req: IpcRequest) -> Self {
        Self(Arc::new(Mutex::new(Some(req))))
    }

    #[must_use]
    pub fn take(&self) -> Option<IpcRequest> {
        self.0.lock().ok().and_then(|mut g| g.take())
    }
}

/// Unified background event delivered into the Iced UI update loop.
#[derive(Debug, Clone)]
pub enum AppEvent {
    ClipboardChanged(ClipboardContent),
    Tray(TrayEvent),
    Shortcut(ShortcutEvent),
    Ipc(SharedIpcRequest),
    HousekeepingTick {
        purged_expired: usize,
        run_sync: bool,
    },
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
        mut ipc_rx: mpsc::UnboundedReceiver<IpcRequest>,
        storage: Storage,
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

        let tx_ipc = tx.clone();
        runtime.spawn(async move {
            while let Some(req) = ipc_rx.recv().await {
                if tx_ipc
                    .send(AppEvent::Ipc(SharedIpcRequest::new(req)))
                    .is_err()
                {
                    break;
                }
            }
        });

        // Smart background housekeeping: runs expiration checks off the GUI thread and
        // ONLY wakes Iced's UI loop when expired items were purged, the vault is unlocked,
        // or a tab actually has folder sync configured (0 spurious repaints while idle).
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(HOUSEKEEPING_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip immediate t=0 tick (boot already purged expired items).
            interval.tick().await;

            let mut tick_count: u64 = 0;
            loop {
                interval.tick().await;
                tick_count = tick_count.wrapping_add(1);

                let purged_expired = storage.purge_expired_items().unwrap_or(0);
                let run_sync = tick_count % SYNC_EVERY_N_TICKS == 0
                    && storage.has_any_sync_dir().unwrap_or(false);
                let vault_unlocked = storage.is_vault_unlocked();

                if (purged_expired > 0 || run_sync || vault_unlocked)
                    && tx
                        .send(AppEvent::HousekeepingTick {
                            purged_expired,
                            run_sync,
                        })
                        .is_err()
                {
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
