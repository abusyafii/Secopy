// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use secopy_core::ClipboardContent;
use tokio::sync::mpsc;

use crate::error::Result;

/// Event emitted when the OS clipboard changes.
#[derive(Debug, Clone)]
pub struct ClipboardEvent {
    pub content: ClipboardContent,
}

/// Recent item entry displayed in the system tray context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuEntry {
    pub id: i64,
    pub label: String,
    pub is_protected: bool,
}

/// User actions originating from the system tray icon/menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    ToggleWindow,
    OpenPreferences,
    ToggleVault,
    ToggleMonitoring,
    SelectRecentItem(i64),
    Quit,
}

/// Events originating from system-wide global shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutEvent {
    ToggleWindow,
}

/// Core abstraction implemented by OS-specific clipboard engines.
pub trait ClipboardEngine: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn set_content(&self, content: &ClipboardContent) -> Result<()>;
    fn get_current(&self) -> Result<Option<ClipboardContent>>;
}

/// Thread-safe handle to the active clipboard backend, with built-in self-copy suppression.
#[derive(Clone)]
pub struct ClipboardHandle {
    engine: Arc<dyn ClipboardEngine>,
    last_written_hash: Arc<Mutex<Option<String>>>,
}

impl ClipboardHandle {
    #[must_use]
    pub fn new(
        engine: Arc<dyn ClipboardEngine>,
        last_written_hash: Arc<Mutex<Option<String>>>,
    ) -> Self {
        Self {
            engine,
            last_written_hash,
        }
    }

    #[must_use]
    pub fn backend_name(&self) -> &'static str {
        self.engine.backend_name()
    }

    pub fn set_content(&self, content: &ClipboardContent) -> Result<()> {
        let hash = content.compute_hash();
        if let Ok(mut guard) = self.last_written_hash.lock() {
            *guard = Some(hash);
        }
        self.engine.set_content(content)
    }

    pub fn get_current(&self) -> Result<Option<ClipboardContent>> {
        self.engine.get_current()
    }
}

/// Handle used to push updated UI state (monitoring status, vault status, recent items) to the system tray.
pub trait TrayController: Send + Sync {
    fn update_state(
        &self,
        monitoring_enabled: bool,
        has_vault: bool,
        vault_unlocked: bool,
        recent_items: Vec<TrayMenuEntry>,
    );
}

#[derive(Clone)]
pub struct TrayHandle {
    inner: Arc<dyn TrayController>,
}

impl TrayHandle {
    #[must_use]
    pub fn new(inner: Arc<dyn TrayController>) -> Self {
        Self { inner }
    }

    pub fn update_state(
        &self,
        monitoring_enabled: bool,
        has_vault: bool,
        vault_unlocked: bool,
        recent_items: Vec<TrayMenuEntry>,
    ) {
        self.inner
            .update_state(monitoring_enabled, has_vault, vault_unlocked, recent_items);
    }
}

pub struct NoopTray;

impl TrayController for NoopTray {
    fn update_state(
        &self,
        _monitoring_enabled: bool,
        _has_vault: bool,
        _vault_unlocked: bool,
        _recent_items: Vec<TrayMenuEntry>,
    ) {
    }
}

pub struct NoopClipboard;

impl ClipboardEngine for NoopClipboard {
    fn backend_name(&self) -> &'static str {
        "noop"
    }

    fn set_content(&self, _content: &ClipboardContent) -> Result<()> {
        Ok(())
    }

    fn get_current(&self) -> Result<Option<ClipboardContent>> {
        Ok(None)
    }
}

/// Aggregates initialized platform handles and event receivers.
pub struct PlatformServices {
    pub clipboard: ClipboardHandle,
    pub clipboard_rx: mpsc::UnboundedReceiver<ClipboardEvent>,
    pub tray: TrayHandle,
    pub tray_rx: mpsc::UnboundedReceiver<TrayEvent>,
    pub shortcut_rx: mpsc::UnboundedReceiver<ShortcutEvent>,
}
