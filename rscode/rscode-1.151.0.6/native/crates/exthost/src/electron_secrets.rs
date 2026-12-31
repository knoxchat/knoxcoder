//! The secrets of KnoxCoder 2.x, which ran on Electron: `secret://<account>` items of application storage, encrypted by
//! `safeStorage` (Chromium's os_crypt). The first start of this version copies them into the system's secret store, where
//! [`MainThreadSecretState`] keeps secrets, so nobody has to sign in again. The items stay, as 2.x may still run.

use std::path::Path;
use std::sync::OnceLock;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit};
use serde_json::Value;

use crate::main_thread_secret_state::MainThreadSecretState;

const PREFIX: &str = "secret://";
/// In application storage once the copy is made.
const DONE: &str = "knox.electronSecretsImported";
/// Electron's name of the app, in the names of its key.
#[cfg(not(target_os = "windows"))]
const APP: &str = "KnoxCoder";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub copied: usize,
    /// Secrets that could not be read: the user has to sign in again for them.
    pub failed: usize,
}

/// The keys of os_crypt by the tag in front of what they encrypt.
#[derive(Default)]
struct Keys {
    v10: Option<Key>,
    /// Linux with a keyring.
    v11: Option<Key>,
}

enum Key {
    /// macOS and Linux.
    #[cfg_attr(target_os = "windows", allow(dead_code, reason = "macOS and Linux use it"))]
    Cbc([u8; 16]),
    #[cfg_attr(not(target_os = "windows"), allow(dead_code, reason = "Windows uses it"))]
    Gcm([u8; 32]),
}

impl Key {
    #[cfg(not(target_os = "windows"))]
    fn from_password(password: &[u8], iterations: u32) -> Key {
        let mut key = [0; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", iterations, &mut key);
        Key::Cbc(key)
    }

    fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        match self {
            Key::Cbc(key) => cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into()).decrypt_padded_vec::<Pkcs7>(data).ok(),
            Key::Gcm(key) => {
                let (nonce, data) = data.split_at_checked(12)?;
                Aes256Gcm::new(key.into()).decrypt(&Nonce::try_from(nonce).ok()?, data).ok()
            }
        }
    }
}

/// `EncryptionMainService.decrypt`: `stored` is the JSON of a Node `Buffer`.
fn decrypt(stored: &str, keys: &Keys) -> Option<String> {
    let stored: Value = serde_json::from_str(stored).ok()?;
    let data = stored["data"].as_array()?.iter().map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok())).collect::<Option<Vec<u8>>>()?;
    let key = match data.get(..3)? {
        b"v10" => keys.v10.as_ref()?,
        b"v11" => keys.v11.as_ref()?,
        _ => return None,
    };
    String::from_utf8(key.decrypt(&data[3..])?).ok()
}

/// Copies the secrets of 2.x once for the user data folder; later calls wait for the first and get its result.
pub fn import_once(user_data: &Path) -> Imported {
    static IMPORTED: OnceLock<Imported> = OnceLock::new();
    *IMPORTED.get_or_init(|| {
        let database = user_data.join("User/globalStorage/state.vscdb");
        if !database.exists() || storage::read_item(&database, DONE).is_some() {
            return Imported::default();
        }
        import(&database, user_data).unwrap_or_else(|error| {
            // Not marked as done: a locked keyring may be open at the next start.
            eprintln!("[secrets] the secrets of KnoxCoder 2.x were not copied: {error}");
            Imported::default()
        })
    })
}

fn import(database: &Path, user_data: &Path) -> Result<Imported, String> {
    let mut application = storage::Storage::open(database);
    let items: Vec<(String, String)> = application.items_with_prefix(PREFIX).map(|(key, value)| (key[PREFIX.len()..].to_owned(), value.clone())).collect();
    let mut imported = Imported::default();
    if !items.is_empty() {
        let keys = system_keys(user_data)?;
        let mut state = MainThreadSecretState::keychain().map_err(|error| error.to_string())?;
        imported = copy(&items, &keys, &mut state)?;
    }
    application.set(DONE, "true".to_owned());
    Ok(imported)
}

/// A secret this version already has wins: it is newer.
fn copy(items: &[(String, String)], keys: &Keys, state: &mut MainThreadSecretState) -> Result<Imported, String> {
    let mut imported = Imported::default();
    for (account, stored) in items {
        let Some(key) = serde_json::from_str::<Value>(account).ok() else { continue };
        // Secrets of the workbench itself, such as proxy passwords, have other keys and are asked for again.
        let (Some(extension), Some(name)) = (key["extensionId"].as_str(), key["key"].as_str()) else { continue };
        if state.read(extension, name)?.is_some() {
            continue;
        }
        match decrypt(stored, keys) {
            Some(secret) => match state.write(extension, name, &secret) {
                Ok(()) => imported.copied += 1,
                Err(error) => {
                    eprintln!("[secrets] a secret of {extension} was not copied: {error}");
                    imported.failed += 1;
                }
            },
            None => imported.failed += 1,
        }
    }
    Ok(imported)
}

/// Electron's Keychain item "KnoxCoder Safe Storage". macOS may ask the user to allow this.
#[cfg(target_os = "macos")]
fn system_keys(_user_data: &Path) -> Result<Keys, String> {
    use security_framework::item::{ItemClass, ItemSearchOptions, SearchResult};
    let found = ItemSearchOptions::new().class(ItemClass::generic_password()).service(&format!("{APP} Safe Storage")).load_data(true).limit(1).search().map_err(|error| error.to_string())?;
    let password = found.into_iter().find_map(|result| match result {
        SearchResult::Data(password) => Some(password),
        _ => None,
    });
    Ok(Keys { v10: password.map(|password| Key::from_password(&password, 1003)), v11: None })
}

/// `v10` has a fixed password, used without a keyring; the password of `v11` is in the Secret Service.
#[cfg(target_os = "linux")]
fn system_keys(_user_data: &Path) -> Result<Keys, String> {
    use futures::executor::block_on;
    let password = block_on(async {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        for item in keyring.search_items(&[("xdg:schema", "chrome_libsecret_os_crypt_password_v2")]).await? {
            if item.attributes().await?.get("application").is_some_and(|name| name.eq_ignore_ascii_case(APP)) {
                return Ok(Some(item.secret().await?.to_vec()));
            }
        }
        Ok::<_, oo7::Error>(None)
    })
    .map_err(|error| error.to_string())?;
    Ok(Keys { v10: Some(Key::from_password(b"peanuts", 1)), v11: password.map(|password| Key::from_password(&password, 1)) })
}

/// `Local State` holds a random key that DPAPI encrypts for the Windows account.
#[cfg(target_os = "windows")]
fn system_keys(user_data: &Path) -> Result<Keys, String> {
    use base64::Engine;
    let state = std::fs::read_to_string(user_data.join("Local State")).map_err(|error| error.to_string())?;
    let state: Value = serde_json::from_str(&state).map_err(|error| error.to_string())?;
    let sealed = state["os_crypt"]["encrypted_key"].as_str().ok_or("Local State has no key")?;
    let sealed = base64::engine::general_purpose::STANDARD.decode(sealed).map_err(|error| error.to_string())?;
    let sealed = sealed.strip_prefix(b"DPAPI").ok_or("the key in Local State is not one of DPAPI")?;
    let key = crate::main_thread_secret_state::unprotect(sealed).map_err(|error| error.to_string())?;
    Ok(Keys { v10: Some(Key::Gcm(key.try_into().map_err(|_| "the key in Local State has another size")?)), v11: None })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn buffer(tag: &str, hex: &str) -> String {
        let bytes = (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap());
        json!({ "type": "Buffer", "data": tag.bytes().chain(bytes).collect::<Vec<u8>>() }).to_string()
    }

    /// `v10` and `v11` texts made with Node's crypto module from the constants of Chromium's os_crypt.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn secrets_of_linux_and_macos_are_read() {
        let linux = Keys { v10: Some(Key::from_password(b"peanuts", 1)), v11: Some(Key::from_password(b"from-the-keyring", 1)) };
        // The key Chromium has in its source for the fixed password.
        assert!(matches!(linux.v10, Some(Key::Cbc([0xfd, 0x62, 0x1f, 0xe5, ..]))));
        assert_eq!(decrypt(&buffer("v10", "0ac8fc2c14681d7f9d5a2b4fbd2ed3031c752940a04e57cf0114a8ff7ebada67"), &linux).as_deref(), Some("fixture secret \u{1f511}"));
        assert_eq!(decrypt(&buffer("v11", "c002b198fc5b325bac3f99ef89708c6af66bd3d06b02bf0bfaf4b318d15598af"), &linux).as_deref(), Some("fixture secret \u{1f511}"));
        let mac = Keys { v10: Some(Key::from_password(b"from-the-keychain", 1003)), v11: None };
        assert_eq!(decrypt(&buffer("v10", "5a41c7c985b2b3bb24b3c3cdbd980939f640c802c25758049b68d76b05efb15f"), &mac).as_deref(), Some("fixture secret \u{1f511}"));
        assert_eq!(decrypt(&buffer("v11", "c002b198fc5b325bac3f99ef89708c6af66bd3d06b02bf0bfaf4b318d15598af"), &mac), None);
    }

    #[test]
    fn secrets_of_windows_are_read_and_damaged_ones_are_not() {
        let keys = Keys { v10: Some(Key::Gcm([7; 32])), v11: None };
        assert_eq!(decrypt(&buffer("v10", "000102030405060708090a0b7ee89104687bbc6904d786ee872c4c0a7ea827e084699626f4504e911151aafe680871"), &keys).as_deref(), Some("fixture secret \u{1f511}"));
        for damaged in ["", "{}", "{\"data\":[118,49]}", "{\"data\":[118,49,48,1]}", "{\"data\":[300,1,2,3]}"] {
            assert_eq!(decrypt(damaged, &keys), None, "{damaged}");
        }
    }

    #[test]
    fn a_secret_this_version_has_is_kept() {
        let keys = Keys { v10: Some(Key::Gcm([7; 32])), v11: None };
        let account = |key: &str| json!({ "extensionId": "vscode.knox", "key": key }).to_string();
        let secret = buffer("v10", "000102030405060708090a0b7ee89104687bbc6904d786ee872c4c0a7ea827e084699626f4504e911151aafe680871");
        let items = [(account("old"), secret.clone()), (account("both"), secret), (account("lost"), "{}".into()), ("proxy-credentials://1".into(), "{}".into())];
        let mut state = MainThreadSecretState::in_memory();
        state.write("vscode.knox", "both", "newer").unwrap();
        assert_eq!(copy(&items, &keys, &mut state), Ok(Imported { copied: 1, failed: 1 }));
        assert_eq!(state.read("vscode.knox", "old").unwrap().as_deref(), Some("fixture secret \u{1f511}"));
        assert_eq!(state.read("vscode.knox", "both").unwrap().as_deref(), Some("newer"));
    }
}
