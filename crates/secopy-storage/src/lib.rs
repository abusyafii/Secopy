// SPDX-License-Identifier: GPL-3.0-or-later

pub mod blob;
pub mod error;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use secopy_core::{
    ClipboardContent, ClipboardItem, ContentKind, Tab, DEFAULT_TAB_NAME, MIME_TEXT_PLAIN,
};
use tracing::warn;

use crate::blob::BlobStore;
pub use crate::error::{Result, StorageError};

const PREVIEW_MAX_CHARS: usize = 240;

const SCHEMA_SQL: &str = r"
CREATE TABLE IF NOT EXISTS tabs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL UNIQUE,
    position   INTEGER NOT NULL,
    max_items  INTEGER NOT NULL DEFAULT 500,
    is_default INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS items (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    tab_id       INTEGER NOT NULL REFERENCES tabs(id) ON DELETE CASCADE,
    position     INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    kind         TEXT NOT NULL,
    preview_text TEXT NOT NULL,
    byte_size    INTEGER NOT NULL,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS item_formats (
    item_id     INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    mime_type   TEXT NOT NULL,
    inline_data BLOB,
    blob_hash   TEXT,
    PRIMARY KEY (item_id, mime_type)
);

CREATE INDEX IF NOT EXISTS idx_items_tab_pos ON items(tab_id, position);
CREATE INDEX IF NOT EXISTS idx_items_tab_hash ON items(tab_id, content_hash);
CREATE INDEX IF NOT EXISTS idx_formats_blob_hash ON item_formats(blob_hash);
";

/// Thread-safe handle to Secopy's `SQLite` database and blob store.
#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
    blobs: BlobStore,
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
        conn.execute_batch(SCHEMA_SQL)?;

        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
            blobs,
        };
        storage.ensure_default_tab(default_max_items)?;
        Ok(storage)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    fn ensure_default_tab(&self, default_max_items: usize) -> Result<()> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM tabs", [], |row| row.get(0))?;
        if count == 0 {
            conn.execute(
                "INSERT INTO tabs (name, position, max_items, is_default) VALUES (?1, 0, ?2, 1)",
                params![DEFAULT_TAB_NAME, default_max_items as i64],
            )?;
        }
        Ok(())
    }

    pub fn list_tabs(&self) -> Result<Vec<Tab>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, position, max_items, is_default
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

    pub fn create_tab(&self, name: &str, max_items: usize) -> Result<Tab> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::InvalidTabName(
                "tab name cannot be empty".to_string(),
            ));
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
            "INSERT INTO tabs (name, position, max_items, is_default) VALUES (?1, ?2, ?3, 0)",
            params![trimmed, next_pos, max_items as i64],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Tab {
            id,
            name: trimmed.to_string(),
            position: next_pos,
            max_items,
            is_default: false,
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

    /// Inserts a clipboard payload at the top of `tab_id`.
    /// If an item with the same BLAKE3 content hash already exists in `tab_id`,
    /// bumps it to the top and refreshes `updated_at`.
    pub fn insert_or_bump(&self, tab_id: i64, content: &ClipboardContent) -> Result<ClipboardItem> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let content_hash = content.compute_hash();
        let kind = content.content_kind();
        let preview_text = content.preview_text(PREVIEW_MAX_CHARS);
        let byte_size = content.total_bytes();

        let item_id = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;

            let max_items: i64 = tx
                .query_row(
                    "SELECT max_items FROM tabs WHERE id = ?1",
                    params![tab_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(StorageError::TabNotFound(tab_id))?;

            let top_pos: i64 = tx.query_row(
                "SELECT COALESCE(MIN(position), 0) - 1 FROM items WHERE tab_id = ?1",
                params![tab_id],
                |r| r.get(0),
            )?;

            let existing_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM items WHERE tab_id = ?1 AND content_hash = ?2 LIMIT 1",
                    params![tab_id, content_hash],
                    |r| r.get(0),
                )
                .optional()?;

            let id = if let Some(id) = existing_id {
                tx.execute(
                    "UPDATE items SET position = ?1, updated_at = ?2 WHERE id = ?3",
                    params![top_pos, now_str, id],
                )?;
                id
            } else {
                tx.execute(
                    "INSERT INTO items (tab_id, position, content_hash, kind, preview_text, byte_size, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        tab_id,
                        top_pos,
                        content_hash,
                        kind.as_str(),
                        preview_text,
                        byte_size as i64,
                        now_str,
                        now_str,
                    ],
                )?;
                let new_id = tx.last_insert_rowid();

                for (mime, bytes) in &content.formats {
                    if BlobStore::should_externalize(mime, bytes) {
                        let blob_hash = self.blobs.put(bytes)?;
                        tx.execute(
                            "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash)
                             VALUES (?1, ?2, NULL, ?3)",
                            params![new_id, mime, blob_hash],
                        )?;
                    } else {
                        tx.execute(
                            "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash)
                             VALUES (?1, ?2, ?3, NULL)",
                            params![new_id, mime, bytes],
                        )?;
                    }
                }

                // Enforce max_items retention limit.
                tx.execute(
                    "DELETE FROM items
                     WHERE id IN (
                         SELECT id FROM items
                         WHERE tab_id = ?1
                         ORDER BY position ASC, id DESC
                         LIMIT -1 OFFSET ?2
                     )",
                    params![tab_id, max_items],
                )?;

                new_id
            };

            tx.commit()?;
            id
        };

        let _ = self.prune_unreferenced_blobs();
        self.get_item(item_id)?
            .ok_or(StorageError::ItemNotFound(item_id))
    }

    pub fn list_items(&self, tab_id: i64, limit: usize) -> Result<Vec<ClipboardItem>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, tab_id, position, content_hash, kind, preview_text, byte_size, created_at, updated_at
             FROM items
             WHERE tab_id = ?1
             ORDER BY position ASC, id DESC
             LIMIT ?2",
        )?;

        let rows = stmt
            .query_map(params![tab_id, limit as i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut items = Vec::with_capacity(rows.len());
        for (
            id,
            tab_id,
            position,
            content_hash,
            kind_str,
            preview_text,
            byte_size,
            created_str,
            updated_str,
        ) in rows
        {
            let formats = self.load_formats(&conn, id)?;
            items.push(ClipboardItem {
                id,
                tab_id,
                position,
                content_hash,
                kind: ContentKind::from_db_str(&kind_str),
                preview_text,
                byte_size: byte_size as usize,
                formats,
                created_at: parse_timestamp(&created_str),
                updated_at: parse_timestamp(&updated_str),
            });
        }
        Ok(items)
    }

    pub fn get_item(&self, item_id: i64) -> Result<Option<ClipboardItem>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT id, tab_id, position, content_hash, kind, preview_text, byte_size, created_at, updated_at
                 FROM items
                 WHERE id = ?1",
                params![item_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            id,
            tab_id,
            position,
            content_hash,
            kind_str,
            preview_text,
            byte_size,
            created_str,
            updated_str,
        )) = row
        else {
            return Ok(None);
        };

        let formats = self.load_formats(&conn, id)?;
        Ok(Some(ClipboardItem {
            id,
            tab_id,
            position,
            content_hash,
            kind: ContentKind::from_db_str(&kind_str),
            preview_text,
            byte_size: byte_size as usize,
            formats,
            created_at: parse_timestamp(&created_str),
            updated_at: parse_timestamp(&updated_str),
        }))
    }

    pub fn update_item_text(&self, item_id: i64, new_text: &str) -> Result<ClipboardItem> {
        let updated_content = ClipboardContent::from_text(new_text);
        let content_hash = updated_content.compute_hash();
        let preview = updated_content.preview_text(PREVIEW_MAX_CHARS);
        let byte_size = updated_content.total_bytes();
        let now_str = Utc::now().to_rfc3339();

        {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let affected = tx.execute(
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
            if affected == 0 {
                return Err(StorageError::ItemNotFound(item_id));
            }
            tx.execute(
                "DELETE FROM item_formats WHERE item_id = ?1",
                params![item_id],
            )?;

            let bytes = new_text.as_bytes();
            if BlobStore::should_externalize(MIME_TEXT_PLAIN, bytes) {
                let hash = self.blobs.put(bytes)?;
                tx.execute(
                    "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash)
                     VALUES (?1, ?2, NULL, ?3)",
                    params![item_id, MIME_TEXT_PLAIN, hash],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO item_formats (item_id, mime_type, inline_data, blob_hash)
                     VALUES (?1, ?2, ?3, NULL)",
                    params![item_id, MIME_TEXT_PLAIN, bytes],
                )?;
            }
            tx.commit()?;
        }

        let _ = self.prune_unreferenced_blobs();
        self.get_item(item_id)?
            .ok_or(StorageError::ItemNotFound(item_id))
    }

    pub fn delete_item(&self, item_id: i64) -> Result<()> {
        {
            let conn = self.lock()?;
            conn.execute("DELETE FROM items WHERE id = ?1", params![item_id])?;
        }
        let _ = self.prune_unreferenced_blobs();
        Ok(())
    }

    pub fn clear_tab(&self, tab_id: i64) -> Result<()> {
        {
            let conn = self.lock()?;
            conn.execute("DELETE FROM items WHERE tab_id = ?1", params![tab_id])?;
        }
        let _ = self.prune_unreferenced_blobs();
        Ok(())
    }

    /// Moves an item up (`delta < 0`) or down (`delta > 0`) by swapping positions with its neighbor.
    pub fn move_item_order(&self, item_id: i64, delta: isize) -> Result<bool> {
        if delta == 0 {
            return Ok(false);
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let current: Option<(i64, i64)> = tx
            .query_row(
                "SELECT tab_id, position FROM items WHERE id = ?1",
                params![item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((tab_id, current_pos)) = current else {
            return Err(StorageError::ItemNotFound(item_id));
        };

        let neighbor: Option<(i64, i64)> = if delta < 0 {
            tx.query_row(
                "SELECT id, position FROM items
                 WHERE tab_id = ?1 AND position < ?2
                 ORDER BY position DESC, id ASC
                 LIMIT 1",
                params![tab_id, current_pos],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        } else {
            tx.query_row(
                "SELECT id, position FROM items
                 WHERE tab_id = ?1 AND position > ?2
                 ORDER BY position ASC, id DESC
                 LIMIT 1",
                params![tab_id, current_pos],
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

    pub fn move_item_to_tab(&self, item_id: i64, target_tab_id: i64) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM tabs WHERE id = ?1",
                params![target_tab_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            return Err(StorageError::TabNotFound(target_tab_id));
        }

        let top_pos: i64 = tx.query_row(
            "SELECT COALESCE(MIN(position), 0) - 1 FROM items WHERE tab_id = ?1",
            params![target_tab_id],
            |r| r.get(0),
        )?;

        let affected = tx.execute(
            "UPDATE items SET tab_id = ?1, position = ?2, updated_at = ?3 WHERE id = ?4",
            params![target_tab_id, top_pos, Utc::now().to_rfc3339(), item_id],
        )?;
        if affected == 0 {
            return Err(StorageError::ItemNotFound(item_id));
        }
        tx.commit()?;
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

    fn load_formats(&self, conn: &Connection, item_id: i64) -> Result<BTreeMap<String, Vec<u8>>> {
        let mut stmt = conn.prepare(
            "SELECT mime_type, inline_data, blob_hash
             FROM item_formats
             WHERE item_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![item_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut formats = BTreeMap::new();
        for (mime, inline_data, blob_hash) in rows {
            if let Some(bytes) = inline_data {
                formats.insert(mime, bytes);
            } else if let Some(hash) = blob_hash {
                match self.blobs.get(&hash) {
                    Ok(bytes) => {
                        formats.insert(mime, bytes);
                    }
                    Err(err) => {
                        warn!(%hash, %mime, error = %err, "missing blob for clipboard item");
                    }
                }
            }
        }
        Ok(formats)
    }
}

fn parse_timestamp(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw).map_or_else(|_| Utc::now(), |dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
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

        // Re-inserting "first" bumps it to top instead of creating a duplicate.
        let a_bumped = store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("first"))
            .unwrap();
        assert_eq!(a.id, a_bumped.id);

        let items = store.list_items(tab.id, 10).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].primary_text().as_deref(), Some("first"));
        assert_eq!(items[1].primary_text().as_deref(), Some("third"));
        assert_eq!(items[2].primary_text().as_deref(), Some("second"));

        // Inserting a 4th item evicts the oldest ("second") because max_items = 3.
        store
            .insert_or_bump(tab.id, &ClipboardContent::from_text("fourth"))
            .unwrap();
        let items = store.list_items(tab.id, 10).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].primary_text().as_deref(), Some("fourth"));
        assert_eq!(items[2].primary_text().as_deref(), Some("third"));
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

        // Blob file exists on disk.
        let blobs_before = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(blobs_before, 1);

        // Deleting item prunes its blob file.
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

        // item2 is at top; move item2 down.
        assert!(store.move_item_order(item2.id, 1).unwrap());
        let list = store.list_items(default_tab.id, 10).unwrap();
        assert_eq!(list[0].id, item1.id);
        assert_eq!(list[1].id, item2.id);

        // Edit item1 text.
        let edited = store.update_item_text(item1.id, "one edited").unwrap();
        assert_eq!(edited.primary_text().as_deref(), Some("one edited"));

        // Move item1 to Work tab.
        store.move_item_to_tab(item1.id, work.id).unwrap();
        assert_eq!(store.list_items(work.id, 10).unwrap().len(), 1);
        assert_eq!(store.list_items(default_tab.id, 10).unwrap().len(), 1);

        // Cannot delete default tab, can delete Work tab.
        assert!(matches!(
            store.delete_tab(default_tab.id),
            Err(StorageError::CannotDeleteDefaultTab)
        ));
        store.delete_tab(work.id).unwrap();
        assert_eq!(store.list_tabs().unwrap().len(), 1);
    }
}
