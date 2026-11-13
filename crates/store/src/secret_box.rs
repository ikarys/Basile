//! AES-256-GCM sealing for short secrets stored in Postgres.

use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::{Engine, engine::general_purpose::STANDARD};

/// Seals short secrets (API keys) for storage. Built from the `SECRETS_KEY` environment value.
#[derive(Clone)]
pub struct SecretBox {
    cipher: Aes256Gcm,
}

impl fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBox(<redacted>)")
    }
}

/// Why a secret could not be read or the key could not be loaded.
#[derive(Debug, PartialEq, Eq)]
pub enum SecretError {
    /// `SECRETS_KEY` is not 32 bytes of standard base64.
    BadKey,
    /// Wrong key, tampered value, other row, or unknown format.
    Undecryptable,
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadKey => f.write_str("SECRETS_KEY must be 32 bytes in base64"),
            Self::Undecryptable => f.write_str("stored secret cannot be decrypted"),
        }
    }
}

impl std::error::Error for SecretError {}

impl SecretBox {
    /// `encoded` is 32 bytes in standard base64. Errors name the problem, never echo the value.
    pub fn from_base64(encoded: &str) -> Result<Self, SecretError> {
        let key_bytes = STANDARD.decode(encoded).map_err(|_| SecretError::BadKey)?;
        let key_bytes: [u8; 32] = key_bytes.try_into().map_err(|_| SecretError::BadKey)?;
        let key = Key::<Aes256Gcm>::from(key_bytes);
        Ok(Self {
            cipher: Aes256Gcm::new(&key),
        })
    }

    /// `1u8 || nonce(12 bytes) || ciphertext+tag`. `bound_to` is the associated data (the row id),
    /// so a ciphertext copied to another row does not open.
    pub fn seal(&self, bound_to: &str, plaintext: &str) -> Vec<u8> {
        let nonce_bytes = rand::random::<[u8; 12]>();
        let nonce = Nonce::from(nonce_bytes);
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: bound_to.as_bytes(),
                },
            )
            .expect("AES-GCM encryption of in-memory buffers cannot fail");
        let mut sealed = Vec::with_capacity(1 + 12 + ciphertext.len());
        sealed.push(1);
        sealed.extend_from_slice(&nonce_bytes);
        sealed.extend_from_slice(&ciphertext);
        sealed
    }

    /// Reverse of `seal`; fails on a wrong key, a tampered value, another `bound_to`,
    /// an unknown version byte or a value shorter than 1 + 12 + 16 bytes.
    pub fn open(&self, bound_to: &str, sealed: &[u8]) -> Result<String, SecretError> {
        const MIN_LEN: usize = 1 + 12 + 16;
        if sealed.len() < MIN_LEN || sealed[0] != 1 {
            return Err(SecretError::Undecryptable);
        }
        let nonce_bytes: [u8; 12] = sealed[1..13].try_into().expect("length checked above");
        let nonce = Nonce::from(nonce_bytes);
        let plaintext = self
            .cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: &sealed[13..],
                    aad: bound_to.as_bytes(),
                },
            )
            .map_err(|_| SecretError::Undecryptable)?;
        String::from_utf8(plaintext).map_err(|_| SecretError::Undecryptable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_for(byte: u8) -> SecretBox {
        let key = [byte; 32];
        SecretBox::from_base64(&STANDARD.encode(key)).unwrap()
    }

    #[test]
    fn round_trip() {
        let box_ = box_for(7);
        let sealed = box_.seal("row", "secret");
        assert_eq!(box_.open("row", &sealed).unwrap(), "secret");
        assert_ne!(sealed, box_.seal("row", "secret"));
    }

    #[test]
    fn tampered_value_is_refused() {
        let box_ = box_for(7);
        let mut sealed = box_.seal("row", "secret");
        sealed[13] ^= 0xff;
        assert_eq!(box_.open("row", &sealed), Err(SecretError::Undecryptable));
    }

    #[test]
    fn wrong_key_is_refused() {
        let sealed = box_for(7).seal("row", "secret");
        assert_eq!(
            box_for(8).open("row", &sealed),
            Err(SecretError::Undecryptable)
        );
    }

    #[test]
    fn value_bound_to_another_row_is_refused() {
        let box_ = box_for(7);
        let sealed = box_.seal("grafana", "secret");
        assert_eq!(box_.open("loki", &sealed), Err(SecretError::Undecryptable));
    }

    #[test]
    fn bad_key_is_refused() {
        assert_eq!(
            SecretBox::from_base64("short").err(),
            Some(SecretError::BadKey)
        );
        let sixteen = STANDARD.encode([0u8; 16]);
        assert_eq!(
            SecretBox::from_base64(&sixteen).err(),
            Some(SecretError::BadKey)
        );
        assert_eq!(
            SecretBox::from_base64("!!!").err(),
            Some(SecretError::BadKey)
        );
    }

    #[test]
    fn short_or_unknown_version_is_refused() {
        let box_ = box_for(7);
        assert_eq!(box_.open("row", &[]), Err(SecretError::Undecryptable));
        let mut sealed = box_.seal("row", "secret");
        sealed[0] = 2;
        assert_eq!(box_.open("row", &sealed), Err(SecretError::Undecryptable));
    }
}
