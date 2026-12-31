// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's secrets: one encrypted file each, with the key in the system's keychain (`host/stubs/SecretStorage.ts`). The
//! files of 2.x stay readable. A Linux without a keychain has the key in a file that only the user can read: Electron,
//! which 2.x ran on, kept it in a readable file there too (`basic_text`), and a sign-in must outlast the app.

use crate::Editor;
use aes_gcm::aead::array::typenum::U16;
use aes_gcm::aead::{Aead, KeyInit, Nonce};
use aes_gcm::{AesGcm, aes::Aes256};
use anyhow::{Context, Result, anyhow, bail};
use knox_util::log::Logger;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Node's `aes-256-gcm` with an IV of 16 bytes.
type Cipher = AesGcm<Aes256, U16>;

const KEY_NAME: &str = "dev.knoxchat.knoxchat";
const KEY_FILE: &str = "secret.key";
const KEY_LENGTH: usize = 32;
const LOG: Logger = Logger("secrets");
/// 2.x wrote a salt that it never used.
const SALT_LENGTH: usize = 64;
const IV_LENGTH: usize = 16;
const TAG_LENGTH: usize = 16;

pub struct SecretStorage {
    folder: PathBuf,
    editor: Arc<dyn Editor>,
    /// Held while the key is created, so that two secrets stored at once agree on it.
    key: Mutex<Option<Vec<u8>>>,
}

impl SecretStorage {
    /// `folder` is the extension's folder below `globalStorage`.
    pub fn new(folder: PathBuf, editor: Arc<dyn Editor>) -> Self {
        Self { folder, editor, key: Mutex::new(None) }
    }

    pub async fn get(&self, name: &str) -> Result<Option<String>> {
        let data = match tokio::fs::read(self.path(name)).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            data => data.with_context(|| format!("Cannot read the secret {name}"))?,
        };
        // Without the key in the keychain the file is lost, and a new key would not open it either.
        let Some(cipher) = self.cipher(false).await? else { bail!("The key of the secret {name} is missing in the system's keychain") };
        open(&cipher, &data).with_context(|| format!("Cannot decrypt the secret {name}")).map(Some)
    }

    /// An empty value deletes the secret.
    pub async fn store(&self, name: &str, value: &str) -> Result<()> {
        let path = self.path(name);
        if value.is_empty() {
            return match tokio::fs::remove_file(&path).await {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        }
        let cipher = self.cipher(true).await?.context("The key was just created")?;
        let data = seal(&cipher, value)?;
        tokio::fs::create_dir_all(&self.folder).await?;
        tokio::task::spawn_blocking(move || knox_util::atomic::write_with_mode(&path, &data, Some(0o600))).await??;
        Ok(())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{}.bin", name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")))
    }

    async fn cipher(&self, create: bool) -> Result<Option<Cipher>> {
        let mut known = self.key.lock().await;
        if known.is_none() {
            *known = match self.stored_key().await? {
                Some(key) => Some(from_hex(&key).context("The key of Knox's secrets is damaged")?),
                None if !create => None,
                None => {
                    let key = random::<KEY_LENGTH>()?.to_vec();
                    self.store_key(&knox_util::crypto::hex(&key)).await?;
                    Some(key)
                }
            };
        }
        known.as_deref().map(|key| Cipher::new_from_slice(key).map_err(|_| anyhow!("The key of Knox's secrets is damaged"))).transpose()
    }
}

impl SecretStorage {
    async fn stored_key(&self) -> Result<Option<String>> {
        match self.editor.secret(KEY_NAME).await {
            Ok(Some(key)) if !key.is_empty() => return Ok(Some(key)),
            Ok(_) => {}
            Err(error) => LOG.warn(format!("The system's keychain cannot be read: {error:#}")),
        }
        match tokio::fs::read_to_string(self.folder.join(KEY_FILE)).await {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            key => Ok(Some(key?.trim().to_string())),
        }
    }

    async fn store_key(&self, key: &str) -> Result<()> {
        let Err(error) = self.editor.set_secret(KEY_NAME, key).await else { return Ok(()) };
        LOG.warn(format!("The system's keychain cannot be written, the key goes to {KEY_FILE}: {error:#}"));
        tokio::fs::create_dir_all(&self.folder).await?;
        Ok(knox_util::atomic::write_with_mode(&self.folder.join(KEY_FILE), key, Some(0o600))?)
    }
}

fn seal(cipher: &Cipher, value: &str) -> Result<Vec<u8>> {
    let (salt, iv) = (random::<SALT_LENGTH>()?, random::<IV_LENGTH>()?);
    let sealed = cipher.encrypt(&Nonce::<Cipher>::from(iv), value.as_bytes()).map_err(|_| anyhow!("Encryption failed"))?;
    let (text, tag) = sealed.split_at(sealed.len() - TAG_LENGTH);
    Ok([&salt, &iv[..], tag, text].concat())
}

fn open(cipher: &Cipher, data: &[u8]) -> Result<String> {
    let parts = data.split_at_checked(SALT_LENGTH).and_then(|(_, rest)| rest.split_first_chunk::<IV_LENGTH>());
    let (iv, rest) = parts.context("The file is too short")?;
    let (tag, text) = rest.split_at_checked(TAG_LENGTH).context("The file is too short")?;
    let value = cipher.decrypt(&Nonce::<Cipher>::from(*iv), [text, tag].concat().as_slice()).map_err(|_| anyhow!("The key does not fit"))?;
    Ok(String::from_utf8(value)?)
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("No random numbers: {error}"))?;
    Ok(bytes)
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.chars().map(|c| c.to_digit(16).map(|digit| digit as u8)).collect::<Option<_>>()?;
    (digits.len() == KEY_LENGTH * 2).then(|| digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeEditor;
    use knox_util::testing::TempDir;

    #[tokio::test]
    async fn keeps_secrets_in_encrypted_files() {
        let dir = TempDir::new("secrets");
        let editor = Arc::new(FakeEditor::default());
        let storage = SecretStorage::new(dir.path().into(), editor.clone());
        assert_eq!(storage.get("workos.sessions").await.unwrap(), None);
        storage.store("a/b:c", "värde").await.unwrap();
        let file = std::fs::read(dir.path().join("a_b_c.bin")).unwrap();
        assert_eq!(file.len(), SALT_LENGTH + IV_LENGTH + TAG_LENGTH + "värde".len());
        // Another start reads the key from the keychain.
        let storage = SecretStorage::new(dir.path().into(), editor.clone());
        assert_eq!(storage.get("a/b:c").await.unwrap().as_deref(), Some("värde"));
        storage.store("a/b:c", "").await.unwrap();
        assert_eq!(storage.get("a/b:c").await.unwrap(), None);
    }

    /// Written by Node with the code of 2.x: key 00 01 … 1f, the text "sample".
    #[tokio::test]
    async fn opens_a_file_of_2x() {
        let dir = TempDir::new("secrets-2x");
        let editor = Arc::new(FakeEditor::default());
        let key: Vec<u8> = (0..32).collect();
        editor.set_secret(KEY_NAME, &knox_util::crypto::hex(&key)).await.unwrap();
        std::fs::write(dir.path().join("token.bin"), include_bytes!("../tests/secret-2.x.bin")).unwrap();
        let storage = SecretStorage::new(dir.path().into(), editor);
        assert_eq!(storage.get("token").await.unwrap().as_deref(), Some("sample"));
    }

    #[tokio::test]
    async fn without_a_keychain_the_key_is_a_private_file() {
        let dir = TempDir::new("secrets-no-keychain");
        let editor = Arc::new(FakeEditor { no_keychain: true, ..Default::default() });
        SecretStorage::new(dir.path().into(), editor.clone()).store("token", "x").await.unwrap();
        #[cfg(unix)]
        for file in [KEY_FILE, "token.bin"] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(dir.path().join(file).metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(SecretStorage::new(dir.path().into(), editor).get("token").await.unwrap().as_deref(), Some("x"));
    }

    #[tokio::test]
    async fn a_lost_key_is_an_error_and_stays_lost() {
        let dir = TempDir::new("secrets-lost");
        SecretStorage::new(dir.path().into(), Arc::new(FakeEditor::default())).store("token", "x").await.unwrap();
        let editor = Arc::new(FakeEditor::default());
        let storage = SecretStorage::new(dir.path().into(), editor.clone());
        assert!(storage.get("token").await.unwrap_err().to_string().contains("keychain"));
        assert_eq!(editor.secret(KEY_NAME).await.unwrap(), None);
        // Signing in again replaces the file.
        storage.store("token", "y").await.unwrap();
        assert_eq!(storage.get("token").await.unwrap().as_deref(), Some("y"));
    }
}
