// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    MIME_IMAGE_JPEG, MIME_IMAGE_PNG, MIME_IMAGE_WEBP, MIME_TEXT_HTML, MIME_TEXT_PLAIN,
    MIME_TEXT_PLAIN_UTF8, OWNER_MARKER_MIME,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    Text,
    Html,
    Image,
    Other,
}

impl ContentKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
            Self::Image => "image",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Html => "HTML",
            Self::Image => "IMG",
            Self::Other => "DATA",
        }
    }

    #[must_use]
    pub fn from_db_str(s: &str) -> Self {
        match s {
            "text" => Self::Text,
            "html" => Self::Html,
            "image" => Self::Image,
            _ => Self::Other,
        }
    }
}

/// Raw clipboard payload across one or more MIME types.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardContent {
    pub formats: BTreeMap<String, Vec<u8>>,
}

impl ClipboardContent {
    #[must_use]
    pub fn new(formats: BTreeMap<String, Vec<u8>>) -> Self {
        Self { formats }
    }

    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        let mut formats = BTreeMap::new();
        formats.insert(MIME_TEXT_PLAIN.to_string(), text.into().into_bytes());
        Self { formats }
    }

    #[must_use]
    pub fn from_png(bytes: Vec<u8>) -> Self {
        let mut formats = BTreeMap::new();
        formats.insert(MIME_IMAGE_PNG.to_string(), bytes);
        Self { formats }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    #[must_use]
    pub fn has_owner_marker(&self) -> bool {
        self.formats.contains_key(OWNER_MARKER_MIME)
    }

    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.formats.values().map(Vec::len).sum()
    }

    #[must_use]
    pub fn primary_text(&self) -> Option<String> {
        let bytes = self
            .formats
            .get(MIME_TEXT_PLAIN_UTF8)
            .or_else(|| self.formats.get(MIME_TEXT_PLAIN))
            .or_else(|| {
                self.formats
                    .iter()
                    .find(|(mime, _)| mime.starts_with("text/plain"))
                    .map(|(_, data)| data)
            })?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    #[must_use]
    pub fn primary_html(&self) -> Option<String> {
        let bytes = self.formats.get(MIME_TEXT_HTML)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    #[must_use]
    pub fn primary_image(&self) -> Option<(&str, &[u8])> {
        for preferred in [MIME_IMAGE_PNG, MIME_IMAGE_JPEG, MIME_IMAGE_WEBP] {
            if let Some(bytes) = self.formats.get(preferred) {
                return Some((preferred, bytes.as_slice()));
            }
        }
        self.formats
            .iter()
            .find(|(mime, _)| mime.starts_with("image/"))
            .map(|(mime, data)| (mime.as_str(), data.as_slice()))
    }

    #[must_use]
    pub fn content_kind(&self) -> ContentKind {
        if self.primary_image().is_some() {
            ContentKind::Image
        } else if self.formats.contains_key(MIME_TEXT_HTML) && self.primary_text().is_none() {
            ContentKind::Html
        } else if self.primary_text().is_some() {
            ContentKind::Text
        } else {
            ContentKind::Other
        }
    }

    #[must_use]
    pub fn preview_text(&self, max_chars: usize) -> String {
        if let Some(text) = self.primary_text() {
            return truncate_preview(&text, max_chars);
        }
        if let Some((mime, bytes)) = self.primary_image() {
            return format!("[Image {mime} • {}]", format_byte_size(bytes.len()));
        }
        if let Some(html) = self.primary_html() {
            return truncate_preview(&html, max_chars);
        }
        let mimes: Vec<&str> = self.formats.keys().map(String::as_str).collect();
        format!(
            "[Binary: {} • {}]",
            mimes.join(", "),
            format_byte_size(self.total_bytes())
        )
    }

    /// Computes a deterministic BLAKE3 hash across all non-marker MIME formats.
    #[must_use]
    pub fn compute_hash(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        for (mime, bytes) in &self.formats {
            if mime == OWNER_MARKER_MIME {
                continue;
            }
            hasher.update(&(mime.len() as u64).to_le_bytes());
            hasher.update(mime.as_bytes());
            hasher.update(&(bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        }
        hasher.finalize().to_hex().to_string()
    }
}

/// Persisted clipboard entry belonging to a tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: i64,
    pub tab_id: i64,
    pub position: i64,
    pub content_hash: String,
    pub kind: ContentKind,
    pub preview_text: String,
    pub byte_size: usize,
    pub formats: BTreeMap<String, Vec<u8>>,
    pub is_pinned: bool,
    pub tags: Vec<String>,
    pub note: Option<String>,
    pub is_sensitive: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub is_encrypted: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ClipboardItem {
    #[must_use]
    pub fn as_content(&self) -> ClipboardContent {
        ClipboardContent::new(self.formats.clone())
    }

    #[must_use]
    pub fn primary_text(&self) -> Option<String> {
        self.as_content().primary_text()
    }

    #[must_use]
    pub fn primary_image(&self) -> Option<(&str, &[u8])> {
        for preferred in [MIME_IMAGE_PNG, MIME_IMAGE_JPEG, MIME_IMAGE_WEBP] {
            if let Some(bytes) = self.formats.get(preferred) {
                return Some((preferred, bytes.as_slice()));
            }
        }
        self.formats
            .iter()
            .find(|(mime, _)| mime.starts_with("image/"))
            .map(|(mime, data)| (mime.as_str(), data.as_slice()))
    }
}

/// Organizational tab holding a bounded history of clipboard items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: i64,
    pub name: String,
    pub position: i64,
    pub max_items: usize,
    pub is_default: bool,
    pub is_encrypted: bool,
    pub sync_dir: Option<String>,
}

#[must_use]
pub fn truncate_preview(input: &str, max_chars: usize) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    let mut out = String::new();
    let mut chars_count = 0usize;

    for (lines_count, line) in trimmed.lines().enumerate() {
        if lines_count >= 3 {
            out.push('…');
            break;
        }
        if lines_count > 0 {
            out.push('\n');
        }
        for ch in line.chars() {
            if chars_count >= max_chars {
                out.push('…');
                return out;
            }
            out.push(ch);
            chars_count += 1;
        }
    }

    out
}

#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_byte_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MiB", b / MB)
    } else if b >= KB {
        format!("{:.1} KiB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_ignores_owner_marker() {
        let mut a = ClipboardContent::from_text("hello secopy");
        let b = ClipboardContent::from_text("hello secopy");
        a.formats
            .insert(OWNER_MARKER_MIME.to_string(), b"1".to_vec());

        assert_eq!(a.compute_hash(), b.compute_hash());
    }

    #[test]
    fn detects_content_kinds() {
        assert_eq!(
            ClipboardContent::from_text("abc").content_kind(),
            ContentKind::Text
        );
        assert_eq!(
            ClipboardContent::from_png(vec![137, 80, 78, 71]).content_kind(),
            ContentKind::Image
        );
    }

    #[test]
    fn preview_truncates_long_multiline_text() {
        let long = "line1\nline2\nline3\nline4";
        let preview = truncate_preview(long, 100);
        assert!(preview.contains("line1"));
        assert!(preview.contains("line3"));
        assert!(!preview.contains("line4"));
        assert!(preview.ends_with('…'));
    }
}
