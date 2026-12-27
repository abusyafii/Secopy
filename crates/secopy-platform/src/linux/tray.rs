// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Arc;

use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray, TrayMethods};
use secopy_core::{APP_ID, APP_NAME};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::traits::{NoopTray, TrayController, TrayEvent, TrayHandle, TrayMenuEntry};

struct SecopyTray {
    tx: mpsc::UnboundedSender<TrayEvent>,
    monitoring_enabled: bool,
    recent_items: Vec<TrayMenuEntry>,
}

impl Tray for SecopyTray {
    fn id(&self) -> String {
        APP_ID.to_string()
    }

    fn title(&self) -> String {
        APP_NAME.to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![build_tray_icon(self.monitoring_enabled)]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayEvent::ToggleWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem {
                label: "Show / Hide Secopy".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.monitoring_enabled {
                    "Pause Monitoring".to_string()
                } else {
                    "Resume Monitoring".to_string()
                },
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleMonitoring);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
        ];

        if self.recent_items.is_empty() {
            items.push(
                StandardItem {
                    label: "(Clipboard history empty)".to_string(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            for entry in &self.recent_items {
                let id = entry.id;
                items.push(
                    StandardItem {
                        label: entry.label.clone(),
                        activate: Box::new(move |tray: &mut Self| {
                            let _ = tray.tx.send(TrayEvent::SelectRecentItem(id));
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit Secopy".to_string(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

struct KsniTrayController {
    handle: ksni::Handle<SecopyTray>,
    runtime: tokio::runtime::Handle,
}

impl TrayController for KsniTrayController {
    fn update_state(&self, monitoring_enabled: bool, recent_items: Vec<TrayMenuEntry>) {
        let handle = self.handle.clone();
        self.runtime.spawn(async move {
            handle
                .update(move |tray| {
                    tray.monitoring_enabled = monitoring_enabled;
                    tray.recent_items = recent_items;
                })
                .await;
        });
    }
}

pub async fn spawn_tray(tx: mpsc::UnboundedSender<TrayEvent>) -> TrayHandle {
    let tray = SecopyTray {
        tx,
        monitoring_enabled: true,
        recent_items: Vec::new(),
    };

    match tray.spawn().await {
        Ok(handle) => {
            info!("StatusNotifierItem system tray initialized");
            TrayHandle::new(Arc::new(KsniTrayController {
                handle,
                runtime: tokio::runtime::Handle::current(),
            }))
        }
        Err(err) => {
            warn!(error = %err, "system tray unavailable; running without tray icon");
            TrayHandle::new(Arc::new(NoopTray))
        }
    }
}

const TRAY_ICON_SIZE: i32 = 24;
const TRAY_ICON_RGBA: &[u8] = include_bytes!("../../../../assets/icons/secopy-24.rgba");

/// Builds the 24x24 ARGB32 tray icon from the embedded Secopy Layered "S" artwork.
/// Desaturates smoothly when clipboard monitoring is paused.
fn build_tray_icon(monitoring_enabled: bool) -> Icon {
    let mut data = Vec::with_capacity(TRAY_ICON_RGBA.len());

    for rgba in TRAY_ICON_RGBA.chunks_exact(4) {
        let (r, g, b, a) = (rgba[0], rgba[1], rgba[2], rgba[3]);
        if monitoring_enabled {
            data.extend_from_slice(&[a, r, g, b]);
        } else {
            // Desaturate and slightly dim when monitoring is paused.
            let gray = ((u16::from(r) * 77 + u16::from(g) * 150 + u16::from(b) * 29) >> 8) as u8;
            let muted = gray / 2 + 28;
            data.extend_from_slice(&[a, muted, muted, muted]);
        }
    }

    Icon {
        width: TRAY_ICON_SIZE,
        height: TRAY_ICON_SIZE,
        data,
    }
}
