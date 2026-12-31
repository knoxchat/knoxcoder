// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Exports with a password: AES-256-GCM, with a key that scrypt derives from it with the defaults of Node.js.

use aes_gcm::{Aes256Gcm, KeyInit, aead::AeadInOut};
use anyhow::{Context, Result, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const VERSION: &str = "knox-brain-encrypted-v1";
const WRONG: &str = "Failed to decrypt brain export — wrong password or corrupt file";

/// All parts but the version are base64.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncryptedExport {
    pub version: String,
    pub salt: String,
    pub iv: String,
    pub tag: String,
    pub ciphertext: String,
}

fn cipher(password: &str, salt: &[u8]) -> Result<Aes256Gcm> {
    let params = scrypt::Params::new(14, 8, 1)?;
    let mut key = [0; 32];
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut key)?;
    Ok(Aes256Gcm::new(&key.into()))
}

impl EncryptedExport {
    /// `None` for an export without a password.
    pub fn from_json(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok().filter(|export| export.version == VERSION)
    }

    pub fn encrypt(json: &str, password: &str) -> Result<Self> {
        ensure!(knox_util::js::len(password) >= 4, "Export password must be at least 4 characters");
        let (mut salt, mut iv) = ([0_u8; 16], [0_u8; 12]);
        getrandom::fill(&mut salt)?;
        getrandom::fill(&mut iv)?;
        let mut data = json.as_bytes().to_vec();
        let tag = cipher(password, &salt)?.encrypt_inout_detached(&iv.into(), &[], data.as_mut_slice().into()).ok().context("AES-GCM failed")?;
        let text = |bytes: &[u8]| BASE64_STANDARD.encode(bytes);
        Ok(Self { version: VERSION.into(), salt: text(&salt), iv: text(&iv), tag: text(&tag), ciphertext: text(&data) })
    }

    pub fn decrypt(&self, password: &str) -> Result<String> {
        ensure!(!password.is_empty(), "Password required to decrypt this brain export");
        let bytes = |text: &str| BASE64_STANDARD.decode(text).context(WRONG);
        let iv: [u8; 12] = bytes(&self.iv)?.try_into().ok().context(WRONG)?;
        let tag: [u8; 16] = bytes(&self.tag)?.try_into().ok().context(WRONG)?;
        let mut data = bytes(&self.ciphertext)?;
        cipher(password, &bytes(&self.salt)?)?.decrypt_inout_detached(&iv.into(), &[], data.as_mut_slice().into(), &tag.into()).ok().context(WRONG)?;
        String::from_utf8(data).context(WRONG)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;

    #[test]
    fn round_trip() {
        let json = r#"{"version":1,"semantic":[{"id":1,"title":"secret fact"}]}"#;
        let export = EncryptedExport::encrypt(json, "test-password").unwrap();
        assert!(!export.ciphertext.contains("secret fact"));
        let read = EncryptedExport::from_json(&serde_json::to_value(&export).unwrap()).unwrap();
        assert_eq!(read.decrypt("test-password").unwrap(), json);
        assert_eq!(read.decrypt("wrong").unwrap_err().to_string(), WRONG);
        assert!(read.decrypt("").unwrap_err().to_string().contains("Password required"));
        assert!(EncryptedExport::encrypt(json, "abc").is_err());
        assert!(EncryptedExport::from_json(&serde_json::json!({"version": 1})).is_none());
    }

    #[test]
    fn reads_an_export_of_typescript() {
        let export = EncryptedExport::from_json(&fixture("encrypted-export.json")).unwrap();
        assert_eq!(export.decrypt("correct-horse").unwrap(), r#"{"version":1,"note":"密码 ✓"}"#);
    }
}
