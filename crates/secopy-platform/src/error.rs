// SPDX-License-Identifier: GPL-3.0-or-later

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("clipboard backend unavailable: {0}")]
    ClipboardUnavailable(String),

    #[error("clipboard operation failed: {0}")]
    ClipboardOperation(String),

    #[error("system tray unavailable: {0}")]
    TrayUnavailable(String),

    #[error("global shortcut registration failed: {0}")]
    ShortcutFailed(String),
}

pub type Result<T> = std::result::Result<T, PlatformError>;
