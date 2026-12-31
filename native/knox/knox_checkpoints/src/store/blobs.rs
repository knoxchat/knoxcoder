// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! File contents by the SHA-256 of their raw bytes: `objects/ab/abcd…`, `.gz` when compressed, `.enc` when encrypted.
//! Equal contents are one object.

use super::atomic;
use super::encryption::{self, Key};
use crate::model::FileSnapshot;
use anyhow::Context;
use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use knox_util::crypto;
use knox_util::log::Logger;
use std::collections::HashSet;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::{fmt, fs};

const LOG: Logger = Logger("Checkpoints");

/// Contents of this size and above are compressed.
pub const COMPRESS_THRESHOLD: usize = 4096;

#[derive(Clone, Debug, Default)]
pub struct PutOptions {
    pub compress: bool,
    /// Encrypts with this key.
    pub key: Option<Key>,
}

/// `BlobStoreError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobError {
    Missing(String),
    Damaged { hash: String, actual: String },
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(hash) => write!(f, "Missing blob {hash}"),
            Self::Damaged { hash, actual } => write!(f, "Blob {hash} failed checksum (got {actual})"),
        }
    }
}

impl std::error::Error for BlobError {}

pub fn objects_dir(store: &Path) -> PathBuf {
    store.join("objects")
}

/// The three places of a blob: encrypted, compressed and raw, in the order they are read.
fn places(store: &Path, hash: &str) -> [PathBuf; 3] {
    let dir = objects_dir(store).join(hash.get(..2).unwrap_or(hash));
    ["enc", "gz", ""].map(|suffix| dir.join(if suffix.is_empty() { hash.to_owned() } else { format!("{hash}.{suffix}") }))
}

pub fn exists(store: &Path, hash: &str) -> bool {
    places(store, hash).iter().any(|path| path.exists())
}

/// The bytes that a blob takes on the disk; 0 when it is not there.
pub fn size(store: &Path, hash: &str) -> u64 {
    places(store, hash).iter().find_map(|path| fs::metadata(path).ok()).map_or(0, |found| found.len())
}

pub fn gzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::with_capacity(bytes.len() / 3), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

pub fn gunzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len() * 3);
    MultiGzDecoder::new(bytes).read_to_end(&mut out)?;
    Ok(out)
}

/// Stores `bytes` unless they are there, and returns their hash.
pub fn put(store: &Path, bytes: &[u8], options: &PutOptions) -> anyhow::Result<String> {
    let hash = crypto::sha256_hex(bytes);
    if exists(store, &hash) {
        return Ok(hash);
    }
    let [encrypted, compressed, raw] = places(store, &hash);
    let packed = (options.compress && bytes.len() >= COMPRESS_THRESHOLD).then(|| gzip(bytes)).transpose()?;
    let payload = packed.as_deref().unwrap_or(bytes);
    match &options.key {
        Some(key) => atomic::write(&encrypted, &encryption::encrypt(payload, key, packed.is_some())?)?,
        None => atomic::write(if packed.is_some() { &compressed } else { &raw }, payload)?,
    }
    Ok(hash)
}

/// The bytes of a blob, checked against its hash.
pub fn get(store: &Path, hash: &str, key: Option<&Key>) -> anyhow::Result<Vec<u8>> {
    let places = places(store, hash);
    let mut found = None;
    for (at, path) in places.iter().enumerate() {
        match fs::read(path) {
            Ok(bytes) => {
                found = Some((at, bytes));
                break;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
        }
    }
    let bytes = match found {
        None => return Err(BlobError::Missing(hash.into()).into()),
        Some((0, encrypted)) => match encryption::decrypt(encrypted, key)? {
            (payload, true) => gunzip(&payload)?,
            (payload, false) => payload,
        },
        Some((1, compressed)) => gunzip(&compressed)?,
        Some((_, raw)) => raw,
    };
    let actual = crypto::sha256_hex(&bytes);
    if actual != hash {
        return Err(BlobError::Damaged { hash: hash.into(), actual }.into());
    }
    Ok(bytes)
}

/// Copies a blob as it is into another store. One that is missing is left out.
pub fn copy(from: &Path, to: &Path, hash: &str) -> io::Result<()> {
    for (source, target) in places(from, hash).iter().zip(places(to, hash)) {
        if source.exists() {
            target.parent().map_or(Ok(()), fs::create_dir_all)?;
            return fs::copy(source, target).map(drop);
        }
    }
    Ok(())
}

/// 64 hex digits: the hash of a stored object. Old manifests may have other texts there.
pub fn is_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The blobs that `snapshots` need.
pub fn referenced(snapshots: &[FileSnapshot]) -> impl Iterator<Item = &str> {
    snapshots.iter().filter(|snapshot| !snapshot.is_deleted()).filter_map(|snapshot| snapshot.hash.as_deref()).filter(|hash| is_hash(hash))
}

struct Object {
    hash: String,
    path: PathBuf,
}

/// The names in a folder in the order of Node's `readdir`; a missing folder is empty.
fn names(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut names = entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect::<io::Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}

/// Every object; temporary files of a write that runs or was cut off are not objects.
fn objects(store: &Path) -> io::Result<impl Iterator<Item = Object>> {
    let root = objects_dir(store);
    Ok(names(&root)?.into_iter().flat_map(move |prefix| {
        let dir = root.join(prefix);
        // Not a folder, or just removed by another window.
        let names = names(&dir).unwrap_or_default();
        names.into_iter().filter_map(move |name| {
            let hash = name.strip_suffix(".enc").unwrap_or(&name);
            let hash = hash.strip_suffix(".gz").unwrap_or(hash);
            is_hash(hash).then(|| Object { hash: hash.into(), path: dir.join(&name) })
        })
    }))
}

pub fn has_encrypted(store: &Path) -> io::Result<bool> {
    Ok(objects(store)?.any(|object| object.path.extension().is_some_and(|extension| extension == "enc")))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub count: usize,
    /// Size on disk.
    pub bytes: u64,
}

fn usage(objects: impl Iterator<Item = Object>) -> (HashSet<String>, u64) {
    let mut hashes = HashSet::new();
    let mut bytes = 0;
    for object in objects {
        bytes += fs::metadata(&object.path).map_or(0, |metadata| metadata.len());
        hashes.insert(object.hash);
    }
    (hashes, bytes)
}

/// `summarizeObjectStore`.
pub fn summarize(store: &Path) -> io::Result<Usage> {
    let (hashes, bytes) = usage(objects(store)?);
    Ok(Usage { count: hashes.len(), bytes })
}

/// The hashes and the size of the objects that nothing in `keep` names.
pub fn unreferenced(store: &Path, keep: &HashSet<String>) -> io::Result<(HashSet<String>, u64)> {
    Ok(usage(objects(store)?.filter(|object| !keep.contains(&object.hash))))
}

/// Deletes the objects that nothing in `keep` names.
pub fn collect_garbage(store: &Path, keep: &HashSet<String>) -> io::Result<Usage> {
    let mut freed = Usage::default();
    let mut touched = HashSet::new();
    for object in objects(store)?.filter(|object| !keep.contains(&object.hash)) {
        let size = fs::metadata(&object.path).map_or(0, |metadata| metadata.len());
        match fs::remove_file(&object.path) {
            Ok(()) => {
                freed.count += 1;
                freed.bytes += size;
                touched.extend(object.path.parent().map(Path::to_path_buf));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => LOG.warn(format!("Could not delete the unused blob {}: {error}", object.path.display())),
        }
    }
    for dir in touched {
        // It fails when something is left in it.
        let _ = fs::remove_dir(dir);
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::super::encryption::EncryptionError;
    use super::*;
    use crate::model::ChangeType;
    use knox_util::testing::TempDir;

    const RAW: PutOptions = PutOptions { compress: false, key: None };
    const GZIP: PutOptions = PutOptions { compress: true, key: None };

    fn stored(store: &Path, hash: &str) -> Vec<String> {
        names(&objects_dir(store).join(&hash[..2])).unwrap()
    }

    #[test]
    fn equal_bytes_are_one_object_under_their_sha256() {
        let store = TempDir::new("blobs");
        let bytes = b"hello checkpoint";
        let hash = put(store.path(), bytes, &RAW).unwrap();
        assert_eq!(hash, crypto::sha256_hex(bytes));
        assert_eq!(put(store.path(), bytes, &GZIP).unwrap(), hash);
        assert_eq!(stored(store.path(), &hash), [hash.clone()]);
        assert_eq!(get(store.path(), &hash, None).unwrap(), bytes);
    }

    #[test]
    fn large_contents_are_compressed_when_that_is_on() {
        let store = TempDir::new("blobs");
        for (byte, size, options, name) in
            [(0x61, COMPRESS_THRESHOLD, &GZIP, ".gz"), (0x62, COMPRESS_THRESHOLD, &RAW, ""), (0x63, COMPRESS_THRESHOLD - 1, &GZIP, "")]
        {
            let bytes = vec![byte; size];
            let hash = put(store.path(), &bytes, options).unwrap();
            assert_eq!(stored(store.path(), &hash), [format!("{hash}{name}")]);
            assert_eq!(get(store.path(), &hash, None).unwrap(), bytes);
        }
    }

    #[test]
    fn encrypted_objects_show_nothing_and_need_the_key() {
        let store = TempDir::new("blobs");
        let key = Key::generate().unwrap();
        for bytes in [b"export const secret = \"plaintext-source\";\n".to_vec(), vec![0x63; COMPRESS_THRESHOLD + 16]] {
            assert!(!has_encrypted(TempDir::new("empty").path()).unwrap());
            let hash = put(store.path(), &bytes, &PutOptions { compress: true, key: Some(key.clone()) }).unwrap();
            assert_eq!(stored(store.path(), &hash), [format!("{hash}.enc")]);
            let on_disk = fs::read(&places(store.path(), &hash)[0]).unwrap();
            assert!(!String::from_utf8_lossy(&on_disk).contains("plaintext-source"));
            assert_eq!(get(store.path(), &hash, Some(&key)).unwrap(), bytes);
            let error = get(store.path(), &hash, None).unwrap_err();
            assert!(matches!(error.downcast_ref(), Some(EncryptionError::MissingKey(_))));
        }
        assert!(has_encrypted(store.path()).unwrap());
    }

    #[test]
    fn damaged_and_missing_objects_are_told_apart() {
        let store = TempDir::new("blobs");
        let hash = put(store.path(), b"good", &RAW).unwrap();
        fs::write(&places(store.path(), &hash)[2], b"bad").unwrap();
        let message = get(store.path(), &hash, None).unwrap_err().to_string();
        assert_eq!(message, format!("Blob {hash} failed checksum (got {})", crypto::sha256_hex("bad")));
        assert_eq!(get(store.path(), "x", None).unwrap_err().to_string(), "Missing blob x");
    }

    #[test]
    fn garbage_collection_keeps_what_is_named() {
        let store = TempDir::new("blobs");
        let keep = put(store.path(), b"keep-me", &RAW).unwrap();
        let drop = put(store.path(), b"drop-me", &RAW).unwrap();
        // Not an object: a write that another window is doing right now.
        let writing = objects_dir(store.path()).join(&keep[..2]).join(format!(".{drop}.1.tmp"));
        fs::write(&writing, b"").unwrap();
        let named = HashSet::from([keep.clone()]);
        assert_eq!(unreferenced(store.path(), &named).unwrap(), (HashSet::from([drop.clone()]), 7));
        assert_eq!(collect_garbage(store.path(), &named).unwrap(), Usage { count: 1, bytes: 7 });
        assert!(exists(store.path(), &keep) && !exists(store.path(), &drop) && writing.exists());
        assert!(!objects_dir(store.path()).join(&drop[..2]).exists());
        assert_eq!(summarize(store.path()).unwrap(), Usage { count: 1, bytes: 7 });
        assert_eq!(unreferenced(store.path(), &named).unwrap().0.len(), 0);
    }

    #[test]
    fn deleted_files_and_old_hashes_name_no_blob() {
        let snapshot = |hash: &str, deleted, change_type| FileSnapshot {
            relative_path: "a".into(),
            hash: Some(hash.into()),
            encoding: "utf8".into(),
            last_modified: Default::default(),
            size: 0,
            deleted,
            change_type,
            renamed_from: None,
            copied_from: None,
            content: None,
        };
        let (a, b, c) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let snapshots =
            [snapshot(&a, false, None), snapshot("tampered", false, None), snapshot(&b, true, None), snapshot(&c, false, Some(ChangeType::Deleted))];
        assert_eq!(referenced(&snapshots).collect::<Vec<_>>(), [&a]);
    }
}
