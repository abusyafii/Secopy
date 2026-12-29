// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::Utc;
use secopy_core::ClipboardContent;
use secopy_crypto::{EncryptedBlob, VaultEnvelope, VaultSession};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StorageError};
use crate::Storage;

const BACKUP_VERSION: u32 = 1;
const BACKUP_AAD: &[u8] = b"secopy-backup-v1";

/// Summary returned after exporting or importing a Secopy backup archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    pub tabs: usize,
    pub items: usize,
    pub encrypted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupPayload {
    version: u32,
    exported_at: String,
    tabs: Vec<BackupTab>,
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupTab {
    name: String,
    is_encrypted: bool,
    items: Vec<BackupItem>,
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupItem {
    is_pinned: bool,
    tags: Vec<String>,
    note: Option<String>,
    formats_b64: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "format", rename_all = "snake_case")]
enum BackupFile {
    Plain {
        payload: BackupPayload,
    },
    Encrypted {
        envelope: VaultEnvelope,
        nonce_b64: String,
        ciphertext_b64: String,
    },
}

/// Exports clipboard history tabs and items (excluding sensitive/expiring items and locked vault
/// tabs) to `path`. If a non-empty `passphrase` is provided, the archive is encrypted with
/// AES-256-GCM + Argon2id.
pub fn export_backup(
    storage: &Storage,
    path: &Path,
    passphrase: Option<&str>,
) -> Result<BackupSummary> {
    let vault_unlocked = storage.is_vault_unlocked();
    let tabs = storage.list_tabs()?;

    let mut exported_tabs = Vec::new();
    let mut total_items = 0usize;

    for tab in tabs {
        if tab.is_encrypted && !vault_unlocked {
            continue;
        }
        let items = storage.list_items(tab.id, tab.max_items.max(1000))?;
        let mut backup_items = Vec::new();

        for item in items {
            // Never export sensitive or ephemeral items.
            if item.is_sensitive || item.expires_at.is_some() || item.formats.is_empty() {
                continue;
            }
            let formats_b64: BTreeMap<String, String> = item
                .formats
                .iter()
                .map(|(mime, bytes)| (mime.clone(), BASE64.encode(bytes)))
                .collect();
            backup_items.push(BackupItem {
                is_pinned: item.is_pinned,
                tags: item.tags,
                note: item.note,
                formats_b64,
            });
            total_items += 1;
        }

        exported_tabs.push(BackupTab {
            name: tab.name,
            is_encrypted: tab.is_encrypted,
            items: backup_items,
        });
    }

    let tab_count = exported_tabs.len();
    let payload = BackupPayload {
        version: BACKUP_VERSION,
        exported_at: Utc::now().to_rfc3339(),
        tabs: exported_tabs,
    };

    let clean_pass = passphrase.map(str::trim).filter(|p| !p.is_empty());
    let (file_obj, encrypted) = if let Some(pass) = clean_pass {
        let plaintext = serde_json::to_vec(&payload)?;
        let (envelope, session) = VaultSession::initialize(pass)?;
        let blob = session.encrypt(&plaintext, BACKUP_AAD)?;
        (
            BackupFile::Encrypted {
                envelope,
                nonce_b64: BASE64.encode(blob.nonce),
                ciphertext_b64: BASE64.encode(&blob.ciphertext),
            },
            true,
        )
    } else {
        (BackupFile::Plain { payload }, false)
    };

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = serde_json::to_string_pretty(&file_obj)?;
    let tmp = path.with_extension("secopy-backup.tmp");
    fs::write(&tmp, serialized)?;
    fs::rename(&tmp, path)?;

    Ok(BackupSummary {
        tabs: tab_count,
        items: total_items,
        encrypted,
    })
}

/// Imports a plain or passphrase-encrypted Secopy backup file into `storage`, creating missing
/// tabs and deduplicating items idempotently.
pub fn import_backup(
    storage: &Storage,
    path: &Path,
    passphrase: Option<&str>,
    default_max_items: usize,
) -> Result<BackupSummary> {
    let raw = fs::read_to_string(path)?;
    let file_obj: BackupFile = serde_json::from_str(&raw)?;

    let (payload, encrypted) = match file_obj {
        BackupFile::Plain { payload } => (payload, false),
        BackupFile::Encrypted {
            envelope,
            nonce_b64,
            ciphertext_b64,
        } => {
            let pass = passphrase
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .ok_or(StorageError::VaultLocked)?;
            let session = VaultSession::unlock(&envelope, pass)?;
            let nonce_vec = BASE64.decode(nonce_b64).map_err(|e| {
                StorageError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })?;
            let nonce: [u8; 12] = nonce_vec.try_into().map_err(|_| {
                StorageError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid backup nonce length",
                ))
            })?;
            let ciphertext = BASE64.decode(ciphertext_b64).map_err(|e| {
                StorageError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })?;
            let plaintext = session.decrypt(&EncryptedBlob { nonce, ciphertext }, BACKUP_AAD)?;
            let decoded: BackupPayload = serde_json::from_slice(&plaintext)?;
            (decoded, true)
        }
    };

    let vault_unlocked = storage.is_vault_unlocked();
    let mut imported_tabs = 0usize;
    let mut imported_items = 0usize;

    for btab in payload.tabs {
        if btab.is_encrypted && !vault_unlocked {
            continue;
        }
        let tab = if let Some(existing) = storage.find_tab_by_name(&btab.name)? {
            existing
        } else {
            storage.create_tab_with_options(&btab.name, default_max_items, btab.is_encrypted)?
        };
        imported_tabs += 1;

        // Insert in reverse order so the original top item stays at the top.
        for bitem in btab.items.into_iter().rev() {
            let mut formats = BTreeMap::new();
            for (mime, b64) in bitem.formats_b64 {
                if let Ok(bytes) = BASE64.decode(b64) {
                    if !bytes.is_empty() {
                        formats.insert(mime, bytes);
                    }
                }
            }
            if formats.is_empty() {
                continue;
            }
            let content = ClipboardContent::new(formats);
            let inserted = storage.insert_or_bump(tab.id, &content)?;
            if bitem.is_pinned {
                let _ = storage.set_pinned(inserted.id, true);
            }
            if let Some(note) = bitem.note.as_deref() {
                let _ = storage.set_note(inserted.id, Some(note));
            }
            for tag in &bitem.tags {
                let _ = storage.add_tag(inserted.id, tag);
            }
            imported_items += 1;
        }
    }

    Ok(BackupSummary {
        tabs: imported_tabs,
        items: imported_items,
        encrypted,
    })
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn plain_and_encrypted_backup_roundtrip_preserves_tabs_pins_tags_and_notes() {
        let dir = tempdir().unwrap();
        let src = Storage::open_in_memory(&dir.path().join("src_blobs"), 50).unwrap();
        let def_tab = src.default_tab().unwrap();
        let work_tab = src.create_tab("Work", 50).unwrap();

        let item = src
            .insert_or_bump(work_tab.id, &ClipboardContent::from_text("deploy command"))
            .unwrap();
        src.set_pinned(item.id, true).unwrap();
        src.add_tag(item.id, "ops").unwrap();
        src.set_note(item.id, Some("production")).unwrap();
        src.insert_or_bump(def_tab.id, &ClipboardContent::from_text("hello world"))
            .unwrap();

        // 1. Plain backup roundtrip
        let plain_file = dir.path().join("backup-plain.json");
        let exp = export_backup(&src, &plain_file, None).unwrap();
        assert_eq!(exp.tabs, 2);
        assert_eq!(exp.items, 2);
        assert!(!exp.encrypted);

        let dst1 = Storage::open_in_memory(&dir.path().join("dst1_blobs"), 50).unwrap();
        let imp1 = import_backup(&dst1, &plain_file, None, 50).unwrap();
        assert_eq!(imp1.tabs, 2);
        assert_eq!(imp1.items, 2);
        let dst_work = dst1.find_tab_by_name("Work").unwrap().unwrap();
        let dst_items = dst1.list_items(dst_work.id, 10).unwrap();
        assert_eq!(dst_items.len(), 1);
        assert!(dst_items[0].is_pinned);
        assert_eq!(dst_items[0].tags, vec!["ops"]);
        assert_eq!(dst_items[0].note.as_deref(), Some("production"));

        // 2. Encrypted backup roundtrip
        let enc_file = dir.path().join("backup-enc.json");
        let exp_enc = export_backup(&src, &enc_file, Some("backup-secret-123")).unwrap();
        assert!(exp_enc.encrypted);

        let dst2 = Storage::open_in_memory(&dir.path().join("dst2_blobs"), 50).unwrap();
        assert!(import_backup(&dst2, &enc_file, None, 50).is_err());
        assert!(import_backup(&dst2, &enc_file, Some("wrong-pass"), 50).is_err());
        let imp2 = import_backup(&dst2, &enc_file, Some("backup-secret-123"), 50).unwrap();
        assert!(imp2.encrypted);
        assert_eq!(imp2.items, 2);
    }
}
