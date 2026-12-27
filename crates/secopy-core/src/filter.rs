// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{ClipboardItem, ContentKind};

/// Filter criteria for searching clipboard items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemFilter {
    pub query: String,
    pub kind: Option<ContentKind>,
    pub only_pinned: bool,
    pub tag: Option<String>,
}

impl ItemFilter {
    #[must_use]
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            kind: None,
            only_pinned: false,
            tag: None,
        }
    }

    #[must_use]
    pub fn with_kind(mut self, kind: Option<ContentKind>) -> Self {
        self.kind = kind;
        self
    }

    #[must_use]
    pub fn with_pinned_only(mut self, only_pinned: bool) -> Self {
        self.only_pinned = only_pinned;
        self
    }

    #[must_use]
    pub fn with_tag(mut self, tag: Option<String>) -> Self {
        self.tag = tag;
        self
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
            && self.kind.is_none()
            && !self.only_pinned
            && self.tag.is_none()
    }

    /// Returns true if the item matches all whitespace-separated query tokens (case-insensitive)
    /// across preview, text, MIME types, tags, and notes, plus optional kind/pin/tag filters.
    #[must_use]
    pub fn matches(&self, item: &ClipboardItem) -> bool {
        if self.only_pinned && !item.is_pinned {
            return false;
        }
        if let Some(required_kind) = self.kind {
            if item.kind != required_kind {
                return false;
            }
        }
        if let Some(required_tag) = &self.tag {
            if !item
                .tags
                .iter()
                .any(|t| t.eq_ignore_ascii_case(required_tag))
            {
                return false;
            }
        }

        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            return true;
        }

        let tokens: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();

        // Fast path: check lightweight metadata fields first before touching full payloads.
        let preview_lc = item.preview_text.to_lowercase();
        let note_lc = item.note.as_deref().map(str::to_lowercase);
        let badge_lc = item.kind.badge_label().to_lowercase();

        let matches_metadata = |tok: &str| {
            preview_lc.contains(tok)
                || note_lc.as_deref().is_some_and(|n| n.contains(tok))
                || item.tags.iter().any(|t| t.to_lowercase().contains(tok))
                || badge_lc.contains(tok)
        };

        if tokens.iter().all(|tok| matches_metadata(tok)) {
            return true;
        }

        if item.formats.is_empty() {
            return false;
        }

        let full_text_lc = item.primary_text().map(|s| s.to_lowercase());
        tokens.iter().all(|tok| {
            matches_metadata(tok)
                || full_text_lc.as_deref().is_some_and(|t| t.contains(tok))
                || item
                    .formats
                    .keys()
                    .any(|mime| mime.to_lowercase().contains(tok))
        })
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
            is_pinned: true,
            tags: vec!["work".to_string(), "rust".to_string()],
            note: Some("important snippet".to_string()),
            is_sensitive: false,
            expires_at: None,
            is_encrypted: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn matches_multi_token_case_insensitive_tags_notes_and_pin() {
        let item = sample_item("Rust Clipboard Manager Secopy");
        assert!(ItemFilter::new("secopy rust").matches(&item));
        assert!(ItemFilter::new("important snippet").matches(&item));
        assert!(!ItemFilter::new("secopy python").matches(&item));
        assert!(ItemFilter::new("rust")
            .with_kind(Some(ContentKind::Text))
            .with_pinned_only(true)
            .with_tag(Some("WORK".to_string()))
            .matches(&item));
        assert!(!ItemFilter::new("")
            .with_tag(Some("personal".to_string()))
            .matches(&item));
    }
}
