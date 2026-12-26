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

/// Generates a clean 24x24 ARGB32 clipboard badge icon in memory (zero external icon dependency).
fn build_tray_icon(monitoring_enabled: bool) -> Icon {
    const SIZE: i32 = 24;
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    let (r, g, b) = if monitoring_enabled {
        (0x10u8, 0xB9u8, 0x81u8) // emerald accent when active
    } else {
        (0x64u8, 0x74u8, 0x8Bu8) // muted slate when paused
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            let in_border = (2..22).contains(&x) && (3..22).contains(&y);
            let in_inner = (5..19).contains(&x) && (7..19).contains(&y);
            let in_clip = (8..16).contains(&x) && (1..6).contains(&y);
            let in_lines = (7..17).contains(&x) && (y == 10 || y == 13 || (y == 16 && x < 14));

            let pixel = if in_clip {
                [0xFF, 0xE2, 0xE8, 0xF0]
            } else if in_lines {
                [0xFF, 0x0F, 0x17, 0x2A]
            } else if in_inner {
                [0xFF, 0xF8, 0xFA, 0xFC]
            } else if in_border {
                [0xFF, r, g, b]
            } else {
                [0x00, 0x00, 0x00, 0x00]
            };
            data.extend_from_slice(&pixel);
        }
    }

    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}
