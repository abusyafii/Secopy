// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ClipboardContent, OWNER_MARKER_MIME};

/// Standard cross-desktop MIME types emitted by password managers (`KeePassXC`, Bitwarden,
/// 1Password, KDE Klipper, macOS `NSPasteboard`) to signal that clipboard data should not be recorded.
pub const PASSWORD_MANAGER_HINT_MIMES: &[&str] = &[
    "x-kde-passwordManagerHint",
    "application/x-password",
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

/// Per-MIME size limit rule (prefix match, e.g. `"image/"` or `"*"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MimeLimitRule {
    pub mime_prefix: String,
    /// Maximum allowed bytes (`0` drops the format entirely).
    pub max_bytes: usize,
}

impl MimeLimitRule {
    #[must_use]
    pub fn new(mime_prefix: impl Into<String>, max_bytes: usize) -> Self {
        Self {
            mime_prefix: mime_prefix.into(),
            max_bytes,
        }
    }

    #[must_use]
    pub fn matches(&self, mime: &str) -> bool {
        self.mime_prefix == "*" || mime.starts_with(&self.mime_prefix)
    }
}

/// Sanitizes and enforces OOM size limits on incoming clipboard payloads.
#[derive(Debug, Clone)]
pub struct ClipboardGuard {
    pub rules: Vec<MimeLimitRule>,
    pub default_max_bytes: usize,
    pub ignore_whitespace_only: bool,
    pub ignore_password_manager_hints: bool,
}

impl Default for ClipboardGuard {
    fn default() -> Self {
        Self {
            rules: vec![
                MimeLimitRule::new("image/", 50 * 1024 * 1024),
                MimeLimitRule::new("text/", 10 * 1024 * 1024),
            ],
            default_max_bytes: 20 * 1024 * 1024,
            ignore_whitespace_only: true,
            ignore_password_manager_hints: true,
        }
    }
}

impl ClipboardGuard {
    #[must_use]
    pub fn limit_for(&self, mime: &str) -> usize {
        self.rules
            .iter()
            .find(|rule| rule.matches(mime))
            .map_or(self.default_max_bytes, |rule| rule.max_bytes)
    }

    /// Filters formats by MIME size rules and drops empty, concealed, or self-owned entries.
    #[must_use]
    pub fn sanitize(&self, content: ClipboardContent) -> Option<ClipboardContent> {
        if content.has_owner_marker() {
            return None;
        }
        if self.ignore_password_manager_hints && has_password_manager_hint(&content) {
            return None;
        }

        let mut kept = BTreeMap::new();
        for (mime, bytes) in content.formats {
            if mime == OWNER_MARKER_MIME || bytes.is_empty() {
                continue;
            }
            let limit = self.limit_for(&mime);
            if limit == 0 || bytes.len() > limit {
                continue;
            }
            kept.insert(mime, bytes);
        }

        let sanitized = ClipboardContent::new(kept);
        if sanitized.is_empty() {
            return None;
        }

        if self.ignore_whitespace_only && sanitized.primary_image().is_none() {
            if let Some(text) = sanitized.primary_text() {
                if text.trim().is_empty() && sanitized.formats.len() == 1 {
                    return None;
                }
            }
        }

        Some(sanitized)
    }
}

fn has_password_manager_hint(content: &ClipboardContent) -> bool {
    for (mime, bytes) in &content.formats {
        if PASSWORD_MANAGER_HINT_MIMES
            .iter()
            .any(|hint| mime.eq_ignore_ascii_case(hint))
        {
            if mime.eq_ignore_ascii_case("x-kde-passwordManagerHint") {
                let val = String::from_utf8_lossy(bytes);
                let trimmed = val.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("secret") {
                    return true;
                }
            } else {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIME_IMAGE_PNG, MIME_TEXT_HTML, MIME_TEXT_PLAIN};

    #[test]
    fn drops_oversized_and_disabled_formats() {
        let guard = ClipboardGuard {
            rules: vec![
                MimeLimitRule::new(MIME_TEXT_HTML, 0),
                MimeLimitRule::new("text/", 8),
            ],
            default_max_bytes: 16,
            ignore_whitespace_only: true,
            ignore_password_manager_hints: true,
        };

        let mut formats = BTreeMap::new();
        formats.insert(MIME_TEXT_HTML.to_string(), b"<b>hi</b>".to_vec());
        formats.insert(MIME_TEXT_PLAIN.to_string(), b"hello".to_vec());
        formats.insert(MIME_IMAGE_PNG.to_string(), vec![1u8; 32]);

        let out = guard.sanitize(ClipboardContent::new(formats)).unwrap();
        assert_eq!(out.formats.len(), 1);
        assert!(out.formats.contains_key(MIME_TEXT_PLAIN));
    }

    #[test]
    fn drops_whitespace_only_and_owner_marked_payloads() {
        let guard = ClipboardGuard::default();
        assert!(guard
            .sanitize(ClipboardContent::from_text("   \n\t  "))
            .is_none());

        let mut owned = ClipboardContent::from_text("secret");
        owned
            .formats
            .insert(OWNER_MARKER_MIME.to_string(), b"secopy".to_vec());
        assert!(guard.sanitize(owned).is_none());

        let mut pw_hint = ClipboardContent::from_text("hunter2");
        pw_hint
            .formats
            .insert("x-kde-passwordManagerHint".to_string(), b"secret".to_vec());
        assert!(guard.sanitize(pw_hint).is_none());
    }
}
