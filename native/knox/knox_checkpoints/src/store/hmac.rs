// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The signature of shared bundles (CP-27, `bundleHmac.ts`), with a key that never leaves the machine.

use super::atomic;
use super::bundle::{Bundle, BundleError, BundleProblem};
use super::encryption;
use crate::json;
use anyhow::Context;
use knox_util::{crypto, js};
use serde_json::{Map, Value};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// The file of the key, in the folder of all stores.
pub const KEY_FILENAME: &str = "hmac.key";

/// The start of the SHA-256 of a key, to tell keys apart.
pub fn key_id(key: &[u8]) -> String {
    let mut id = crypto::sha256_hex(key);
    id.truncate(16);
    id
}

fn sign(content_sha256: &str, key: &[u8]) -> String {
    crypto::hex(&crypto::hmac_sha256(key, content_sha256.as_bytes()))
}

/// The key, or `None` when there is none or it is too short.
pub fn read_key(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(key) => Ok((key.len() >= 32).then_some(key)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

pub fn read_or_create_key(path: &Path) -> anyhow::Result<Vec<u8>> {
    if let Some(key) = read_key(path)? {
        return Ok(key);
    }
    let key = encryption::random::<32>()?.to_vec();
    atomic::write(path, &key)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // Some network file systems have no permissions; the key still never leaves the machine.
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}

pub struct Signature {
    pub hmac_sha256: String,
    pub key_id: String,
}

/// Signs the bundle file `file`.
pub fn attach(file: &Path, key_path: &Path) -> anyhow::Result<Signature> {
    let mut bundle: Map<String, Value> = json::parse(&fs::read(file).with_context(|| format!("cannot read {}", file.display()))?)?;
    let digest = bundle.get("contentSha256").and_then(Value::as_str).filter(|digest| !digest.is_empty());
    let digest = digest.ok_or_else(|| BundleError::new(BundleProblem::ChecksumMismatch, "Bundle is missing contentSha256"))?;
    let key = read_or_create_key(key_path)?;
    let signature = Signature { hmac_sha256: sign(digest, &key), key_id: key_id(&key) };
    bundle.insert("hmacSha256".into(), signature.hmac_sha256.clone().into());
    bundle.insert("hmacKeyId".into(), signature.key_id.clone().into());
    atomic::write_out(file, js::stringify_pretty(&bundle)?.as_bytes())?;
    Ok(signature)
}

/// Checks the signature if this machine made it. A bundle of another machine has only its digest.
pub fn verify(bundle: &Bundle, key: Option<&[u8]>) -> Result<(), BundleError> {
    let (Some(signature), Some(key)) = (&bundle.hmac_sha256, key) else { return Ok(()) };
    if bundle.hmac_key_id.as_ref().is_some_and(|id| *id != key_id(key)) {
        return Ok(());
    }
    if crypto::constant_time_eq(sign(&bundle.content_sha256, key).as_bytes(), signature.as_bytes()) {
        Ok(())
    } else {
        Err(BundleError::new(BundleProblem::HmacMismatch, "Bundle HMAC mismatch"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn signed(key: &[u8], hmac: String) -> Bundle {
        Bundle { content_sha256: "a".repeat(64), hmac_sha256: Some(hmac), hmac_key_id: Some(key_id(key)), ..Bundle::default() }
    }

    #[test]
    fn a_key_is_made_once_and_only_the_user_can_read_it() {
        let dir = TempDir::new("hmac");
        let path = dir.path().join("sub/hmac.key");
        assert_eq!(read_key(&path).unwrap(), None);
        let key = read_or_create_key(&path).unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(read_or_create_key(&path).unwrap(), key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::write(&path, b"short").unwrap();
        assert_ne!(read_or_create_key(&path).unwrap(), key);
    }

    /// The values are those of `hmacKeyIdFromKey` and `signBundleContentSha256`.
    #[test]
    fn only_bundles_of_this_machine_are_checked() {
        let (own, other) = ([9; 32], [8; 32]);
        assert_eq!(key_id(&own), "8c0cc17a04942cc4");
        let hmac = "ceb0ee929d5b04ba985f6796080f3d75071333a54efb70df16378bcb3b94ffca";
        assert_eq!(verify(&signed(&own, hmac.into()), Some(&own)), Ok(()));
        let tampered = signed(&own, "0".repeat(64));
        assert_eq!(verify(&tampered, Some(&own)).unwrap_err().problem, BundleProblem::HmacMismatch);
        assert_eq!(verify(&tampered, Some(&other)), Ok(()));
        assert_eq!(verify(&tampered, None), Ok(()));
        assert_eq!(verify(&Bundle { hmac_sha256: None, ..tampered }, Some(&own)), Ok(()));
    }

    #[test]
    fn signing_a_file_does_not_change_its_digest() {
        let dir = TempDir::new("hmac");
        let (file, key) = (dir.path().join("bundle.json"), dir.path().join("hmac.key"));
        let bundle = Bundle { exported_at: "2026-08-17T00:00:00.000Z".into(), ..Bundle::default() }.seal().unwrap();
        fs::write(&file, js::stringify_pretty(&bundle).unwrap()).unwrap();
        let signature = attach(&file, &key).unwrap();
        let read = Bundle::parse(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(read.content_sha256, bundle.content_sha256);
        assert_eq!((read.hmac_sha256.clone(), read.hmac_key_id.clone()), (Some(signature.hmac_sha256), Some(signature.key_id)));
        verify(&read, read_key(&key).unwrap().as_deref()).unwrap();
        fs::write(&file, "{}").unwrap();
        assert!(attach(&file, &key).is_err_and(|error| error.to_string() == "Bundle is missing contentSha256"));
    }
}
