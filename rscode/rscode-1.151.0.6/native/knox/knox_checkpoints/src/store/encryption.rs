// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Encrypted blobs: `KNXE`, version, flags, nonce (12), tag (16), AES-256-GCM ciphertext.

use aes_gcm::aead::AeadInOut;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, Tag};
use anyhow::anyhow;
use knox_util::crypto;
use std::fmt;

/// The key's name in the secret store of the system, where it is saved as hex. It is never written to a workspace.
pub const SECRET_ID: &str = "knox.checkpoints.encryptAtRest";

const MAGIC: &[u8] = b"KNXE";
const VERSION: u8 = 1;
const FLAG_GZIP: u8 = 1;
const NONCE_AT: usize = MAGIC.len() + 2;
const TAG_AT: usize = NONCE_AT + 12;
const DATA_AT: usize = TAG_AT + 16;

#[derive(Clone, PartialEq, Eq)]
pub struct Key(pub [u8; 32]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    pub fn generate() -> anyhow::Result<Self> {
        Ok(Self(random()?))
    }

    /// `None` for anything that is not 32 bytes of hex.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let mut key = [0; 32];
        if hex.len() != 64 || !hex.is_ascii() {
            return None;
        }
        for (at, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[at * 2..at * 2 + 2], 16).ok()?;
        }
        Some(Self(key))
    }

    pub fn to_hex(&self) -> String {
        crypto::hex(&self.0)
    }
}

/// Bytes from the system's random generator.
pub fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("no random numbers: {error}"))?;
    Ok(bytes)
}

/// Encryption problems, which a restore reports for all files at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncryptionError {
    /// There is no key; the text says why.
    MissingKey(&'static str),
    WrongKey,
    UnknownVersion(u8),
}

impl EncryptionError {
    pub const NO_KEY: Self = Self::MissingKey("Checkpoint encryption key is unavailable.");
    pub const NO_KEY_TO_READ: Self = Self::MissingKey("Checkpoint encryption key is unavailable. Restore cannot decrypt blobs.");
}

impl fmt::Display for EncryptionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey(message) => f.write_str(message),
            Self::WrongKey => f.write_str("Failed to decrypt checkpoint blob. The encryption key is missing or incorrect."),
            Self::UnknownVersion(version) => write!(f, "Failed to decrypt checkpoint blob: unsupported encryption version {version}."),
        }
    }
}

impl std::error::Error for EncryptionError {}

pub fn encrypt(payload: &[u8], key: &Key, gzipped: bool) -> anyhow::Result<Vec<u8>> {
    let nonce: [u8; 12] = random()?;
    let mut out = Vec::with_capacity(DATA_AT + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&[VERSION, if gzipped { FLAG_GZIP } else { 0 }]);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&[0; 16]);
    out.extend_from_slice(payload);
    let tag = Aes256Gcm::new(&key.0.into())
        .encrypt_inout_detached(&Nonce::from(nonce), b"", (&mut out[DATA_AT..]).into())
        .map_err(|_| anyhow!("the blob is too large to encrypt"))?;
    out[TAG_AT..DATA_AT].copy_from_slice(&tag);
    Ok(out)
}

/// The payload and whether it is gzipped.
pub fn decrypt(mut encrypted: Vec<u8>, key: Option<&Key>) -> Result<(Vec<u8>, bool), EncryptionError> {
    if !encrypted.starts_with(MAGIC) || encrypted.len() < DATA_AT {
        return Err(EncryptionError::WrongKey);
    }
    let key = key.ok_or(EncryptionError::NO_KEY_TO_READ)?;
    if encrypted[4] != VERSION {
        return Err(EncryptionError::UnknownVersion(encrypted[4]));
    }
    let gzipped = encrypted[5] & FLAG_GZIP != 0;
    let mut payload = encrypted.split_off(DATA_AT);
    let (nonce, tag) = encrypted[NONCE_AT..].split_at(TAG_AT - NONCE_AT);
    let (Ok(nonce), Ok(tag)) = (<[u8; 12]>::try_from(nonce), <[u8; 16]>::try_from(tag)) else { return Err(EncryptionError::WrongKey) };
    Aes256Gcm::new(&key.0.into())
        .decrypt_inout_detached(&Nonce::from(nonce), b"", payload.as_mut_slice().into(), &Tag::from(tag))
        .map_err(|_| EncryptionError::WrongKey)?;
    Ok((payload, gzipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_come_back_and_are_marked_as_encrypted() {
        let key = Key::generate().unwrap();
        let payload = b"export const secret = 1;\n";
        for gzipped in [false, true] {
            let encrypted = encrypt(payload, &key, gzipped).unwrap();
            assert_eq!(&encrypted[..6], [b"KNXE".as_slice(), &[1, u8::from(gzipped)]].concat());
            assert_eq!(encrypted.len(), 34 + payload.len());
            assert!(!encrypted.windows(payload.len()).any(|window| window == payload));
            assert_eq!(decrypt(encrypted, Some(&key)), Ok((payload.to_vec(), gzipped)));
        }
    }

    /// Written with Node's `createCipheriv('aes-256-gcm')`.
    #[test]
    fn the_bytes_are_those_of_node() {
        let hex = "4b4e584501000102030405060708090a0b0c5165b20fffc357493c5448185d570d26de0498f1189ec24f8a50716ab5c6837df4d46a3a";
        let encrypted: Vec<u8> = (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect();
        assert_eq!(decrypt(encrypted, Some(&Key([7; 32]))), Ok((b"export const a = 1;\n".to_vec(), false)));
    }

    #[test]
    fn a_missing_key_is_not_a_damaged_file() {
        let encrypted = encrypt(b"hello", &Key::generate().unwrap(), true).unwrap();
        assert_eq!(decrypt(encrypted.clone(), None), Err(EncryptionError::NO_KEY_TO_READ));
        assert_eq!(decrypt(encrypted.clone(), Some(&Key::generate().unwrap())), Err(EncryptionError::WrongKey));
        let mut newer = encrypted.clone();
        newer[4] = 9;
        assert_eq!(decrypt(newer, Some(&Key([0; 32]))), Err(EncryptionError::UnknownVersion(9)));
        assert_eq!(decrypt(encrypted[..20].to_vec(), None), Err(EncryptionError::WrongKey));
    }

    #[test]
    fn keys_are_saved_as_hex() {
        let key = Key::generate().unwrap();
        assert_ne!(key, Key::generate().unwrap());
        assert_eq!(Key::from_hex(&key.to_hex()), Some(key));
        for bad in ["", "abc", &"zz".repeat(32), &"é".repeat(32)] {
            assert_eq!(Key::from_hex(bad), None);
        }
    }
}
