// SPDX-License-Identifier: GPL-3.0-or-later

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Result;

/// Threshold above which payloads are stored on disk rather than inline in `SQLite`.
pub const INLINE_THRESHOLD_BYTES: usize = 64 * 1024;

/// Content-addressed blob storage on disk keyed by BLAKE3 hex hash.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    #[must_use]
    pub fn should_externalize(mime_type: &str, bytes: &[u8]) -> bool {
        mime_type.starts_with("image/") || bytes.len() >= INLINE_THRESHOLD_BYTES
    }

    /// Writes bytes to disk if not already present, returning its BLAKE3 hash.
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let path = self.blob_path(&hash);
        if !path.exists() {
            let tmp = self.root.join(format!("{hash}.tmp"));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &path)?;
        }
        Ok(hash)
    }

    pub fn get(&self, hash: &str) -> Result<Vec<u8>> {
        let path = self.blob_path(hash);
        Ok(fs::read(path)?)
    }

    /// Deletes any `.bin` files in `root` whose hash is not in `referenced_hashes`.
    pub fn prune(&self, referenced_hashes: &HashSet<String>) -> Result<usize> {
        let mut removed = 0usize;
        if !self.root.exists() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if !referenced_hashes.contains(stem) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn blob_path(&self, hash: &str) -> PathBuf {
        self.root.join(format!("{hash}.bin"))
    }
}
