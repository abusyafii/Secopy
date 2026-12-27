// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use secopy_core::{
    ClipboardContent, ClipboardGuard, MIME_IMAGE_JPEG, MIME_IMAGE_PNG, MIME_IMAGE_WEBP,
    MIME_TEXT_PLAIN,
};
use tracing::debug;

use crate::{Result, Storage, StorageError};

/// Summary returned after synchronizing a tab with a local directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncSummary {
    pub exported: usize,
    pub imported: usize,
}

/// Performs safe, idempotent bidirectional synchronization between a non-encrypted tab
/// and its configured `sync_dir`:
/// - Never syncs encrypted tabs or sensitive/expiring items to disk in plaintext.
/// - Scans existing files on disk first so already-present content (under any filename)
///   is never duplicated during export.
/// - Exports missing non-sensitive text/image items as `secopy-<hash12>.(txt|png|jpg|webp)`.
/// - Imports supported text/image files from `sync_dir` respecting `ClipboardGuard` limits.
pub fn sync_tab_with_folder(
    storage: &Storage,
    tab_id: i64,
    guard: &ClipboardGuard,
) -> Result<SyncSummary> {
    let tab = storage
        .list_tabs()?
        .into_iter()
        .find(|t| t.id == tab_id)
        .ok_or(StorageError::TabNotFound(tab_id))?;

    if tab.is_encrypted {
        return Err(StorageError::CannotSyncEncryptedTab);
    }

    let sync_dir_str = tab
        .sync_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or(StorageError::SyncDirNotConfigured(tab_id))?;
    let sync_dir = Path::new(sync_dir_str);
    fs::create_dir_all(sync_dir)?;

    let mut summary = SyncSummary::default();

    // 1. Scan supported files currently in sync_dir and compute their content hashes.
    let mut disk_entries: Vec<(String, ClipboardContent, std::path::PathBuf)> = Vec::new();
    let mut disk_hashes: HashSet<String> = HashSet::new();

    for entry in fs::read_dir(sync_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
        else {
            continue;
        };
        let Some(mime) = mime_for_extension(&ext) else {
            continue;
        };
        let bytes = match fs::read(&path) {
            Ok(b) if !b.is_empty() => b,
            _ => continue,
        };

        let mut formats = BTreeMap::new();
        formats.insert(mime.to_string(), bytes);
        let Some(sanitized) = guard.sanitize(ClipboardContent::new(formats)) else {
            continue;
        };

        let hash = sanitized.compute_hash();
        disk_hashes.insert(hash.clone());
        disk_entries.push((hash, sanitized, path));
    }

    // 2. Snapshot existing items and previously deleted tombstones in the tab.
    let existing_items = storage.list_items(tab_id, tab.max_items.max(500))?;
    let mut known_db_hashes: HashSet<String> = existing_items
        .iter()
        .map(|item| item.content_hash.clone())
        .collect();
    let tombstones = storage.list_sync_tombstones(tab_id)?;

    // 3. Export non-sensitive, non-expiring items whose content hash is not yet on disk.
    for item in &existing_items {
        if item.is_sensitive || item.expires_at.is_some() || item.is_encrypted {
            continue;
        }
        if disk_hashes.contains(&item.content_hash) {
            continue;
        }
        let hash_prefix: String = item.content_hash.chars().take(12).collect();
        if let Some((mime, bytes)) = item.primary_image() {
            let ext = match mime {
                MIME_IMAGE_JPEG => "jpg",
                MIME_IMAGE_WEBP => "webp",
                _ => "png",
            };
            let path = sync_dir.join(format!("secopy-{hash_prefix}.{ext}"));
            if !path.exists() {
                fs::write(&path, bytes)?;
                disk_hashes.insert(item.content_hash.clone());
                summary.exported += 1;
            }
        } else if let Some(text) = item.primary_text() {
            let path = sync_dir.join(format!("secopy-{hash_prefix}.txt"));
            if !path.exists() {
                fs::write(&path, text.as_bytes())?;
                disk_hashes.insert(item.content_hash.clone());
                summary.exported += 1;
            }
        }
    }

    // 4. Import files from sync_dir into the tab if their BLAKE3 hash is neither present
    //    nor tombstoned (explicitly deleted/cleared by the user).
    for (hash, sanitized, path) in disk_entries {
        if known_db_hashes.contains(&hash) || tombstones.contains(&hash) {
            continue;
        }
        storage.insert_or_bump(tab_id, &sanitized)?;
        known_db_hashes.insert(hash);
        summary.imported += 1;
        debug!(path = %path.display(), tab_id, "imported file from sync_dir");
    }

    Ok(summary)
}

/// Removes Secopy-exported files (`secopy-<hash12>.(txt|png|jpg|webp)`) for deleted/cleared
/// items so they do not linger on disk or re-import during subsequent folder syncs.
/// User-authored files with custom filenames are intentionally left untouched on disk
/// (and prevented from re-importing via `sync_tombstones`).
pub(crate) fn remove_exported_files(sync_dir: &str, content_hashes: &[String]) {
    let dir = Path::new(sync_dir);
    for hash in content_hashes {
        let hash_prefix: String = hash.chars().take(12).collect();
        for ext in ["txt", "png", "jpg", "webp"] {
            let path = dir.join(format!("secopy-{hash_prefix}.{ext}"));
            if path.is_file() {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext {
        "txt" | "md" | "json" | "toml" | "yaml" | "yml" | "csv" | "rs" | "py" | "js" | "ts" => {
            Some(MIME_TEXT_PLAIN)
        }
        "png" => Some(MIME_IMAGE_PNG),
        "jpg" | "jpeg" => Some(MIME_IMAGE_JPEG),
        "webp" => Some(MIME_IMAGE_WEBP),
        _ => None,
    }
}
