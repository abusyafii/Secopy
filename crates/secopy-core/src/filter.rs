// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{ClipboardItem, ContentKind};

/// Filter criteria for searching clipboard items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemFilter {
    pub query: String,
    pub kind: Option<ContentKind>,
}

impl ItemFilter {
    #[must_use]
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            kind: None,
        }
    }

    #[must_use]
    pub fn with_kind(mut self, kind: Option<ContentKind>) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty() && self.kind.is_none()
    }

    /// Returns true if the item matches all whitespace-separated query tokens (case-insensitive)
    /// and the optional `ContentKind` filter.
    #[must_use]
    pub fn matches(&self, item: &ClipboardItem) -> bool {
        if let Some(required_kind) = self.kind {
            if item.kind != required_kind {
                return false;
            }
        }

        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            return true;
        }

        let mut haystack = item.preview_text.to_lowercase();
        if let Some(full_text) = item.primary_text() {
            haystack.push(' ');
            haystack.push_str(&full_text.to_lowercase());
        }
        for mime in item.formats.keys() {
            haystack.push(' ');
            haystack.push_str(&mime.to_lowercase());
        }

        trimmed
            .split_whitespace()
            .all(|token| haystack.contains(&token.to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::ClipboardContent;

    fn sample_item(text: &str) -> ClipboardItem {
        let content = ClipboardContent::from_text(text);
        ClipboardItem {
            id: 1,
            tab_id: 1,
            position: 0,
            content_hash: content.compute_hash(),
            kind: content.content_kind(),
            preview_text: content.preview_text(200),
            byte_size: content.total_bytes(),
            formats: content.formats,
            is_sensitive: false,
            expires_at: None,
            is_encrypted: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn matches_multi_token_case_insensitive() {
        let item = sample_item("Rust Clipboard Manager Secopy");
        assert!(ItemFilter::new("secopy rust").matches(&item));
        assert!(!ItemFilter::new("secopy python").matches(&item));
        assert!(ItemFilter::new("rust")
            .with_kind(Some(ContentKind::Text))
            .matches(&item));
        assert!(!ItemFilter::new("rust")
            .with_kind(Some(ContentKind::Image))
            .matches(&item));
    }
}
