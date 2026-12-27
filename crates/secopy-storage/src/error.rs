// SPDX-License-Identifier: GPL-3.0-or-later

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("crypto error: {0}")]
    Crypto(#[from] secopy_crypto::CryptoError),

    #[error("storage mutex poisoned")]
    LockPoisoned,

    #[error("tab not found: {0}")]
    TabNotFound(i64),

    #[error("item not found: {0}")]
    ItemNotFound(i64),

    #[error("cannot delete default tab")]
    CannotDeleteDefaultTab,

    #[error("invalid tab name: {0}")]
    InvalidTabName(String),

    #[error("tab already exists: {0}")]
    DuplicateTabName(String),

    #[error("vault is locked; unlock the vault first")]
    VaultLocked,

    #[error("vault is not initialized yet")]
    VaultNotInitialized,

    #[error("invalid tag: {0}")]
    InvalidTag(String),

    #[error("folder sync is disabled for encrypted tabs to prevent plaintext leakage")]
    CannotSyncEncryptedTab,

    #[error("sync directory is not configured for tab {0}")]
    SyncDirNotConfigured(i64),
}

pub type Result<T> = std::result::Result<T, StorageError>;
