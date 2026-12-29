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
            fuzzy_match_score(&preview_lc, tok).is_some()
                || note_lc
                    .as_deref()
                    .is_some_and(|n| fuzzy_match_score(n, tok).is_some())
                || item
                    .tags
                    .iter()
                    .any(|t| fuzzy_match_score(&t.to_lowercase(), tok).is_some())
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
                || full_text_lc
                    .as_deref()
                    .is_some_and(|t| fuzzy_match_score(t, tok).is_some())
                || item
                    .formats
                    .keys()
                    .any(|mime| mime.to_lowercase().contains(tok))
        })
    }
}

/// Computes a fuzzy match score for lowercase `needle` inside `haystack` (case-insensitive).
/// Exact substring matches receive the highest priority, followed by compact word-boundary
/// subsequences (e.g. `"dply"` matching `"deploy"` or `"gthb"` matching `"github.com"`).
#[must_use]
pub fn fuzzy_match_score(haystack: &str, needle: &str) -> Option<i32> {
    let needle_lc = needle.to_lowercase();
    if needle_lc.is_empty() {
        return Some(0);
    }

    let hay_lc = haystack.to_lowercase();
    if let Some(pos) = hay_lc.find(&needle_lc) {
        let mut score = 200;
        if pos == 0 {
            score += 80;
        } else if hay_lc[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_alphanumeric())
        {
            score += 40;
        }
        // Prefer shorter, tighter matches.
        let penalty = i32::try_from(pos.min(120)).unwrap_or(120) / 2;
        return Some(score - penalty);
    }

    let hay_chars: Vec<char> = hay_lc.chars().collect();
    let needle_chars: Vec<char> = needle_lc.chars().collect();
    if needle_chars.len() > hay_chars.len() {
        return None;
    }

    let mut h_idx = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;
    let mut score = 40i32;

    for &nc in &needle_chars {
        let mut found = None;
        while h_idx < hay_chars.len() {
            if hay_chars[h_idx] == nc {
                found = Some(h_idx);
                h_idx += 1;
                break;
            }
            h_idx += 1;
        }
        let pos = found?;
        if first_match.is_none() {
            first_match = Some(pos);
        }
        if let Some(prev) = prev_match {
            if pos == prev + 1 {
                score += 18;
            } else {
                let gap = i32::try_from((pos - prev - 1).min(20)).unwrap_or(20);
                score -= gap;
            }
        }
        if pos == 0 || !hay_chars[pos - 1].is_alphanumeric() {
            score += 14;
        }
        prev_match = Some(pos);
    }

    // Reject overly sparse accidental subsequence matches across very long strings.
    let span = prev_match
        .unwrap_or(0)
        .saturating_sub(first_match.unwrap_or(0))
        + 1;
    let max_allowed_span = needle_chars.len().saturating_mul(6).max(16);
    if span > max_allowed_span {
        return None;
    }

    Some(score.max(1))
}

/// Computes a per-character highlight mask for `text` matching all whitespace-separated tokens in `query`.
/// Exact substring matches highlight the full contiguous match; fuzzy fallback highlights matched
/// subsequence characters.
#[must_use]
pub fn highlight_char_mask(text: &str, query: &str) -> Vec<bool> {
    let chars: Vec<char> = text.chars().collect();
    let mut mask = vec![false; chars.len()];
    let tokens: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if tokens.is_empty() || chars.is_empty() {
        return mask;
    }

    let lower_chars: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    for tok in &tokens {
        let needle: Vec<char> = tok.chars().collect();
        if needle.is_empty() || needle.len() > lower_chars.len() {
            continue;
        }

        // Prefer contiguous substring highlighting for every occurrence.
        let mut matched_contiguous = false;
        let mut i = 0usize;
        while i + needle.len() <= lower_chars.len() {
            if lower_chars[i..i + needle.len()] == needle[..] {
                matched_contiguous = true;
                for flag in &mut mask[i..i + needle.len()] {
                    *flag = true;
                }
                i += needle.len();
            } else {
                i += 1;
            }
        }

        // Fall back to highlighting the best compact fuzzy subsequence if not contiguous.
        if !matched_contiguous {
            let mut positions = Vec::with_capacity(needle.len());
            let mut h_idx = 0usize;
            for &nc in &needle {
                while h_idx < lower_chars.len() && lower_chars[h_idx] != nc {
                    h_idx += 1;
                }
                if h_idx < lower_chars.len() {
                    positions.push(h_idx);
                    h_idx += 1;
                } else {
                    positions.clear();
                    break;
                }
            }
            if positions.len() == needle.len() {
                let span = positions[positions.len() - 1] - positions[0] + 1;
                let max_allowed = needle.len().saturating_mul(6).max(16);
                if span <= max_allowed {
                    for pos in positions {
                        mask[pos] = true;
                    }
                }
            }
        }
    }

    mask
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

    #[test]
    fn fuzzy_matches_abbreviations_and_computes_highlight_mask() {
        let item = sample_item("deploy production cluster on github");
        assert!(ItemFilter::new("dply gthb").matches(&item));
        assert!(
            fuzzy_match_score("github.com", "github").unwrap()
                > fuzzy_match_score("github.com", "gthb").unwrap()
        );

        let mask = highlight_char_mask("GitHub", "gh");
        assert_eq!(mask, vec![true, false, false, true, false, false]);

        let exact_mask = highlight_char_mask("Hello Secopy", "secopy");
        assert!(exact_mask[6..].iter().all(|&b| b));
        assert!(exact_mask[..6].iter().all(|&b| !b));
    }
}
