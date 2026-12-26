// SPDX-License-Identifier: GPL-3.0-or-later

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("passphrase cannot be empty")]
    EmptyPassphrase,

    #[error("invalid passphrase or corrupted vault data")]
    AuthenticationFailed,

    #[error("key derivation failed: {0}")]
    KeyDerivation(String),

    #[error("encryption failed: {0}")]
    EncryptionFailed(String),

    #[error("OS keyring error: {0}")]
    Keyring(String),
}

pub type Result<T> = std::result::Result<T, CryptoError>;
