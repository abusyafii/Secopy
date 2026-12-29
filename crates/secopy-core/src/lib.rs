// SPDX-License-Identifier: GPL-3.0-or-later

pub mod config;
pub mod error;
pub mod filter;
pub mod guard;
pub mod model;
pub mod shortcut;

pub const APP_NAME: &str = "Secopy";
pub const APP_ID: &str = "io.github.abusyafii.secopy";
pub const DEFAULT_TAB_NAME: &str = "Clipboard";
pub const OWNER_MARKER_MIME: &str = "application/x-secopy-owner";
pub const MIME_TEXT_PLAIN: &str = "text/plain";
pub const MIME_TEXT_PLAIN_UTF8: &str = "text/plain;charset=utf-8";
pub const MIME_TEXT_HTML: &str = "text/html";
pub const MIME_IMAGE_PNG: &str = "image/png";
pub const MIME_IMAGE_JPEG: &str = "image/jpeg";
pub const MIME_IMAGE_WEBP: &str = "image/webp";

pub use config::{AppConfig, AppPaths, ThemeMode};
pub use error::{CoreError, Result};
pub use filter::ItemFilter;
pub use guard::{ClipboardGuard, MimeLimitRule};
pub use model::{ClipboardContent, ClipboardItem, ContentKind, Tab};
pub use shortcut::{HotkeySpec, DEFAULT_QUICK_SEARCH_SHORTCUT};
