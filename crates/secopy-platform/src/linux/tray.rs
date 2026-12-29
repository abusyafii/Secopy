// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Arc;

use ksni::menu::{StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};
use secopy_core::{APP_ID, APP_NAME};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::traits::{NoopTray, TrayController, TrayEvent, TrayHandle, TrayMenuEntry};

const ICON_SECOPY: &[u8] = include_bytes!("../../../../assets/icons/tray/secopy-16.png");
const ICON_CLIPBOARD: &[u8] = include_bytes!("../../../../assets/icons/tray/clipboard-16.png");
const ICON_LOCK: &[u8] = include_bytes!("../../../../assets/icons/tray/lock-16.png");
const ICON_UNLOCK: &[u8] = include_bytes!("../../../../assets/icons/tray/unlock-16.png");
const ICON_CAPTURE_ON: &[u8] = include_bytes!("../../../../assets/icons/tray/capture-on-16.png");
const ICON_CAPTURE_OFF: &[u8] = include_bytes!("../../../../assets/icons/tray/capture-off-16.png");
const ICON_SETTINGS: &[u8] = include_bytes!("../../../../assets/icons/tray/settings-16.png");
const ICON_POWER: &[u8] = include_bytes!("../../../../assets/icons/tray/power-16.png");
const ICON_RECENT: &[u8] = include_bytes!("../../../../assets/icons/tray/recent-16.png");

struct SecopyTray {
    tx: mpsc::UnboundedSender<TrayEvent>,
    monitoring_enabled: bool,
    has_vault: bool,
    vault_unlocked: bool,
    recent_items: Vec<TrayMenuEntry>,
}

impl Tray for SecopyTray {
    fn id(&self) -> String {
        APP_ID.to_string()
    }

    fn title(&self) -> String {
        APP_NAME.to_string()
    }

    fn tool_tip(&self) -> ToolTip {
        let vault_note = if self.vault_unlocked {
            "Vault Open"
        } else if self.has_vault {
            "Vault Locked"
        } else {
            "Vault Off"
        };
        let capture_note = if self.monitoring_enabled {
            "Capture Active"
        } else {
            "Capture Paused"
        };
        ToolTip {
            title: APP_NAME.to_string(),
            description: format!("{capture_note} · {vault_note}"),
            ..Default::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![build_tray_icon(self.monitoring_enabled)]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayEvent::ToggleWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::with_capacity(9);

        // 1. Brand-first primary controls: Quick Search, Dashboard & 1-click Vault toggle.
        items.push(
            StandardItem {
                label: "Quick Search".to_string(),
                icon_data: ICON_RECENT.to_vec(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleQuickSearch);
                }),
                ..Default::default()
            }
            .into(),
        );

        items.push(
            StandardItem {
                label: "Dashboard".to_string(),
                icon_data: ICON_SECOPY.to_vec(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleWindow);
                }),
                ..Default::default()
            }
            .into(),
        );

        let (vault_label, vault_icon) = if self.vault_unlocked {
            ("Lock Vault", ICON_UNLOCK)
        } else if self.has_vault {
            ("Unlock Vault", ICON_LOCK)
        } else {
            ("Setup Vault", ICON_LOCK)
        };
        items.push(
            StandardItem {
                label: vault_label.to_string(),
                icon_data: vault_icon.to_vec(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleVault);
                }),
                ..Default::default()
            }
            .into(),
        );

        items.push(MenuItem::Separator);

        // 2. Live Capture & Latest / History section.
        if let Some(latest) = self.recent_items.first() {
            let id = latest.id;
            let preview = if latest.is_protected {
                "••••••••".to_string()
            } else {
                elide_middle(&latest.label, 28)
            };
            items.push(
                StandardItem {
                    label: format!("Latest · {preview}"),
                    icon_data: if latest.is_protected {
                        ICON_LOCK.to_vec()
                    } else {
                        ICON_CLIPBOARD.to_vec()
                    },
                    activate: Box::new(move |tray: &mut Self| {
                        let _ = tray.tx.send(TrayEvent::SelectRecentItem(id));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        } else {
            items.push(
                StandardItem {
                    label: "Latest · empty".to_string(),
                    icon_data: ICON_CLIPBOARD.to_vec(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        }

        if self.recent_items.len() > 1 {
            let submenu_items: Vec<MenuItem<Self>> = self
                .recent_items
                .iter()
                .skip(1)
                .take(5)
                .map(|entry| {
                    let id = entry.id;
                    let text = if entry.is_protected {
                        "••••••••  (Protected)".to_string()
                    } else {
                        elide_middle(&entry.label, 34)
                    };
                    StandardItem {
                        label: text,
                        icon_data: if entry.is_protected {
                            ICON_LOCK.to_vec()
                        } else {
                            ICON_CLIPBOARD.to_vec()
                        },
                        activate: Box::new(move |tray: &mut Self| {
                            let _ = tray.tx.send(TrayEvent::SelectRecentItem(id));
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();

            items.push(
                SubMenu {
                    label: format!("History ({})", submenu_items.len()),
                    icon_data: ICON_RECENT.to_vec(),
                    submenu: submenu_items,
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(
            StandardItem {
                label: if self.monitoring_enabled {
                    "Capture · Active".to_string()
                } else {
                    "Capture · Paused".to_string()
                },
                icon_data: if self.monitoring_enabled {
                    ICON_CAPTURE_ON.to_vec()
                } else {
                    ICON_CAPTURE_OFF.to_vec()
                },
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::ToggleMonitoring);
                }),
                ..Default::default()
            }
            .into(),
        );

        items.push(MenuItem::Separator);

        // 3. Settings & Quit.
        items.push(
            StandardItem {
                label: "Settings".to_string(),
                icon_data: ICON_SETTINGS.to_vec(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.tx.send(TrayEvent::OpenPreferences);
                }),
                ..Default::default()
            }
            .into(),
        );

        items.push(
            StandardItem {
                label: "Quit".to_string(),
                icon_data: ICON_POWER.to_vec(),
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
    fn update_state(
        &self,
        monitoring_enabled: bool,
        has_vault: bool,
        vault_unlocked: bool,
        recent_items: Vec<TrayMenuEntry>,
    ) {
        let handle = self.handle.clone();
        self.runtime.spawn(async move {
            handle
                .update(move |tray| {
                    tray.monitoring_enabled = monitoring_enabled;
                    tray.has_vault = has_vault;
                    tray.vault_unlocked = vault_unlocked;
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
        has_vault: false,
        vault_unlocked: false,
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

/// Middle-elides long strings cleanly (e.g. `git@github.com:…i/Secopy.git`).
fn elide_middle(input: &str, max_chars: usize) -> String {
    let single = input.replace('\n', " ");
    let trimmed = single.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return trimmed.to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 2 + keep % 2;
    let tail = keep / 2;
    let mut out = String::with_capacity(max_chars + 3);
    for &c in &chars[..head] {
        out.push(c);
    }
    out.push('…');
    for &c in &chars[chars.len() - tail..] {
        out.push(c);
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elides_long_strings_in_middle() {
        let s = "git@github.com:abusyafii/Secopy.git";
        let elided = elide_middle(s, 26);
        assert!(elided.starts_with("git@github.co"));
        assert!(elided.contains('…'));
        assert!(elided.ends_with("i/Secopy.git"));
        assert_eq!(elided.chars().count(), 26);
    }
}
