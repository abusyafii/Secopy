// SPDX-License-Identifier: GPL-3.0-or-later

use keyring::{Entry, Error as KeyringErr};
use secopy_core::APP_ID;
use tracing::{debug, warn};
use zeroize::Zeroizing;

use crate::error::{CryptoError, Result};

const KEYRING_USER: &str = "vault-master-passphrase";

/// Wrapper around the native OS keyring (Secret Service on Linux, Keychain on macOS,
/// Credential Manager on Windows).
#[derive(Debug, Clone)]
pub struct KeyringStore {
    service: String,
    username: String,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self {
            service: APP_ID.to_string(),
            username: KEYRING_USER.to_string(),
        }
    }
}

impl KeyringStore {
    #[must_use]
    pub fn new(service: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            username: username.into(),
        }
    }

    pub fn store_passphrase(&self, passphrase: &str) -> Result<()> {
        let entry = Entry::new(&self.service, &self.username)
            .map_err(|e| CryptoError::Keyring(e.to_string()))?;
        entry
            .set_password(passphrase)
            .map_err(|e| CryptoError::Keyring(e.to_string()))?;
        debug!(service = %self.service, "stored vault passphrase in OS keyring");
        Ok(())
    }

    pub fn load_passphrase(&self) -> Result<Option<Zeroizing<String>>> {
        let entry = Entry::new(&self.service, &self.username)
            .map_err(|e| CryptoError::Keyring(e.to_string()))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(KeyringErr::NoEntry) => Ok(None),
            Err(err) => {
                warn!(error = %err, "OS keyring unavailable when loading passphrase");
                Err(CryptoError::Keyring(err.to_string()))
            }
        }
    }

    pub fn delete_passphrase(&self) -> Result<()> {
        let entry = Entry::new(&self.service, &self.username)
            .map_err(|e| CryptoError::Keyring(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringErr::NoEntry) => Ok(()),
            Err(err) => Err(CryptoError::Keyring(err.to_string())),
        }
    }
}
