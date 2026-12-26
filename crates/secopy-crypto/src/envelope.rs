// SPDX-License-Identifier: GPL-3.0-or-later

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::{CryptoError, Result};

const DEK_LEN: usize = 32;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const WRAP_AAD: &[u8] = b"secopy-vault-dek-v1";

// Balanced Argon2id parameters (64 MiB memory, 3 iterations, 1 lane).
const DEFAULT_ARGON2_M_COST: u32 = 64 * 1024;
const DEFAULT_ARGON2_T_COST: u32 = 3;
const DEFAULT_ARGON2_P_COST: u32 = 1;

/// 256-bit symmetric key that automatically wipes itself from memory on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
struct SecretKey([u8; DEK_LEN]);

/// Metadata persisted in `SQLite` to unlock the vault without storing plaintext keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEnvelope {
    pub salt: [u8; SALT_LEN],
    pub kek_nonce: [u8; NONCE_LEN],
    pub wrapped_dek: Vec<u8>,
    pub argon2_m_cost: u32,
    pub argon2_t_cost: u32,
    pub argon2_p_cost: u32,
}

/// AEAD ciphertext bundle (12-byte random nonce + AES-256-GCM ciphertext with 16-byte tag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedBlob {
    pub nonce: [u8; NONCE_LEN],
    pub ciphertext: Vec<u8>,
}

/// Active unlocked vault session holding the decrypted DEK in zeroized RAM.
#[derive(Clone)]
pub struct VaultSession {
    dek: SecretKey,
}

impl VaultSession {
    /// Generates a new random 256-bit DEK and wraps it with a KEK derived from `passphrase`.
    pub fn initialize(passphrase: &str) -> Result<(VaultEnvelope, Self)> {
        Self::initialize_with_params(
            passphrase,
            DEFAULT_ARGON2_M_COST,
            DEFAULT_ARGON2_T_COST,
            DEFAULT_ARGON2_P_COST,
        )
    }

    pub fn initialize_with_params(
        passphrase: &str,
        m_cost: u32,
        t_cost: u32,
        p_cost: u32,
    ) -> Result<(VaultEnvelope, Self)> {
        if passphrase.is_empty() {
            return Err(CryptoError::EmptyPassphrase);
        }

        let mut dek_bytes = [0u8; DEK_LEN];
        OsRng.fill_bytes(&mut dek_bytes);
        let session = Self {
            dek: SecretKey(dek_bytes),
        };
        dek_bytes.zeroize();

        let envelope = session.wrap_with_params(passphrase, m_cost, t_cost, p_cost)?;
        Ok((envelope, session))
    }

    /// Derives the KEK from `passphrase` and unwraps the DEK from `envelope`.
    pub fn unlock(envelope: &VaultEnvelope, passphrase: &str) -> Result<Self> {
        if passphrase.is_empty() {
            return Err(CryptoError::EmptyPassphrase);
        }

        let kek = derive_kek(
            passphrase,
            &envelope.salt,
            envelope.argon2_m_cost,
            envelope.argon2_t_cost,
            envelope.argon2_p_cost,
        )?;

        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&kek.0));
        let nonce = Nonce::from_slice(&envelope.kek_nonce);
        let mut plaintext = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &envelope.wrapped_dek,
                    aad: WRAP_AAD,
                },
            )
            .map_err(|_| CryptoError::AuthenticationFailed)?;

        if plaintext.len() != DEK_LEN {
            plaintext.zeroize();
            return Err(CryptoError::AuthenticationFailed);
        }

        let mut dek_bytes = [0u8; DEK_LEN];
        dek_bytes.copy_from_slice(&plaintext);
        plaintext.zeroize();

        Ok(Self {
            dek: SecretKey(dek_bytes),
        })
    }

    /// Re-wraps the existing DEK under a new passphrase (no item re-encryption required).
    pub fn rewrap(&self, new_passphrase: &str) -> Result<VaultEnvelope> {
        if new_passphrase.is_empty() {
            return Err(CryptoError::EmptyPassphrase);
        }
        self.wrap_with_params(
            new_passphrase,
            DEFAULT_ARGON2_M_COST,
            DEFAULT_ARGON2_T_COST,
            DEFAULT_ARGON2_P_COST,
        )
    }

    /// Encrypts arbitrary plaintext bytes using AES-256-GCM with optional associated data `aad`.
    pub fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<EncryptedBlob> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce_bytes);

        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.dek.0));
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|e| CryptoError::EncryptionFailed(e.to_string()))?;

        Ok(EncryptedBlob {
            nonce: nonce_bytes,
            ciphertext,
        })
    }

    /// Decrypts and authenticates an `EncryptedBlob` with the matching associated data `aad`.
    pub fn decrypt(&self, blob: &EncryptedBlob, aad: &[u8]) -> Result<Vec<u8>> {
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.dek.0));
        cipher
            .decrypt(
                Nonce::from_slice(&blob.nonce),
                Payload {
                    msg: &blob.ciphertext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::AuthenticationFailed)
    }

    fn wrap_with_params(
        &self,
        passphrase: &str,
        m_cost: u32,
        t_cost: u32,
        p_cost: u32,
    ) -> Result<VaultEnvelope> {
        let mut salt = [0u8; SALT_LEN];
        let mut kek_nonce = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut salt);
        OsRng.fill_bytes(&mut kek_nonce);

        let kek = derive_kek(passphrase, &salt, m_cost, t_cost, p_cost)?;
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&kek.0));
        let wrapped_dek = cipher
            .encrypt(
                Nonce::from_slice(&kek_nonce),
                Payload {
                    msg: &self.dek.0,
                    aad: WRAP_AAD,
                },
            )
            .map_err(|e| CryptoError::EncryptionFailed(e.to_string()))?;

        Ok(VaultEnvelope {
            salt,
            kek_nonce,
            wrapped_dek,
            argon2_m_cost: m_cost,
            argon2_t_cost: t_cost,
            argon2_p_cost: p_cost,
        })
    }
}

fn derive_kek(
    passphrase: &str,
    salt: &[u8; SALT_LEN],
    m_cost: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<SecretKey> {
    let params = Params::new(m_cost, t_cost, p_cost, Some(DEK_LEN))
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);

    let mut out = [0u8; DEK_LEN];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| CryptoError::KeyDerivation(e.to_string()))?;

    let key = SecretKey(out);
    out.zeroize();
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use light Argon2 parameters in unit tests so `cargo test` completes instantaneously.
    const TEST_M_COST: u32 = 8 * 1024;
    const TEST_T_COST: u32 = 1;
    const TEST_P_COST: u32 = 1;

    #[test]
    fn envelope_encrypt_decrypt_and_rewrap() {
        let (envelope, session) =
            VaultSession::initialize_with_params("hunter2!", TEST_M_COST, TEST_T_COST, TEST_P_COST)
                .unwrap();

        let aad = b"tab:2|mime:text/plain";
        let blob = session.encrypt(b"top secret api key", aad).unwrap();
        assert_ne!(blob.ciphertext, b"top secret api key");

        // Wrong passphrase fails authentication.
        assert!(matches!(
            VaultSession::unlock(&envelope, "wrong-password"),
            Err(CryptoError::AuthenticationFailed)
        ));

        // Correct passphrase unlocks and decrypts.
        let unlocked = VaultSession::unlock(&envelope, "hunter2!").unwrap();
        let plain = unlocked.decrypt(&blob, aad).unwrap();
        assert_eq!(plain, b"top secret api key");

        // Wrong AAD fails authentication.
        assert!(matches!(
            unlocked.decrypt(&blob, b"tab:99|mime:text/plain"),
            Err(CryptoError::AuthenticationFailed)
        ));

        // Re-wrapping changes passphrase while keeping existing ciphertexts readable.
        let new_env = unlocked
            .wrap_with_params("new-strong-pass!", TEST_M_COST, TEST_T_COST, TEST_P_COST)
            .unwrap();
        let re_unlocked = VaultSession::unlock(&new_env, "new-strong-pass!").unwrap();
        assert_eq!(
            re_unlocked.decrypt(&blob, aad).unwrap(),
            b"top secret api key"
        );
    }
}
