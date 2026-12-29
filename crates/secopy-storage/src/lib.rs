// SPDX-License-Identifier: GPL-3.0-or-later

pub mod backup;
pub mod blob;
pub mod error;
pub mod sync;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use secopy_core::{
    fuzzy_match_score, ClipboardContent, ClipboardItem, ContentKind, ItemFilter, Tab,
    DEFAULT_TAB_NAME, MIME_TEXT_PLAIN,
};
use secopy_crypto::{EncryptedBlob, VaultEnvelope, VaultSession};
use tracing::warn;

pub use crate::backup::{export_backup, import_backup, BackupSummary};
use crate::blob::BlobStore;
pub use crate::error::{Result, StorageError};
pub use crate::sync::{sync_tab_with_folder, SyncSummary};

const PREVIEW_MAX_CHARS: usize = 240;
const ENCRYPTED_PLACEHOLDER: &str = "[Locked — unlock vault to view]";

const TABLES_SQL: &str = r"
CREATE TABLE IF NOT EXISTS tabs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    name         TEXT NOT NULL UNIQUE,
    position     INTEGER NOT NULL,
    max_items    INTEGER NOT NULL DEFAULT 500,
    is_default   INTEGER NOT NULL DEFAULT 0,
    is_encrypted INTEGER NOT NULL DEFAULT 0,
    sync_dir     TEXT
);

CREATE TABLE IF NOT EXISTS items (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    tab_id       INTEGER NOT NULL REFERENCES tabs(id) ON DELETE CASCADE,
    position     INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    kind         TEXT NOT NULL,
    preview_text TEXT NOT NULL,
    byte_size    INTEGER NOT NULL,
    is_pinned    INTEGER NOT NULL DEFAULT 0,
    note         TEXT,
    is_sensitive INTEGER NOT NULL DEFAULT 0,
    expires_at   TEXT,
    is_encrypted INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS item_formats (
    item_id     INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    mime_type   TEXT NOT NULL,
    inline_data BLOB,
    blob_hash   TEXT,
    enc_nonce   BLOB,
    PRIMARY KEY (item_id, mime_type)
);

CREATE TABLE IF NOT EXISTS item_tags (
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    tag     TEXT NOT NULL,
    PRIMARY KEY (item_id, tag)
);

CREATE TABLE IF NOT EXISTS vault_meta (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    envelope_json TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_tombstones (
    tab_id       INTEGER NOT NULL REFERENCES tabs(id) ON DELETE CASCADE,
    content_hash TEXT NOT NULL,
    deleted_at   TEXT NOT NULL,
    PRIMARY KEY (tab_id, content_hash)
);
";

const INDEXES_SQL: &str = r"
CREATE INDEX IF NOT EXISTS idx_items_tab_pos ON items(tab_id, is_pinned DESC, position ASC);
CREATE INDEX IF NOT EXISTS idx_items_tab_hash ON items(tab_id, content_hash);
CREATE INDEX IF NOT EXISTS idx_items_expires ON items(expires_at);
CREATE INDEX IF NOT EXISTS idx_formats_blob_hash ON item_formats(blob_hash);
CREATE INDEX IF NOT EXISTS idx_item_tags_tag ON item_tags(tag);
";

/// Search match returned by [`Storage::search_items`], pairing a lightweight item summary
/// with its owning tab name and an optional context snippet when a query matched outside
/// the stored 240-character `preview_text`.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub item: ClipboardItem,
    pub tab_name: String,
    pub match_snippet: Option<String>,
}

/// Thread-safe handle to Secopy's `SQLite` database, blob store, and in-memory unlocked vault session.
#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
    blobs: BlobStore,
    vault: Arc<Mutex<Option<VaultSession>>>,
}

impl Storage {
    pub fn open(db_path: &Path, blobs_dir: &Path, default_max_items: usize) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let blobs = BlobStore::new(blobs_dir)?;
        Self::init(conn, blobs, default_max_items)
    }

    pub fn open_in_memory(blobs_dir: &Path, default_max_items: usize) -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let blobs = BlobStore::new(blobs_dir)?;
        Self::init(conn, blobs, default_max_items)
    }

    fn init(conn: Connection, blobs: BlobStore, default_max_items: usize) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(TABLES_SQL)?;
        migrate_legacy_columns(&conn)?;
        conn.execute_batch(INDEXES_SQL)?;

        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
            blobs,
            vault: Arc::new(Mutex::new(None)),
        };
        storage.ensure_default_tab(default_max_items)?;
        Ok(storage)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    fn current_vault_session(&self) -> Result<Option<VaultSession>> {
        let guard = self.vault.lock().map_err(|_| StorageError::LockPoisoned)?;
        Ok(guard.clone())
    }

    fn ensure_default_tab(&self, default_max_items: usize) -> Result<()> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM tabs", [], |row| row.get(0))?;
        if count == 0 {
            conn.execute(
                "INSERT INTO tabs (name, position, max_items, is_default, is_encrypted, sync_dir)
                 VALUES (?1, 0, ?2, 1, 0, NULL)",
                params![DEFAULT_TAB_NAME, default_max_items as i64],
            )?;
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Vault / Envelope Encryption API
    // -------------------------------------------------------------------------

    pub fn has_vault(&self) -> Result<bool> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM vault_meta", [], |r| r.get(0))?;
        Ok(count > 0)
    }

    #[must_use]
    pub fn is_vault_unlocked(&self) -> bool {
        self.vault.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn load_vault_envelope(&self) -> Result<Option<VaultEnvelope>> {
        let conn = self.lock()?;
        let json: Option<String> = conn
            .query_row(
                "SELECT envelope_json FROM vault_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match json {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    pub fn save_vault_envelope(&self, envelope: &VaultEnvelope) -> Result<()> {
        let conn = self.lock()?;
        let json = serde_json::to_string(envelope)?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO vault_meta (id, envelope_json, updated_at)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET envelope_json = excluded.envelope_json, updated_at = excluded.updated_at",
            params![json, now],
        )?;
        Ok(())
    }

    pub fn initialize_vault(&self, passphrase: &str) -> Result<()> {
        let (envelope, session) = VaultSession::initialize(passphrase)?;
        self.save_vault_envelope(&envelope)?;
        let mut guard = self.vault.lock().map_err(|_| StorageError::LockPoisoned)?;
        *guard = Some(session);
        Ok(())
    }

    pub fn unlock_vault(&self, passphrase: &str) -> Result<()> {
        let envelope = self
            .load_vault_envelope()?
            .ok_or(StorageError::VaultNotInitialized)?;
        let session = VaultSession::unlock(&envelope, passphrase)?;
        let mut guard = self.vault.lock().map_err(|_| StorageError::LockPoisoned)?;
        *guard = Some(session);
        Ok(())
    }

    /// Locks the vault and drops the in-memory `VaultSession` (automatically zeroizing the DEK).
    pub fn lock_vault(&self) {
        if let Ok(mut guard) = self.vault.lock() {
            *guard = None;
        }
    }

    pub fn change_vault_passphrase(&self, new_passphrase: &str) -> Result<()> {
        let session = self
            .current_vault_session()?
            .ok_or(StorageError::VaultLocked)?;
        let new_envelope = session.rewrap(new_passphrase)?;
        self.save_vault_envelope(&new_envelope)
    }

    // -------------------------------------------------------------------------
    // Tabs API
    // -------------------------------------------------------------------------

    pub fn list_tabs(&self) -> Result<Vec<Tab>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, position, max_items, is_default, is_encrypted, sync_dir
             FROM tabs
             ORDER BY position ASC, id ASC",
        )?;
        let tabs = stmt
            .query_map([], |row| {
                Ok(Tab {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    position: row.get(2)?,
                    max_items: row.get::<_, i64>(3)? as usize,
                    is_default: row.get::<_, i64>(4)? != 0,
                    is_encrypted: row.get::<_, i64>(5)? != 0,
                    sync_dir: row.get(6)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(tabs)
    }

    pub fn default_tab(&self) -> Result<Tab> {
        let tabs = self.list_tabs()?;
        tabs.iter()
            .find(|t| t.is_default)
            .or_else(|| tabs.first())
            .cloned()
            .ok_or(StorageError::TabNotFound(0))
    }

    pub fn find_tab_by_name(&self, name: &str) -> Result<Option<Tab>> {
        let tabs = self.list_tabs()?;
        Ok(tabs
            .into_iter()
            .find(|t| t.name.eq_ignore_ascii_case(name.trim())))
    }

    pub fn create_tab(&self, name: &str, max_items: usize) -> Result<Tab> {
        self.create_tab_with_options(name, max_items, false)
    }

    pub fn create_tab_with_options(
        &self,
        name: &str,
        max_items: usize,
        is_encrypted: bool,
    ) -> Result<Tab> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidTabName(
                "tab name cannot be empty".to_string(),
            ));
        }
        if is_encrypted && !self.is_vault_unlocked() {
            return Err(StorageError::VaultLocked);
        }

        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM tabs WHERE lower(name) = lower(?1)",
                params![trimmed],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if exists {
            return Err(StorageError::DuplicateTabName(trimmed.to_string()));
        }

        let next_pos: i64 = conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM tabs",
            [],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT INTO tabs (name, position, max_items, is_default, is_encrypted, sync_dir)
             VALUES (?1, ?2, ?3, 0, ?4, NULL)",
            params![trimmed, next_pos, max_items as i64, i64::from(is_encrypted)],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Tab {
            id,
            name: trimmed.to_string(),
            position: next_pos,
            max_items,
            is_default: false,
            is_encrypted,
            sync_dir: None,
        })
    }

    pub fn rename_tab(&self, tab_id: i64, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidTabName(
                "tab name cannot be empty".to_string(),
            ));
        }
        let conn = self.lock()?;
        let updated = conn.execute(
            "UPDATE tabs SET name = ?1 WHERE id = ?2",
            params![trimmed, tab_id],
        )?;
        if updated == 0 {
            return Err(StorageError::TabNotFound(tab_id));
        }
        Ok(())
    }

    pub fn set_all_tabs_max_items(&self, max_items: usize) -> Result<()> {
        let conn = self.lock()?;
        conn.execute("UPDATE tabs SET max_items = ?1", params![max_items as i64])?;
        Ok(())
    }

    pub fn set_tab_sync_dir(&self, tab_id: i64, sync_dir: Option<&str>) -> Result<()> {
        let conn = self.lock()?;
        let is_encrypted: Option<bool> = conn
            .query_row(
                "SELECT is_encrypted FROM tabs WHERE id = ?1",
                params![tab_id],
                |r| Ok(r.get::<_, i64>(0)? != 0),
            )
            .optional()?;
        match is_encrypted {
            None => return Err(StorageError::TabNotFound(tab_id)),
            Some(true) if sync_dir.is_some_and(|s| !s.trim().is_empty()) => {
                return Err(StorageError::CannotSyncEncryptedTab);
            }
            Some(_) => {}
        }

        let cleaned = sync_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        conn.execute(
            "UPDATE tabs SET sync_dir = ?1 WHERE id = ?2",
            params![cleaned, tab_id],
        )?;
        conn.execute(
            "DELETE FROM sync_tombstones WHERE tab_id = ?1",
            params![tab_id],
        )?;
        Ok(())
    }

    pub fn delete_tab(&self, tab_id: i64) -> Result<()> {
        {
            let conn = self.lock()?;
            let is_default: Option<i64> = conn
                .query_row(
                    "SELECT is_default FROM tabs WHERE id = ?1",
                    params![tab_id],
                    |r| r.get(0),
                )
                .optional()?;
            match is_default {
                None => return Err(StorageError::TabNotFound(tab_id)),
                Some(v) if v != 0 => return Err(StorageError::CannotDeleteDefaultTab),
                Some(_) => {}
            }
            conn.execute("DELETE FROM tabs WHERE id = ?1", params![tab_id])?;
        }
        let _ = self.prune_unreferenced_blobs();
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Items API (including Pin, Tags, Notes)
    // -------------------------------------------------------------------------

    pub fn insert_or_bump(&self, tab_id: i64, content: &ClipboardContent) -> Result<ClipboardItem> {
        self.insert_or_bump_with_options(tab_id, content, false, None)
    }

    /// Inserts a clipboard payload at the top of `tab_id` (encrypting at rest if the tab is encrypted).
    /// Pinned items are protected from `max_items` eviction.
    pub fn insert_or_bump_with_options(
        &self,
        tab_id: i64,
        content: &ClipboardContent,
        is_sensitive: bool,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<ClipboardItem> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let expires_str = expires_at.map(|dt| dt.to_rfc3339());
        let content_hash = content.compute_hash();
        let kind = content.content_kind();
        let byte_size = content.total_bytes();
        let vault_session = self.current_vault_session()?;

        let (item_id, evicted) = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;

            let (max_items, tab_encrypted): (i64, bool) = tx
                .query_row(
                    "SELECT max_items, is_encrypted FROM tabs WHERE id = ?1",
                    params![tab_id],
                    |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
                )
                .optional()?
                .ok_or(StorageError::TabNotFound(tab_id))?;

            if tab_encrypted && vault_session.is_none() {
                return Err(StorageError::VaultLocked);
            }

            let preview_text = if tab_encrypted {
                ENCRYPTED_PLACEHOLDER.to_string()
            } else {
                content.preview_text(PREVIEW_MAX_CHARS)
            };

            let top_pos: i64 = tx.query_row(
                "SELECT COALESCE(MIN(position), 0) - 1 FROM items WHERE tab_id = ?1",
                params![tab_id],
                |r| r.get(0),
            )?;

            // Explicitly inserting or re-copying content lifts any previous sync tombstone.
            tx.execute(
                "DELETE FROM sync_tombstones WHERE tab_id = ?1 AND content_hash = ?2",
                params![tab_id, content_hash],
            )?;

            let existing_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM items WHERE tab_id = ?1 AND content_hash = ?2 LIMIT 1",
                    params![tab_id, content_hash],
                    |r| r.get(0),
                )
                .optional()?;

            let (id, evicted) = if let Some(id) = existing_id {
                tx.execute(
                    "UPDATE items
                     SET position = ?1, updated_at = ?2, is_sensitive = ?3, expires_at = ?4
                     WHERE id = ?5",
                    params![top_pos, now_str, i64::from(is_sensitive), expires_str, id],
                )?;
                (id, 0usize)
            } else {
                tx.execute(
                    "INSERT INTO items
                        (tab_id, position, content_hash, kind, preview_text, byte_size,
                         is_pinned, note, is_sensitive, expires_at, is_encrypted, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        tab_id,
                        top_pos,
                        content_hash,
                        kind.as_str(),
                        preview_text,
                        byte_size as i64,
                        i64::from(is_sensitive),
                        expires_str,
                        i64::from(tab_encrypted),
                        now_str,
                        now_str,
                    ],
                )?;
                let new_id = tx.last_insert_rowid();

                for (mime, bytes) in &content.formats {
                    let (payload_bytes, enc_nonce): (Vec<u8>, Option<Vec<u8>>) =
                        if let (true, Some(session)) = (tab_encrypted, &vault_session) {
                            let aad = format_aad(new_id, mime);
                            let encrypted = session.encrypt(bytes, aad.as_bytes())?;
                            (encrypted.ciphertext, Some(encrypted.nonce.to_vec()))
                        } else {
                            (bytes.clone(), None)
                        };

                    if BlobStore::should_externalize(mime, &payload_bytes) {
                        let blob_hash = self.blobs.put(&payload_bytes)?;
                        tx.execute(
                            "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash, enc_nonce)
                             VALUES (?1, ?2, NULL, ?3, ?4)",
                            params![new_id, mime, blob_hash, enc_nonce],
                        )?;
                    } else {
                        tx.execute(
                            "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash, enc_nonce)
                             VALUES (?1, ?2, ?3, NULL, ?4)",
                            params![new_id, mime, payload_bytes, enc_nonce],
                        )?;
                    }
                }

                // Enforce max_items retention limit while NEVER evicting pinned items.
                let pinned_count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM items WHERE tab_id = ?1 AND is_pinned = 1",
                    params![tab_id],
                    |r| r.get(0),
                )?;
                let unpinned_budget = (max_items - pinned_count).max(0);
                let evicted = tx.execute(
                    "DELETE FROM items
                     WHERE id IN (
                         SELECT id FROM items
                         WHERE tab_id = ?1 AND is_pinned = 0
                         ORDER BY position ASC, id DESC
                         LIMIT -1 OFFSET ?2
                     )",
                    params![tab_id, unpinned_budget],
                )?;

                (new_id, evicted)
            };

            tx.commit()?;
            (id, evicted)
        };

        if evicted > 0 {
            let _ = self.prune_unreferenced_blobs();
        }
        self.get_item(item_id)?
            .ok_or(StorageError::ItemNotFound(item_id))
    }

    pub fn list_items(&self, tab_id: i64, limit: usize) -> Result<Vec<ClipboardItem>> {
        self.list_items_inner(tab_id, limit, true)
    }

    /// Lightweight metadata-only listing that skips loading raw payloads and image blobs from disk.
    /// Use this for UI lists, tray menus, and CLI summaries; load full formats on demand via `get_item()`.
    pub fn list_item_summaries(&self, tab_id: i64, limit: usize) -> Result<Vec<ClipboardItem>> {
        self.list_items_inner(tab_id, limit, false)
    }

    /// Searches clipboard history across a single tab (`Some(tab_id)`) or all unlocked tabs (`None`),
    /// matching multi-token queries across preview text, notes, tags, tab names, content kinds, and
    /// full text/HTML payloads (including payloads longer than `PREVIEW_MAX_CHARS`).
    ///
    /// Encrypted tabs are strictly excluded at the SQL layer whenever the vault is locked.
    pub fn search_items(
        &self,
        tab_id: Option<i64>,
        filter: &ItemFilter,
        limit: usize,
    ) -> Result<Vec<SearchResult>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let now_str = Utc::now().to_rfc3339();
        let vault_session = self.current_vault_session()?;
        let tokens: Vec<String> = filter
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let has_post_filters = !tokens.is_empty() || filter.tag.is_some();

        let conn = self.lock()?;
        let mut sql = String::from(
            "SELECT i.id, i.tab_id, i.position, i.content_hash, i.kind, i.preview_text,
                    i.byte_size, i.is_pinned, i.note, i.is_sensitive, i.expires_at,
                    i.is_encrypted, i.created_at, i.updated_at, t.name
             FROM items i
             JOIN tabs t ON t.id = i.tab_id
             WHERE (i.expires_at IS NULL OR i.expires_at > ?1)",
        );
        let mut bind_vals: Vec<rusqlite::types::Value> = vec![now_str.into()];

        if let Some(tid) = tab_id {
            bind_vals.push(tid.into());
            let _ = write!(sql, " AND i.tab_id = ?{}", bind_vals.len());
        }
        if vault_session.is_none() {
            sql.push_str(" AND i.is_encrypted = 0 AND t.is_encrypted = 0");
        }
        if filter.only_pinned {
            sql.push_str(" AND i.is_pinned = 1");
        }
        if let Some(kind) = filter.kind {
            bind_vals.push(kind.as_str().to_string().into());
            let _ = write!(sql, " AND i.kind = ?{}", bind_vals.len());
        }

        if tab_id.is_some() {
            sql.push_str(" ORDER BY i.is_pinned DESC, i.position ASC, i.id DESC");
        } else {
            sql.push_str(" ORDER BY i.is_pinned DESC, i.updated_at DESC, i.id DESC");
        }

        if !has_post_filters {
            bind_vals.push((limit as i64).into());
            let _ = write!(sql, " LIMIT ?{}", bind_vals.len());
        }

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), |row| {
                Ok((
                    RawItemRow {
                        id: row.get(0)?,
                        tab_id: row.get(1)?,
                        position: row.get(2)?,
                        content_hash: row.get(3)?,
                        kind_str: row.get(4)?,
                        preview_text: row.get(5)?,
                        byte_size: row.get(6)?,
                        is_pinned: row.get::<_, i64>(7)? != 0,
                        note: row.get(8)?,
                        is_sensitive: row.get::<_, i64>(9)? != 0,
                        expires_at: row.get(10)?,
                        is_encrypted: row.get::<_, i64>(11)? != 0,
                        created_at: row.get(12)?,
                        updated_at: row.get(13)?,
                    },
                    row.get::<_, String>(14)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut tags_by_item = match tab_id {
            Some(tid) => load_tags_for_tab(&conn, tid)?,
            None => load_all_tags(&conn)?,
        };

        let mut scored_results: Vec<(i32, usize, SearchResult)> =
            Vec::with_capacity(limit.min(rows.len()));
        for (order_idx, (row, tab_name)) in rows.into_iter().enumerate() {
            if tokens.is_empty() && scored_results.len() >= limit {
                break;
            }

            let item_tags = tags_by_item.remove(&row.id).unwrap_or_default();
            if let Some(required_tag) = &filter.tag {
                if !item_tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(required_tag))
                {
                    continue;
                }
            }

            let kind = ContentKind::from_db_str(&row.kind_str);
            let mut match_snippet: Option<String> = None;
            let mut relevance_score = if row.is_pinned { 20 } else { 0 };

            let item = if row.is_encrypted {
                let Some(session) = vault_session.as_ref() else {
                    continue;
                };
                let formats = self.load_formats(&conn, row.id, true, Some(session))?;
                let content = ClipboardContent::new(formats);
                let preview_text = content.preview_text(PREVIEW_MAX_CHARS);

                if !tokens.is_empty() {
                    if let Some(meta_score) = score_metadata_tokens(
                        &tokens,
                        &preview_text,
                        row.note.as_deref(),
                        &item_tags,
                        &tab_name,
                        kind,
                    ) {
                        relevance_score += meta_score;
                    } else {
                        let full_text = content.primary_text().or_else(|| content.primary_html());
                        let Some(full) = full_text else {
                            continue;
                        };
                        let Some(full_score) = score_tokens_with_full_text(
                            &tokens,
                            &preview_text,
                            row.note.as_deref(),
                            &item_tags,
                            &tab_name,
                            kind,
                            &full,
                        ) else {
                            continue;
                        };
                        relevance_score += full_score;
                        match_snippet = extract_match_snippet(&full, &tokens, 160);
                    }
                }

                ClipboardItem {
                    id: row.id,
                    tab_id: row.tab_id,
                    position: row.position,
                    content_hash: row.content_hash,
                    kind,
                    preview_text,
                    byte_size: row.byte_size as usize,
                    formats: BTreeMap::new(),
                    is_pinned: row.is_pinned,
                    tags: item_tags,
                    note: row.note,
                    is_sensitive: row.is_sensitive,
                    expires_at: row.expires_at.as_deref().map(parse_timestamp),
                    is_encrypted: true,
                    created_at: parse_timestamp(&row.created_at),
                    updated_at: parse_timestamp(&row.updated_at),
                }
            } else {
                if !tokens.is_empty() {
                    if let Some(meta_score) = score_metadata_tokens(
                        &tokens,
                        &row.preview_text,
                        row.note.as_deref(),
                        &item_tags,
                        &tab_name,
                        kind,
                    ) {
                        relevance_score += meta_score;
                    } else {
                        if !matches!(kind, ContentKind::Text | ContentKind::Html) {
                            continue;
                        }
                        let Some(full) = self.load_plain_text_payload(&conn, row.id)? else {
                            continue;
                        };
                        let Some(full_score) = score_tokens_with_full_text(
                            &tokens,
                            &row.preview_text,
                            row.note.as_deref(),
                            &item_tags,
                            &tab_name,
                            kind,
                            &full,
                        ) else {
                            continue;
                        };
                        relevance_score += full_score;
                        match_snippet = extract_match_snippet(&full, &tokens, 160);
                    }
                }

                self.hydrate_summary(&conn, row, item_tags, vault_session.as_ref())?
            };

            scored_results.push((
                relevance_score,
                order_idx,
                SearchResult {
                    item,
                    tab_name,
                    match_snippet,
                },
            ));
        }

        if !tokens.is_empty() {
            scored_results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            scored_results.truncate(limit);
        }

        Ok(scored_results.into_iter().map(|(_, _, r)| r).collect())
    }

    /// Returns `true` if any tab currently has a folder sync directory configured.
    pub fn has_any_sync_dir(&self) -> Result<bool> {
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM tabs WHERE sync_dir IS NOT NULL AND trim(sync_dir) != '' LIMIT 1",
                [],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        Ok(exists)
    }

    fn list_items_inner(
        &self,
        tab_id: i64,
        limit: usize,
        include_formats: bool,
    ) -> Result<Vec<ClipboardItem>> {
        let now_str = Utc::now().to_rfc3339();
        let vault_session = self.current_vault_session()?;
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, tab_id, position, content_hash, kind, preview_text, byte_size,
                    is_pinned, note, is_sensitive, expires_at, is_encrypted, created_at, updated_at
             FROM items
             WHERE tab_id = ?1 AND (expires_at IS NULL OR expires_at > ?2)
             ORDER BY is_pinned DESC, position ASC, id DESC
             LIMIT ?3",
        )?;

        let rows = stmt
            .query_map(params![tab_id, now_str, limit as i64], |row| {
                Ok(RawItemRow {
                    id: row.get(0)?,
                    tab_id: row.get(1)?,
                    position: row.get(2)?,
                    content_hash: row.get(3)?,
                    kind_str: row.get(4)?,
                    preview_text: row.get(5)?,
                    byte_size: row.get(6)?,
                    is_pinned: row.get::<_, i64>(7)? != 0,
                    note: row.get(8)?,
                    is_sensitive: row.get::<_, i64>(9)? != 0,
                    expires_at: row.get(10)?,
                    is_encrypted: row.get::<_, i64>(11)? != 0,
                    created_at: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut tags_by_item = load_tags_for_tab(&conn, tab_id)?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let item_tags = tags_by_item.remove(&row.id).unwrap_or_default();
            if include_formats {
                items.push(self.hydrate_item(
                    &conn,
                    row,
                    Some(item_tags),
                    vault_session.as_ref(),
                )?);
            } else {
                items.push(self.hydrate_summary(&conn, row, item_tags, vault_session.as_ref())?);
            }
        }
        Ok(items)
    }

    pub fn get_item(&self, item_id: i64) -> Result<Option<ClipboardItem>> {
        let vault_session = self.current_vault_session()?;
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT id, tab_id, position, content_hash, kind, preview_text, byte_size,
                        is_pinned, note, is_sensitive, expires_at, is_encrypted, created_at, updated_at
                 FROM items
                 WHERE id = ?1",
                params![item_id],
                |row| {
                    Ok(RawItemRow {
                        id: row.get(0)?,
                        tab_id: row.get(1)?,
                        position: row.get(2)?,
                        content_hash: row.get(3)?,
                        kind_str: row.get(4)?,
                        preview_text: row.get(5)?,
                        byte_size: row.get(6)?,
                        is_pinned: row.get::<_, i64>(7)? != 0,
                        note: row.get(8)?,
                        is_sensitive: row.get::<_, i64>(9)? != 0,
                        expires_at: row.get(10)?,
                        is_encrypted: row.get::<_, i64>(11)? != 0,
                        created_at: row.get(12)?,
                        updated_at: row.get(13)?,
                    })
                },
            )
            .optional()?;

        match row {
            Some(r) => Ok(Some(self.hydrate_item(
                &conn,
                r,
                None,
                vault_session.as_ref(),
            )?)),
            None => Ok(None),
        }
    }

    pub fn get_item_by_index(&self, tab_id: i64, index: usize) -> Result<Option<ClipboardItem>> {
        let items = self.list_items(tab_id, index + 1)?;
        Ok(items.into_iter().nth(index))
    }

    pub fn set_pinned(&self, item_id: i64, pinned: bool) -> Result<()> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "UPDATE items SET is_pinned = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(pinned), Utc::now().to_rfc3339(), item_id],
        )?;
        if affected == 0 {
            return Err(StorageError::ItemNotFound(item_id));
        }
        Ok(())
    }

    pub fn set_note(&self, item_id: i64, note: Option<&str>) -> Result<()> {
        let cleaned = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let conn = self.lock()?;
        let affected = conn.execute(
            "UPDATE items SET note = ?1, updated_at = ?2 WHERE id = ?3",
            params![cleaned, Utc::now().to_rfc3339(), item_id],
        )?;
        if affected == 0 {
            return Err(StorageError::ItemNotFound(item_id));
        }
        Ok(())
    }

    pub fn add_tag(&self, item_id: i64, tag: &str) -> Result<()> {
        let normalized = tag.trim().trim_start_matches('#').to_lowercase();
        if normalized.is_empty() {
            return Err(StorageError::InvalidTag("tag cannot be empty".to_string()));
        }
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM items WHERE id = ?1",
                params![item_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Err(StorageError::ItemNotFound(item_id));
        }
        conn.execute(
            "INSERT OR IGNORE INTO item_tags (item_id, tag) VALUES (?1, ?2)",
            params![item_id, normalized],
        )?;
        Ok(())
    }

    pub fn remove_tag(&self, item_id: i64, tag: &str) -> Result<()> {
        let normalized = tag.trim().trim_start_matches('#').to_lowercase();
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM item_tags WHERE item_id = ?1 AND lower(tag) = ?2",
            params![item_id, normalized],
        )?;
        Ok(())
    }

    pub fn list_tags_in_tab(&self, tab_id: i64) -> Result<Vec<String>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT t.tag
             FROM item_tags t
             JOIN items i ON i.id = t.item_id
             WHERE i.tab_id = ?1
             ORDER BY t.tag ASC",
        )?;
        let tags = stmt
            .query_map(params![tab_id], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(tags)
    }

    pub fn update_item_text(&self, item_id: i64, new_text: &str) -> Result<ClipboardItem> {
        let updated_content = ClipboardContent::from_text(new_text);
        let content_hash = updated_content.compute_hash();
        let byte_size = updated_content.total_bytes();
        let now_str = Utc::now().to_rfc3339();
        let vault_session = self.current_vault_session()?;

        {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;

            let is_encrypted: Option<bool> = tx
                .query_row(
                    "SELECT is_encrypted FROM items WHERE id = ?1",
                    params![item_id],
                    |r| Ok(r.get::<_, i64>(0)? != 0),
                )
                .optional()?;
            let Some(is_encrypted) = is_encrypted else {
                return Err(StorageError::ItemNotFound(item_id));
            };
            if is_encrypted && vault_session.is_none() {
                return Err(StorageError::VaultLocked);
            }

            let preview = if is_encrypted {
                ENCRYPTED_PLACEHOLDER.to_string()
            } else {
                updated_content.preview_text(PREVIEW_MAX_CHARS)
            };

            tx.execute(
                "UPDATE items
                 SET content_hash = ?1, kind = ?2, preview_text = ?3, byte_size = ?4, updated_at = ?5
                 WHERE id = ?6",
                params![
                    content_hash,
                    ContentKind::Text.as_str(),
                    preview,
                    byte_size as i64,
                    now_str,
                    item_id,
                ],
            )?;
            tx.execute(
                "DELETE FROM item_formats WHERE item_id = ?1",
                params![item_id],
            )?;

            let (payload_bytes, enc_nonce): (Vec<u8>, Option<Vec<u8>>) =
                if let (true, Some(session)) = (is_encrypted, &vault_session) {
                    let aad = format_aad(item_id, MIME_TEXT_PLAIN);
                    let enc = session.encrypt(new_text.as_bytes(), aad.as_bytes())?;
                    (enc.ciphertext, Some(enc.nonce.to_vec()))
                } else {
                    (new_text.as_bytes().to_vec(), None)
                };

            if BlobStore::should_externalize(MIME_TEXT_PLAIN, &payload_bytes) {
                let hash = self.blobs.put(&payload_bytes)?;
                tx.execute(
                    "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash, enc_nonce)
                     VALUES (?1, ?2, NULL, ?3, ?4)",
                    params![item_id, MIME_TEXT_PLAIN, hash, enc_nonce],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash, enc_nonce)
                     VALUES (?1, ?2, ?3, NULL, ?4)",
                    params![item_id, MIME_TEXT_PLAIN, payload_bytes, enc_nonce],
                )?;
            }
            tx.commit()?;
        }

        let _ = self.prune_unreferenced_blobs();
        self.get_item(item_id)?
            .ok_or(StorageError::ItemNotFound(item_id))
    }

    pub fn delete_item(&self, item_id: i64) -> Result<()> {
        let sync_cleanup: Option<(String, String)> = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let info: Option<(i64, String, Option<String>)> = tx
                .query_row(
                    "SELECT i.tab_id, i.content_hash, t.sync_dir
                     FROM items i
                     JOIN tabs t ON t.id = i.tab_id
                     WHERE i.id = ?1",
                    params![item_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;

            tx.execute("DELETE FROM items WHERE id = ?1", params![item_id])?;

            let cleanup = if let Some((tab_id, content_hash, Some(sync_dir))) = info {
                if sync_dir.trim().is_empty() {
                    None
                } else {
                    tx.execute(
                        "INSERT OR REPLACE INTO sync_tombstones (tab_id, content_hash, deleted_at)
                         VALUES (?1, ?2, ?3)",
                        params![tab_id, content_hash, Utc::now().to_rfc3339()],
                    )?;
                    Some((sync_dir, content_hash))
                }
            } else {
                None
            };
            tx.commit()?;
            cleanup
        };

        if let Some((sync_dir, content_hash)) = sync_cleanup {
            sync::remove_exported_files(&sync_dir, &[content_hash]);
        }
        let _ = self.prune_unreferenced_blobs();
        Ok(())
    }

    /// Clears all unpinned items in `tab_id` (pinned items remain protected).
    pub fn clear_tab(&self, tab_id: i64) -> Result<()> {
        let sync_cleanup: Option<(String, Vec<String>)> = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let sync_dir: Option<String> = tx
                .query_row(
                    "SELECT sync_dir FROM tabs WHERE id = ?1",
                    params![tab_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten()
                .filter(|s: &String| !s.trim().is_empty());

            let deleted_hashes: Vec<String> = if sync_dir.is_some() {
                let mut stmt = tx.prepare(
                    "SELECT content_hash FROM items WHERE tab_id = ?1 AND is_pinned = 0",
                )?;
                let collected = stmt
                    .query_map(params![tab_id], |r| r.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                drop(stmt);
                collected
            } else {
                Vec::new()
            };

            tx.execute(
                "DELETE FROM items WHERE tab_id = ?1 AND is_pinned = 0",
                params![tab_id],
            )?;

            if let Some(dir) = sync_dir {
                let now = Utc::now().to_rfc3339();
                for hash in &deleted_hashes {
                    tx.execute(
                        "INSERT OR REPLACE INTO sync_tombstones (tab_id, content_hash, deleted_at)
                         VALUES (?1, ?2, ?3)",
                        params![tab_id, hash, now],
                    )?;
                }
                tx.commit()?;
                Some((dir, deleted_hashes))
            } else {
                tx.commit()?;
                None
            }
        };

        if let Some((sync_dir, hashes)) = sync_cleanup {
            sync::remove_exported_files(&sync_dir, &hashes);
        }
        let _ = self.prune_unreferenced_blobs();
        Ok(())
    }

    pub(crate) fn list_sync_tombstones(&self, tab_id: i64) -> Result<HashSet<String>> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT content_hash FROM sync_tombstones WHERE tab_id = ?1")?;
        let hashes = stmt
            .query_map(params![tab_id], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<HashSet<_>, _>>()?;
        Ok(hashes)
    }

    /// Permanently removes all items whose `expires_at` timestamp has passed and prunes orphan blobs.
    pub fn purge_expired_items(&self) -> Result<usize> {
        let deleted = {
            let conn = self.lock()?;
            let now_str = Utc::now().to_rfc3339();
            conn.execute(
                "DELETE FROM items WHERE expires_at IS NOT NULL AND expires_at <= ?1",
                params![now_str],
            )?
        };
        if deleted > 0 {
            let _ = self.prune_unreferenced_blobs();
        }
        Ok(deleted)
    }

    /// Moves an item up (`delta < 0`) or down (`delta > 0`) within its pin group by swapping positions.
    pub fn move_item_order(&self, item_id: i64, delta: isize) -> Result<bool> {
        if delta == 0 {
            return Ok(false);
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let current: Option<(i64, i64, i64)> = tx
            .query_row(
                "SELECT tab_id, position, is_pinned FROM items WHERE id = ?1",
                params![item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((tab_id, current_pos, is_pinned)) = current else {
            return Err(StorageError::ItemNotFound(item_id));
        };

        let neighbor: Option<(i64, i64)> = if delta < 0 {
            tx.query_row(
                "SELECT id, position FROM items
                 WHERE tab_id = ?1 AND is_pinned = ?2 AND position < ?3
                 ORDER BY position DESC, id ASC
                 LIMIT 1",
                params![tab_id, is_pinned, current_pos],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            tx.query_row(
                "SELECT id, position FROM items
                 WHERE tab_id = ?1 AND is_pinned = ?2 AND position > ?3
                 ORDER BY position ASC, id DESC
                 LIMIT 1",
                params![tab_id, is_pinned, current_pos],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        };

        let Some((neighbor_id, neighbor_pos)) = neighbor else {
            return Ok(false);
        };

        tx.execute(
            "UPDATE items SET position = ?1 WHERE id = ?2",
            params![neighbor_pos, item_id],
        )?;
        tx.execute(
            "UPDATE items SET position = ?1 WHERE id = ?2",
            params![current_pos, neighbor_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Moves an existing item to the top of its tab and refreshes `updated_at`
    /// so it becomes the latest copy in both single-tab and cross-tab views.
    pub fn bump_item(&self, item_id: i64) -> Result<bool> {
        let now_str = Utc::now().to_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let tab_id: Option<i64> = tx
            .query_row(
                "SELECT tab_id FROM items WHERE id = ?1",
                params![item_id],
                |r| r.get(0),
            )
            .optional()?;

        let Some(tab_id) = tab_id else {
            return Ok(false);
        };

        let top_pos: i64 = tx.query_row(
            "SELECT COALESCE(MIN(position), 0) - 1 FROM items WHERE tab_id = ?1",
            params![tab_id],
            |r| r.get(0),
        )?;

        let affected = tx.execute(
            "UPDATE items SET position = ?1, updated_at = ?2 WHERE id = ?3",
            params![top_pos, now_str, item_id],
        )?;
        tx.commit()?;
        Ok(affected > 0)
    }

    /// Moves an item to another tab, preserving tags, pin, and note across encryption boundaries.
    pub fn move_item_to_tab(&self, item_id: i64, target_tab_id: i64) -> Result<()> {
        let item = self
            .get_item(item_id)?
            .ok_or(StorageError::ItemNotFound(item_id))?;

        let target_tab = self
            .list_tabs()?
            .into_iter()
            .find(|t| t.id == target_tab_id)
            .ok_or(StorageError::TabNotFound(target_tab_id))?;

        if (item.is_encrypted || target_tab.is_encrypted) && !self.is_vault_unlocked() {
            return Err(StorageError::VaultLocked);
        }

        if item.is_encrypted == target_tab.is_encrypted {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let top_pos: i64 = tx.query_row(
                "SELECT COALESCE(MIN(position), 0) - 1 FROM items WHERE tab_id = ?1",
                params![target_tab_id],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE items SET tab_id = ?1, position = ?2, updated_at = ?3 WHERE id = ?4",
                params![target_tab_id, top_pos, Utc::now().to_rfc3339(), item_id],
            )?;
            tx.commit()?;
            return Ok(());
        }

        let content = item.as_content();
        let moved = self.insert_or_bump_with_options(
            target_tab_id,
            &content,
            item.is_sensitive,
            item.expires_at,
        )?;
        if item.is_pinned {
            self.set_pinned(moved.id, true)?;
        }
        if let Some(note) = item.note.as_deref() {
            self.set_note(moved.id, Some(note))?;
        }
        for tag in &item.tags {
            let _ = self.add_tag(moved.id, tag);
        }
        self.delete_item(item_id)?;
        Ok(())
    }

    pub fn prune_unreferenced_blobs(&self) -> Result<usize> {
        let mut referenced = HashSet::new();
        {
            let conn = self.lock()?;
            let mut stmt = conn.prepare(
                "SELECT DISTINCT blob_hash FROM item_formats WHERE blob_hash IS NOT NULL",
            )?;
            for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                referenced.insert(row?);
            }
        }
        self.blobs.prune(&referenced)
    }

    fn hydrate_summary(
        &self,
        conn: &Connection,
        row: RawItemRow,
        tags: Vec<String>,
        vault_session: Option<&VaultSession>,
    ) -> Result<ClipboardItem> {
        let preview_text = if row.is_encrypted {
            if let Some(session) = vault_session {
                let formats = self.load_formats(conn, row.id, true, Some(session))?;
                ClipboardContent::new(formats).preview_text(PREVIEW_MAX_CHARS)
            } else {
                ENCRYPTED_PLACEHOLDER.to_string()
            }
        } else {
            row.preview_text
        };

        Ok(ClipboardItem {
            id: row.id,
            tab_id: row.tab_id,
            position: row.position,
            content_hash: row.content_hash,
            kind: ContentKind::from_db_str(&row.kind_str),
            preview_text,
            byte_size: row.byte_size as usize,
            formats: BTreeMap::new(),
            is_pinned: row.is_pinned,
            tags,
            note: row.note,
            is_sensitive: row.is_sensitive,
            expires_at: row.expires_at.as_deref().map(parse_timestamp),
            is_encrypted: row.is_encrypted,
            created_at: parse_timestamp(&row.created_at),
            updated_at: parse_timestamp(&row.updated_at),
        })
    }

    fn hydrate_item(
        &self,
        conn: &Connection,
        row: RawItemRow,
        preloaded_tags: Option<Vec<String>>,
        vault_session: Option<&VaultSession>,
    ) -> Result<ClipboardItem> {
        let tags = match preloaded_tags {
            Some(t) => t,
            None => load_tags(conn, row.id)?,
        };

        if row.is_encrypted && vault_session.is_none() {
            return Ok(ClipboardItem {
                id: row.id,
                tab_id: row.tab_id,
                position: row.position,
                content_hash: row.content_hash,
                kind: ContentKind::from_db_str(&row.kind_str),
                preview_text: ENCRYPTED_PLACEHOLDER.to_string(),
                byte_size: row.byte_size as usize,
                formats: BTreeMap::new(),
                is_pinned: row.is_pinned,
                tags,
                note: row.note,
                is_sensitive: row.is_sensitive,
                expires_at: row.expires_at.as_deref().map(parse_timestamp),
                is_encrypted: true,
                created_at: parse_timestamp(&row.created_at),
                updated_at: parse_timestamp(&row.updated_at),
            });
        }

        let formats = self.load_formats(conn, row.id, row.is_encrypted, vault_session)?;
        let preview_text = if row.is_encrypted {
            ClipboardContent::new(formats.clone()).preview_text(PREVIEW_MAX_CHARS)
        } else {
            row.preview_text
        };

        Ok(ClipboardItem {
            id: row.id,
            tab_id: row.tab_id,
            position: row.position,
            content_hash: row.content_hash,
            kind: ContentKind::from_db_str(&row.kind_str),
            preview_text,
            byte_size: row.byte_size as usize,
            formats,
            is_pinned: row.is_pinned,
            tags,
            note: row.note,
            is_sensitive: row.is_sensitive,
            expires_at: row.expires_at.as_deref().map(parse_timestamp),
            is_encrypted: row.is_encrypted,
            created_at: parse_timestamp(&row.created_at),
            updated_at: parse_timestamp(&row.updated_at),
        })
    }

    fn load_formats(
        &self,
        conn: &Connection,
        item_id: i64,
        is_encrypted: bool,
        vault_session: Option<&VaultSession>,
    ) -> Result<BTreeMap<String, Vec<u8>>> {
        let mut stmt = conn.prepare(
            "SELECT mime_type, inline_data, blob_hash, enc_nonce
             FROM item_formats
             WHERE item_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![item_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut formats = BTreeMap::new();
        for (mime, inline_data, blob_hash, enc_nonce) in rows {
            let raw_bytes = if let Some(bytes) = inline_data {
                Some(bytes)
            } else if let Some(hash) = blob_hash {
                match self.blobs.get(&hash) {
                    Ok(bytes) => Some(bytes),
                    Err(err) => {
                        warn!(%hash, %mime, error = %err, "missing blob for clipboard item");
                        None
                    }
                }
            } else {
                None
            };

            let Some(bytes) = raw_bytes else {
                continue;
            };

            if is_encrypted {
                if let (Some(session), Some(nonce_vec)) = (vault_session, enc_nonce) {
                    if let Ok(nonce) = <[u8; 12]>::try_from(nonce_vec.as_slice()) {
                        let blob = EncryptedBlob {
                            nonce,
                            ciphertext: bytes,
                        };
                        let aad = format_aad(item_id, &mime);
                        match session.decrypt(&blob, aad.as_bytes()) {
                            Ok(plain) => {
                                formats.insert(mime, plain);
                            }
                            Err(err) => {
                                warn!(item_id, %mime, error = %err, "failed to decrypt clipboard format");
                            }
                        }
                    }
                }
            } else {
                formats.insert(mime, bytes);
            }
        }
        Ok(formats)
    }

    fn load_plain_text_payload(&self, conn: &Connection, item_id: i64) -> Result<Option<String>> {
        let mut stmt = conn.prepare(
            "SELECT mime_type, inline_data, blob_hash
             FROM item_formats
             WHERE item_id = ?1 AND mime_type LIKE 'text/%'
             ORDER BY CASE
                 WHEN mime_type = 'text/plain;charset=utf-8' THEN 0
                 WHEN mime_type = 'text/plain' THEN 1
                 WHEN mime_type LIKE 'text/plain%' THEN 2
                 ELSE 3
             END
             LIMIT 1",
        )?;

        let row = stmt
            .query_row(params![item_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .optional()?;

        let Some((_mime, inline_data, blob_hash)) = row else {
            return Ok(None);
        };

        let bytes = if let Some(b) = inline_data {
            Some(b)
        } else if let Some(hash) = blob_hash {
            self.blobs.get(&hash).ok()
        } else {
            None
        };

        Ok(bytes.map(|b| String::from_utf8_lossy(&b).into_owned()))
    }
}

struct RawItemRow {
    id: i64,
    tab_id: i64,
    position: i64,
    content_hash: String,
    kind_str: String,
    preview_text: String,
    byte_size: i64,
    is_pinned: bool,
    note: Option<String>,
    is_sensitive: bool,
    expires_at: Option<String>,
    is_encrypted: bool,
    created_at: String,
    updated_at: String,
}

fn load_tags(conn: &Connection, item_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT tag FROM item_tags WHERE item_id = ?1 ORDER BY tag ASC")?;
    let tags = stmt
        .query_map(params![item_id], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(tags)
}

fn load_tags_for_tab(conn: &Connection, tab_id: i64) -> Result<HashMap<i64, Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT t.item_id, t.tag
         FROM item_tags t
         JOIN items i ON i.id = t.item_id
         WHERE i.tab_id = ?1
         ORDER BY t.tag ASC",
    )?;
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    for row in stmt.query_map(params![tab_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        let (item_id, tag) = row?;
        map.entry(item_id).or_default().push(tag);
    }
    Ok(map)
}

fn load_all_tags(conn: &Connection) -> Result<HashMap<i64, Vec<String>>> {
    let mut stmt = conn.prepare("SELECT item_id, tag FROM item_tags ORDER BY tag ASC")?;
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (item_id, tag) = row?;
        map.entry(item_id).or_default().push(tag);
    }
    Ok(map)
}

fn score_token_metadata(
    tok: &str,
    preview_text: &str,
    note: Option<&str>,
    tags: &[String],
    tab_name: &str,
    kind: ContentKind,
) -> Option<i32> {
    let mut best: Option<i32> = None;
    let mut consider = |candidate: Option<i32>| {
        if let Some(s) = candidate {
            best = Some(best.map_or(s, |prev| prev.max(s)));
        }
    };

    consider(fuzzy_match_score(preview_text, tok));
    if let Some(n) = note {
        consider(fuzzy_match_score(n, tok));
    }
    for t in tags {
        consider(fuzzy_match_score(t, tok).map(|s| s + 10));
    }
    consider(fuzzy_match_score(tab_name, tok));
    if kind.badge_label().to_lowercase().contains(tok) {
        consider(Some(50));
    }
    best
}

fn score_metadata_tokens(
    tokens: &[String],
    preview_text: &str,
    note: Option<&str>,
    tags: &[String],
    tab_name: &str,
    kind: ContentKind,
) -> Option<i32> {
    let mut total = 0i32;
    for tok in tokens {
        total += score_token_metadata(tok, preview_text, note, tags, tab_name, kind)?;
    }
    Some(total)
}

fn score_tokens_with_full_text(
    tokens: &[String],
    preview_text: &str,
    note: Option<&str>,
    tags: &[String],
    tab_name: &str,
    kind: ContentKind,
    full_text: &str,
) -> Option<i32> {
    let mut total = 0i32;
    for tok in tokens {
        let meta = score_token_metadata(tok, preview_text, note, tags, tab_name, kind);
        let body = fuzzy_match_score(full_text, tok);
        let best = match (meta, body) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };
        total += best;
    }
    Some(total)
}

/// Extracts a compact single-line snippet centered around the first matching query token,
/// safely handling multi-byte UTF-8 boundaries.
fn extract_match_snippet(full_text: &str, tokens: &[String], max_chars: usize) -> Option<String> {
    let normalized: String = full_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }

    let chars: Vec<char> = normalized.chars().collect();
    let lower_chars: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    let mut earliest_char_idx: Option<usize> = None;
    for tok in tokens {
        let needle: Vec<char> = tok.chars().collect();
        if needle.is_empty() || needle.len() > lower_chars.len() {
            continue;
        }
        if let Some(pos) = lower_chars
            .windows(needle.len())
            .position(|window| window == needle.as_slice())
        {
            earliest_char_idx = Some(match earliest_char_idx {
                Some(prev) => prev.min(pos),
                None => pos,
            });
        }
    }

    let match_pos = earliest_char_idx?;
    let leading = max_chars / 3;
    let start = match_pos.saturating_sub(leading);
    let end = (start + max_chars).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    for &ch in &chars[start..end] {
        out.push(ch);
    }
    if end < chars.len() {
        out.push('…');
    }
    Some(out)
}

fn format_aad(item_id: i64, mime: &str) -> String {
    format!("item:{item_id}|mime:{mime}")
}

fn migrate_legacy_columns(conn: &Connection) -> Result<()> {
    add_column_if_missing(conn, "tabs", "is_encrypted", "INTEGER NOT NULL DEFAULT 0")?;
    add_column_if_missing(conn, "tabs", "sync_dir", "TEXT")?;
    add_column_if_missing(conn, "items", "is_pinned", "INTEGER NOT NULL DEFAULT 0")?;
    add_column_if_missing(conn, "items", "note", "TEXT")?;
    add_column_if_missing(conn, "items", "is_sensitive", "INTEGER NOT NULL DEFAULT 0")?;
    add_column_if_missing(conn, "items", "expires_at", "TEXT")?;
    add_column_if_missing(conn, "items", "is_encrypted", "INTEGER NOT NULL DEFAULT 0")?;
    add_column_if_missing(conn, "item_formats", "enc_nonce", "BLOB")?;
    Ok(())
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut exists = false;
    for row in stmt.query_map([], |r| r.get::<_, String>(1))? {
        if row? == column {
            exists = true;
            break;
        }
    }
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )?;
    }
    Ok(())
}

fn parse_timestamp(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw).map_or_else(|_| Utc::now(), |dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use secopy_core::ClipboardGuard;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn insert_deduplicates_bumps_and_evicts() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 3).unwrap();
        let tab = store.default_tab().unwrap();

        let a = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("first"))
            .unwrap();
        let _b = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("second"))
            .unwrap();
        let _c = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("third"))
            .unwrap();

        let a_bumped = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("first"))
            .unwrap();
        assert_eq!(a.id, a_bumped.id);

        let items = store.list_items(tab.id, 10).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].primary_text().as_deref(), Some("first"));
        assert_eq!(items[1].primary_text().as_deref(), Some("third"));
        assert_eq!(items[2].primary_text().as_deref(), Some("second"));

        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("fourth"))
            .unwrap();
        let items = store.list_items(tab.id, 10).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].primary_text().as_deref(), Some("fourth"));
        assert_eq!(items[2].primary_text().as_deref(), Some("third"));
    }

    #[test]
    fn pinned_items_stay_first_and_survive_eviction_and_clear() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 2).unwrap();
        let tab = store.default_tab().unwrap();

        let pinned = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("keep-me"))
            .unwrap();
        store.set_pinned(pinned.id, true).unwrap();
        store.add_tag(pinned.id, "#Important").unwrap();
        store.add_tag(pinned.id, "work").unwrap();
        store
            .set_note(pinned.id, Some("production command"))
            .unwrap();

        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("temp-1"))
            .unwrap();
        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("temp-2"))
            .unwrap();

        let items = store.list_items(tab.id, 10).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, pinned.id);
        assert!(items[0].is_pinned);
        assert_eq!(items[0].tags, vec!["important", "work"]);
        assert_eq!(items[0].note.as_deref(), Some("production command"));
        assert_eq!(items[1].primary_text().as_deref(), Some("temp-2"));

        // Clear tab preserves pinned item.
        store.clear_tab(tab.id).unwrap();
        let after_clear = store.list_items(tab.id, 10).unwrap();
        assert_eq!(after_clear.len(), 1);
        assert_eq!(after_clear[0].id, pinned.id);

        // Tag listing & removal.
        assert_eq!(
            store.list_tags_in_tab(tab.id).unwrap(),
            vec!["important", "work"]
        );
        store.remove_tag(pinned.id, "work").unwrap();
        assert_eq!(store.list_tags_in_tab(tab.id).unwrap(), vec!["important"]);
    }

    #[test]
    fn folder_sync_exports_and_imports_idempotently() {
        let blobs = tempdir().unwrap();
        let sync_folder = tempdir().unwrap();
        let store = Storage::open_in_memory(blobs.path(), 50).unwrap();
        let tab = store.create_tab("Snippets", 50).unwrap();
        store
            .set_tab_sync_dir(tab.id, sync_folder.path().to_str())
            .unwrap();

        // Insert a regular item and a sensitive item (sensitive must NOT be exported).
        store
            .insert_or_bump(
                tab.id,
                &ClipboardContent::from_text("cargo clippy --workspace"),
            )
            .unwrap();
        store
            .insert_or_bump_with_options(
                tab.id,
                &ClipboardContent::from_text("ghp_do_not_export_secret"),
                true,
                None,
            )
            .unwrap();

        // Also drop an external file into sync_folder to test import.
        std::fs::write(sync_folder.path().join("external.txt"), "from disk").unwrap();

        let guard = ClipboardGuard::default();
        let first = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(first.exported, 1);
        assert_eq!(first.imported, 1);

        // Second sync is idempotent (0 exported, 0 imported).
        let second = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(second.exported, 0);
        assert_eq!(second.imported, 0);

        let items = store.list_items(tab.id, 10).unwrap();
        assert!(items
            .iter()
            .any(|i| i.primary_text().as_deref() == Some("from disk")));
    }

    #[test]
    fn stores_and_prunes_image_blobs() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 10).unwrap();
        let tab = store.default_tab().unwrap();

        let png_bytes = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 42, 99];
        let item = store
            .insert_or_bump(tab.id, &ClipboardContent::from_png(png_bytes.clone()))
            .unwrap();
        assert_eq!(item.kind, ContentKind::Image);
        assert_eq!(
            item.primary_image().map(|(_, b)| b),
            Some(png_bytes.as_slice())
        );

        let blobs_before = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(blobs_before, 1);

        store.delete_item(item.id).unwrap();
        let blobs_after = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(blobs_after, 0);
    }

    #[test]
    fn manages_tabs_edit_and_reorder() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 100).unwrap();
        let default_tab = store.default_tab().unwrap();

        let work = store.create_tab("Work", 50).unwrap();
        assert_eq!(store.list_tabs().unwrap().len(), 2);

        let item1 = store
            .insert_or_bump(default_tab.id, &ClipboardContent::from_text("one"))
            .unwrap();
        let item2 = store
            .insert_or_bump(default_tab.id, &ClipboardContent::from_text("two"))
            .unwrap();

        assert!(store.move_item_order(item2.id, 1).unwrap());
        let list = store.list_items(default_tab.id, 10).unwrap();
        assert_eq!(list[0].id, item1.id);
        assert_eq!(list[1].id, item2.id);

        // Bumping an older item promotes it to the top of both tab listing and cross-tab search.
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(store.bump_item(item2.id).unwrap());
        let bumped_tab = store.list_item_summaries(default_tab.id, 10).unwrap();
        assert_eq!(bumped_tab[0].id, item2.id);
        let bumped_search = store
            .search_items(None, &ItemFilter::default(), 10)
            .unwrap();
        assert_eq!(bumped_search[0].item.id, item2.id);
        assert!(!store.bump_item(999_999).unwrap());

        let edited = store.update_item_text(item1.id, "one edited").unwrap();
        assert_eq!(edited.primary_text().as_deref(), Some("one edited"));

        store.move_item_to_tab(item1.id, work.id).unwrap();
        assert_eq!(store.list_items(work.id, 10).unwrap().len(), 1);
        assert_eq!(store.list_items(default_tab.id, 10).unwrap().len(), 1);

        assert!(matches!(
            store.delete_tab(default_tab.id),
            Err(StorageError::CannotDeleteDefaultTab)
        ));
        store.delete_tab(work.id).unwrap();
        assert_eq!(store.list_tabs().unwrap().len(), 1);
    }

    #[test]
    fn encrypted_tab_protects_data_at_rest_and_unlocks_cleanly() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 50).unwrap();

        assert!(matches!(
            store.create_tab_with_options("Vault", 50, true),
            Err(StorageError::VaultLocked)
        ));

        let (env, session) =
            VaultSession::initialize_with_params("my-master-key", 8 * 1024, 1, 1).unwrap();
        store.save_vault_envelope(&env).unwrap();
        {
            let mut g = store.vault.lock().unwrap();
            *g = Some(session);
        }

        let vault_tab = store.create_tab_with_options("Vault", 50, true).unwrap();
        assert!(vault_tab.is_encrypted);

        // Cannot configure folder sync on an encrypted tab.
        assert!(matches!(
            store.set_tab_sync_dir(vault_tab.id, Some("/tmp/nope")),
            Err(StorageError::CannotSyncEncryptedTab)
        ));

        let secret = "super-secret-database-password";
        let inserted = store
            .insert_or_bump(vault_tab.id, &ClipboardContent::from_text(secret))
            .unwrap();
        assert_eq!(inserted.primary_text().as_deref(), Some(secret));

        store.lock_vault();
        assert!(!store.is_vault_unlocked());
        let locked_items = store.list_items(vault_tab.id, 10).unwrap();
        assert_eq!(locked_items[0].preview_text, ENCRYPTED_PLACEHOLDER);
        assert!(locked_items[0].formats.is_empty());

        store.unlock_vault("my-master-key").unwrap();
        let unlocked_items = store.list_items(vault_tab.id, 10).unwrap();
        assert_eq!(unlocked_items[0].primary_text().as_deref(), Some(secret));
    }

    #[test]
    fn sensitive_items_expire_and_purge() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(dir.path(), 50).unwrap();
        let tab = store.default_tab().unwrap();

        let past = Utc::now() - Duration::seconds(5);
        let future = Utc::now() + Duration::seconds(120);

        store
            .insert_or_bump_with_options(
                tab.id,
                &ClipboardContent::from_text("expired-otp"),
                true,
                Some(past),
            )
            .unwrap();
        store
            .insert_or_bump_with_options(
                tab.id,
                &ClipboardContent::from_text("valid-secret"),
                true,
                Some(future),
            )
            .unwrap();

        let visible = store.list_items(tab.id, 10).unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].primary_text().as_deref(), Some("valid-secret"));

        assert_eq!(store.purge_expired_items().unwrap(), 1);
        assert_eq!(store.purge_expired_items().unwrap(), 0);
    }

    #[test]
    fn migrates_phase1_schema_cleanly() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        let blobs_dir = dir.path().join("blobs");

        // Create a raw Phase 1 database without Phase 2/3 columns.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tabs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    position INTEGER NOT NULL,
                    max_items INTEGER NOT NULL DEFAULT 500,
                    is_default INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    tab_id INTEGER NOT NULL REFERENCES tabs(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL,
                    content_hash TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    preview_text TEXT NOT NULL,
                    byte_size INTEGER NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE item_formats (
                    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                    mime_type TEXT NOT NULL,
                    inline_data BLOB,
                    blob_hash TEXT,
                    PRIMARY KEY (item_id, mime_type)
                );
                INSERT INTO tabs (name, position, max_items, is_default) VALUES ('Clipboard', 0, 500, 1);",
            )
            .unwrap();
        }

        // Opening with latest Storage must migrate all columns and indexes cleanly.
        let store = Storage::open(&db_path, &blobs_dir, 500).unwrap();
        let tab = store.default_tab().unwrap();
        let item = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("post-migration item"))
            .unwrap();
        store.set_pinned(item.id, true).unwrap();
        store.add_tag(item.id, "migrated").unwrap();
        store.set_note(item.id, Some("ok")).unwrap();

        let listed = store.list_items(tab.id, 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_pinned);
        assert_eq!(listed[0].tags, vec!["migrated"]);
        assert_eq!(listed[0].note.as_deref(), Some("ok"));
    }

    #[test]
    fn folder_sync_respects_delete_and_clear() {
        let blobs = tempdir().unwrap();
        let sync_folder = tempdir().unwrap();
        let store = Storage::open_in_memory(blobs.path(), 50).unwrap();
        let tab = store.default_tab().unwrap();
        store
            .set_tab_sync_dir(tab.id, sync_folder.path().to_str())
            .unwrap();

        let item_a = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("alpha snippet"))
            .unwrap();
        let item_b = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("beta snippet"))
            .unwrap();
        let external_path = sync_folder.path().join("external.txt");
        std::fs::write(&external_path, "from user disk").unwrap();

        let guard = secopy_core::ClipboardGuard::default();
        let first = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(first.exported, 2);
        assert_eq!(first.imported, 1);

        // Deleting a single exported item removes its secopy-* file and prevents re-import.
        let prefix_a: String = item_a.content_hash.chars().take(12).collect();
        let exported_a = sync_folder.path().join(format!("secopy-{prefix_a}.txt"));
        assert!(exported_a.is_file());

        store.delete_item(item_a.id).unwrap();
        assert!(!exported_a.exists());

        let after_del = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(after_del.imported, 0);
        assert_eq!(store.list_items(tab.id, 20).unwrap().len(), 2);

        // Clearing the tab removes remaining exported files, leaves user's external.txt intact,
        // and prevents any cleared item from resurrecting on subsequent sync ticks.
        let prefix_b: String = item_b.content_hash.chars().take(12).collect();
        let exported_b = sync_folder.path().join(format!("secopy-{prefix_b}.txt"));
        assert!(exported_b.is_file());

        store.clear_tab(tab.id).unwrap();
        assert!(!exported_b.exists());
        assert!(external_path.is_file());

        let after_clear = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(after_clear.imported, 0);
        assert_eq!(after_clear.exported, 0);
        assert!(store.list_items(tab.id, 20).unwrap().is_empty());

        // Re-copying previously deleted content lifts its tombstone and syncs normally again.
        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("alpha snippet"))
            .unwrap();
        let after_recopy = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(after_recopy.exported, 1);
        assert!(exported_a.is_file());

        // Modifying external.txt on disk produces a new hash and imports cleanly.
        std::fs::write(&external_path, "updated user disk content").unwrap();
        let after_edit = sync_tab_with_folder(&store, tab.id, &guard).unwrap();
        assert_eq!(after_edit.imported, 1);
        assert_eq!(store.list_items(tab.id, 20).unwrap().len(), 2);
    }

    #[test]
    fn search_items_supports_cross_tab_full_text_and_vault_isolation() {
        let dir = tempdir().unwrap();
        let store = Storage::open_in_memory(&dir.path().join("blobs"), 50).unwrap();
        let default_tab = store.default_tab().unwrap();
        let work_tab = store.create_tab("Work", 50).unwrap();

        store.initialize_vault("super-secret-pass").unwrap();
        let secret_tab = store.create_tab_with_options("Vault", 50, true).unwrap();

        // Insert a long text (> 300 chars) whose matching token is well beyond PREVIEW_MAX_CHARS.
        let long_text = format!("{} needle-in-haystack {}", "alpha ".repeat(65), "omega");
        store
            .insert_or_bump(default_tab.id, &ClipboardContent::from_text(long_text))
            .unwrap();

        let work_item = store
            .insert_or_bump(
                work_tab.id,
                &ClipboardContent::from_text("deploy checklist for prod"),
            )
            .unwrap();
        store.set_pinned(work_item.id, true).unwrap();
        store.add_tag(work_item.id, "ops").unwrap();

        store
            .insert_or_bump(
                secret_tab.id,
                &ClipboardContent::from_text("vault-only-api-key-999"),
            )
            .unwrap();

        // 1. Full-text search finds token deep inside long text and produces a match_snippet.
        let deep = store
            .search_items(None, &ItemFilter::new("needle-in-haystack"), 20)
            .unwrap();
        assert_eq!(deep.len(), 1);
        assert_eq!(deep[0].tab_name, DEFAULT_TAB_NAME);
        assert!(deep[0]
            .match_snippet
            .as_deref()
            .is_some_and(|s| s.contains("needle-in-haystack")));

        // 2. Cross-tab search finds items in Work tab & respects pinned/tag filters.
        let ops = store
            .search_items(
                None,
                &ItemFilter::new("deploy")
                    .with_pinned_only(true)
                    .with_tag(Some("ops".to_string())),
                20,
            )
            .unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].tab_name, "Work");

        // 3. Unlocked vault items ARE searchable across tabs.
        let unlocked_secret = store
            .search_items(None, &ItemFilter::new("vault-only-api-key"), 20)
            .unwrap();
        assert_eq!(unlocked_secret.len(), 1);
        assert_eq!(unlocked_secret[0].tab_name, "Vault");

        // 4. Locking the vault strictly excludes encrypted tab items from search results.
        store.lock_vault();
        let locked_secret = store
            .search_items(None, &ItemFilter::new("vault-only-api-key"), 20)
            .unwrap();
        assert!(locked_secret.is_empty());

        let locked_all = store
            .search_items(None, &ItemFilter::default(), 20)
            .unwrap();
        assert!(locked_all.iter().all(|r| !r.item.is_encrypted));
    }
}
