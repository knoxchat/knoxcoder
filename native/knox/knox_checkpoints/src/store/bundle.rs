// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One file with checkpoints and their blobs, for export and sharing (`checkpointBundle.ts`). It comes from elsewhere, so
//! everything in it is checked before it is used.

use super::integrity::{self, Canonical, SCHEMA_VERSION};
use super::{blobs, encoding};
use crate::json;
use crate::model::IdMap;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use knox_util::{crypto, js};
use serde::Serialize;
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

pub const FORMAT: &str = "knox.checkpoint.bundle";
pub const BUNDLE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleProblem {
    Truncated,
    InvalidFormat,
    SchemaUnsupported,
    ChecksumMismatch,
    BlobChecksumMismatch,
    MissingBlob,
    PathEscape,
    TooLarge,
    /// The bundle is from another workspace; the user may import it nevertheless.
    WorkspaceMismatch,
    Incomplete,
    HmacMismatch,
}

/// `CheckpointBundleError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleError {
    pub problem: BundleProblem,
    pub message: String,
    /// The other workspace of [`BundleProblem::WorkspaceMismatch`]: its path, or its key.
    pub workspace: Option<String>,
}

impl BundleError {
    pub fn new(problem: BundleProblem, message: impl Into<String>) -> Self {
        Self { problem, message: message.into(), workspace: None }
    }

    /// `CheckpointWorkspaceMismatchError`.
    pub fn workspace_mismatch(hint: Option<&str>, key: Option<&str>) -> Self {
        let workspace = hint.or(key);
        let message = format!("Bundle was exported from a different workspace ({})", workspace.unwrap_or("unknown"));
        Self { problem: BundleProblem::WorkspaceMismatch, message, workspace: workspace.map(String::from) }
    }
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BundleError {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BundleBlob {
    pub hash: String,
    /// Size of the raw bytes; -1 when the file does not say it.
    pub size: i64,
    pub gzipped: bool,
    /// Base64.
    pub data: String,
}

impl BundleBlob {
    pub fn encode(bytes: &[u8]) -> anyhow::Result<Self> {
        let gzipped = bytes.len() >= blobs::COMPRESS_THRESHOLD;
        let data = if gzipped { STANDARD.encode(blobs::gzip(bytes)?) } else { STANDARD.encode(bytes) };
        Ok(Self { hash: crypto::sha256_hex(bytes), size: i64::try_from(bytes.len())?, gzipped, data })
    }

    /// The raw bytes, checked against the size and the hash.
    pub fn decode(&self) -> Result<Vec<u8>, BundleError> {
        let Self { hash, size, .. } = self;
        let damaged = |message| BundleError::new(BundleProblem::BlobChecksumMismatch, message);
        if !blobs::is_hash(hash) {
            return Err(damaged(format!("Invalid blob hash {hash}")));
        }
        let packed = encoding::decode_base64(&self.data);
        let bytes =
            if self.gzipped { blobs::gunzip(&packed).map_err(|error| damaged(format!("Blob {hash} could not be decompressed: {error}")))? } else { packed };
        if *size >= 0 && usize::try_from(*size) != Ok(bytes.len()) {
            return Err(damaged(format!("Blob {hash} size mismatch (expected {size}, got {})", bytes.len())));
        }
        let actual = crypto::sha256_hex(&bytes);
        if actual != *hash {
            return Err(damaged(format!("Blob {hash} failed checksum (got {actual})")));
        }
        Ok(bytes)
    }
}

/// A bundle; the order of the fields is the order in the file.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub format: &'static str,
    pub schema_version: u32,
    pub exported_at: String,
    pub workspace_hint: Option<String>,
    pub workspace_key: Option<String>,
    pub checkpoint_ids: Vec<String>,
    pub message_checkpoints: IdMap,
    pub stable_id_checkpoints: IdMap,
    /// Manifests as they are on disk.
    pub checkpoints: Vec<Map<String, Value>>,
    pub blobs: Vec<BundleBlob>,
    /// Shared recipes (MC-63). They count in the digest only when there are any, so other bundles keep theirs.
    pub recipes: Option<Vec<Value>>,
    pub content_sha256: String,
    /// HMAC-SHA256 of `content_sha256` with the key of the machine that shared it.
    pub hmac_sha256: Option<String>,
    /// Which key that was; other machines cannot check the HMAC.
    pub hmac_key_id: Option<String>,
}

impl Default for Bundle {
    fn default() -> Self {
        Self {
            format: FORMAT,
            schema_version: BUNDLE_VERSION,
            exported_at: String::new(),
            workspace_hint: None,
            workspace_key: None,
            checkpoint_ids: Vec::new(),
            message_checkpoints: IdMap::new(),
            stable_id_checkpoints: IdMap::new(),
            checkpoints: Vec::new(),
            blobs: Vec::new(),
            recipes: None,
            content_sha256: String::new(),
            hmac_sha256: None,
            hmac_key_id: None,
        }
    }
}

/// The JSON of a bundle, or of an export from before there were bundles.
pub fn read(bytes: &[u8]) -> Result<Value, BundleError> {
    json::parse(bytes).map_err(|error| BundleError::new(BundleProblem::Truncated, format!("Truncated or invalid checkpoint bundle: {error}")))
}

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// The order in which `JSON.stringify` writes keys that were added in sorted order: whole numbers first.
fn key_order(a: &str, b: &str) -> Ordering {
    let index = |key: &str| key.parse::<u32>().ok().filter(|index| *index != u32::MAX && index.to_string() == key);
    match (index(a), index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => js::compare(a, b),
    }
}

impl Bundle {
    /// The digest, whatever the layout of the file is.
    fn digest(&self) -> serde_json::Result<String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CheckpointDigest<'a> {
            id: &'a str,
            schema_version: Value,
            content_sha256: &'a str,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Payload<'a> {
            format: &'a str,
            schema_version: u32,
            exported_at: &'a str,
            workspace_hint: &'a str,
            workspace_key: &'a str,
            checkpoint_ids: Vec<&'a str>,
            message_checkpoints: IdMap,
            stable_id_checkpoints: IdMap,
            checkpoints: Vec<CheckpointDigest<'a>>,
            blobs: Vec<&'a BundleBlob>,
            #[serde(skip_serializing_if = "Option::is_none")]
            recipes: Option<&'a Vec<Value>>,
        }
        let sorted = |map: &IdMap| {
            let mut map = map.clone();
            map.sort_by(|a, _, b, _| key_order(a, b));
            map
        };
        let mut checkpoint_ids: Vec<&str> = self.checkpoint_ids.iter().map(String::as_str).collect();
        checkpoint_ids.sort_by(|a, b| js::compare(a, b));
        let mut checkpoints: Vec<CheckpointDigest> = self
            .checkpoints
            .iter()
            .map(|checkpoint| CheckpointDigest {
                id: text(checkpoint, "id").unwrap_or_default(),
                schema_version: checkpoint.get("schemaVersion").filter(|version| version.is_number()).cloned().unwrap_or(0.into()),
                content_sha256: text(checkpoint, "contentSha256").unwrap_or_default(),
            })
            .collect();
        checkpoints.sort_by(|a, b| js::locale_compare(a.id, b.id));
        let mut blobs: Vec<&BundleBlob> = self.blobs.iter().collect();
        blobs.sort_by(|a, b| js::locale_compare(&a.hash, &b.hash));
        let payload = Payload {
            format: FORMAT,
            schema_version: BUNDLE_VERSION,
            exported_at: &self.exported_at,
            workspace_hint: self.workspace_hint.as_deref().unwrap_or_default(),
            workspace_key: self.workspace_key.as_deref().unwrap_or_default(),
            checkpoint_ids,
            message_checkpoints: sorted(&self.message_checkpoints),
            stable_id_checkpoints: sorted(&self.stable_id_checkpoints),
            checkpoints,
            blobs,
            recipes: self.recipes.as_ref().filter(|recipes| !recipes.is_empty()),
        };
        Ok(crypto::sha256_hex(js::stringify(&payload)?))
    }

    /// Sets the digest.
    pub fn seal(mut self) -> serde_json::Result<Self> {
        self.content_sha256 = self.digest()?;
        Ok(self)
    }

    /// Reads and checks a file.
    pub fn parse(bytes: &[u8]) -> Result<Self, BundleError> {
        Self::verify(read(bytes)?)
    }

    /// Checks the digests of the bundle, its manifests and its blobs, and that no blob is missing (`verifyCheckpointBundle`).
    pub fn verify(value: Value) -> Result<Self, BundleError> {
        let error = |problem, message: &str| Err(BundleError::new(problem, message));
        let (Value::Object(mut value), problem) = (value, BundleProblem::InvalidFormat) else {
            return error(BundleProblem::InvalidFormat, "Invalid checkpoint bundle format");
        };
        if text(&value, "format") != Some(FORMAT) {
            return error(problem, "Invalid checkpoint bundle format");
        }
        let Some(version) = value.get("schemaVersion").and_then(Value::as_f64) else {
            return error(problem, "Bundle is missing schemaVersion");
        };
        if version != f64::from(BUNDLE_VERSION) {
            let message = format!("Unsupported bundle schemaVersion {}", js::number_to_string(version));
            return error(BundleProblem::SchemaUnsupported, &message);
        }
        let (Some(Value::Array(checkpoints)), Some(Value::Array(blobs)), Some(Value::Array(ids))) =
            (value.remove("checkpoints"), value.remove("blobs"), value.remove("checkpointIds"))
        else {
            return error(problem, "Bundle is missing checkpoints, blobs, or checkpointIds");
        };
        let filled = |key: &str| text(&value, key).filter(|text| !text.is_empty()).map(String::from);
        let Some(content_sha256) = filled("contentSha256") else {
            return error(BundleProblem::ChecksumMismatch, "Bundle is missing contentSha256");
        };
        let map = |key: &str| {
            let entries = value.get(key).and_then(Value::as_object).into_iter().flatten();
            entries.filter_map(|(key, id)| Some((key.clone(), id.as_str()?.to_owned()))).collect::<IdMap>()
        };
        let objects = |values: Vec<Value>| values.into_iter().filter_map(|value| if let Value::Object(object) = value { Some(object) } else { None });
        let bundle = Self {
            exported_at: text(&value, "exportedAt").unwrap_or_default().into(),
            workspace_hint: text(&value, "workspaceHint").map(String::from),
            workspace_key: text(&value, "workspaceKey").map(String::from),
            checkpoint_ids: ids.iter().filter_map(Value::as_str).map(String::from).collect(),
            message_checkpoints: map("messageCheckpoints"),
            stable_id_checkpoints: map("stableIdCheckpoints"),
            checkpoints: objects(checkpoints).collect(),
            blobs: objects(blobs)
                .map(|blob| BundleBlob {
                    hash: text(&blob, "hash").unwrap_or_default().into(),
                    size: blob.get("size").and_then(Value::as_i64).unwrap_or(-1),
                    gzipped: blob.get("gzipped") == Some(&Value::Bool(true)),
                    data: text(&blob, "data").unwrap_or_default().into(),
                })
                .collect(),
            recipes: value.get("recipes").and_then(Value::as_array).filter(|recipes| !recipes.is_empty()).cloned(),
            content_sha256,
            hmac_sha256: filled("hmacSha256"),
            hmac_key_id: filled("hmacKeyId"),
            ..Self::default()
        };
        if !bundle.digest().is_ok_and(|digest| digest == bundle.content_sha256) {
            return error(BundleProblem::ChecksumMismatch, "Bundle contentSha256 mismatch");
        }
        if bundle.checkpoints.len() != bundle.checkpoint_ids.len() {
            return error(problem, "Bundle checkpoint list does not match checkpointIds");
        }
        let ids: HashSet<&String> = bundle.checkpoint_ids.iter().collect();
        for checkpoint in &bundle.checkpoints {
            let id = text(checkpoint, "id").unwrap_or_default();
            if !ids.contains(&id.to_owned()) {
                return error(problem, &format!("Bundle checkpoint {id} is not listed in checkpointIds"));
            }
            verify_checkpoint(id, checkpoint)?;
        }
        let mut hashes = HashSet::new();
        for blob in &bundle.blobs {
            blob.decode()?;
            hashes.insert(blob.hash.as_str());
        }
        for checkpoint in &bundle.checkpoints {
            for hash in referenced(checkpoint) {
                if !hashes.contains(hash) {
                    let id = text(checkpoint, "id").unwrap_or_default();
                    return error(BundleProblem::MissingBlob, &format!("Bundle is missing blob {hash} referenced by {id}"));
                }
            }
        }
        Ok(bundle)
    }

    pub fn blob_bytes(&self) -> u64 {
        self.blobs.iter().map(|blob| u64::try_from(blob.size).unwrap_or(0)).sum()
    }
}

fn array<'a>(object: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = &'a Value> {
    object.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn referenced(checkpoint: &Map<String, Value>) -> impl Iterator<Item = &str> {
    array(checkpoint, "fileSnapshots")
        .filter_map(Value::as_object)
        .filter(|snapshot| snapshot.get("deleted") != Some(&Value::Bool(true)) && text(snapshot, "changeType") != Some("deleted"))
        .filter_map(|snapshot| text(snapshot, "hash"))
        .filter(|hash| blobs::is_hash(hash))
}

fn verify_checkpoint(id: &str, checkpoint: &Map<String, Value>) -> Result<(), BundleError> {
    if id.is_empty() {
        return Err(BundleError::new(BundleProblem::InvalidFormat, "Bundle checkpoint is missing an id"));
    }
    let version = checkpoint.get("schemaVersion").and_then(Value::as_f64).unwrap_or(f64::from(SCHEMA_VERSION));
    if version > f64::from(SCHEMA_VERSION) {
        let message = format!("Unsupported checkpoint schemaVersion {} in {id}", js::number_to_string(version));
        return Err(BundleError::new(BundleProblem::SchemaUnsupported, message));
    }
    let canonical = Canonical {
        schema_version: version as u32,
        id,
        file_inventory: array(checkpoint, "fileInventory").filter_map(Value::as_str).collect(),
        skipped_files: array(checkpoint, "skippedFiles")
            .filter_map(Value::as_object)
            .filter_map(|skipped| Some(integrity::Skipped { path: text(skipped, "path")?, reason: text(skipped, "reason")? }))
            .collect(),
        file_snapshots: array(checkpoint, "fileSnapshots")
            .filter_map(Value::as_object)
            .map(|snapshot| integrity::Snapshot {
                relative_path: text(snapshot, "relativePath").unwrap_or_default(),
                content: text(snapshot, "content").unwrap_or_default(),
                hash: text(snapshot, "hash").unwrap_or_default(),
                encoding: text(snapshot, "encoding").unwrap_or("utf8"),
                size: snapshot.get("size").and_then(Value::as_u64).unwrap_or(0),
                deleted: snapshot.get("deleted") == Some(&Value::Bool(true)),
                change_type: text(snapshot, "changeType"),
            })
            .collect(),
    };
    canonical
        .verify(text(checkpoint, "contentSha256"))
        .map_err(|reason| BundleError::new(BundleProblem::ChecksumMismatch, format!("Checkpoint {id} failed integrity check: {reason}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "cp_11111111-1111-4111-8111-111111111111";

    fn sample() -> Bundle {
        let blob = BundleBlob::encode(b"hello checkpoint").unwrap();
        let mut checkpoint = json!({
            "id": ID,
            "description": "sample",
            "created": "2026-01-01T00:00:00.000Z",
            "schemaVersion": 2,
            "fileInventory": ["a.ts"],
            "fileSnapshots": [{"relativePath": "a.ts", "hash": blob.hash, "encoding": "utf8", "lastModified": "2026-01-01T00:00:00.000Z", "size": 16, "changeType": "created"}],
        });
        checkpoint["contentSha256"] = integrity::digest(&serde_json::from_value(checkpoint.clone()).unwrap()).unwrap().into();
        let Value::Object(checkpoint) = checkpoint else { unreachable!() };
        Bundle {
            exported_at: "2026-01-01T00:00:00.000Z".into(),
            workspace_hint: Some("/workspace".into()),
            workspace_key: Some("abcd1234abcd1234".into()),
            checkpoint_ids: vec![ID.into()],
            checkpoints: vec![checkpoint],
            blobs: vec![blob],
            ..Bundle::default()
        }
        .seal()
        .unwrap()
    }

    fn check(bundle: &Bundle) -> Result<Bundle, String> {
        Bundle::parse(js::stringify_pretty(bundle).unwrap().as_bytes()).map_err(|error| error.message)
    }

    fn problem(result: Result<Bundle, BundleError>) -> BundleProblem {
        result.unwrap_err().problem
    }

    /// Computed by `sealCheckpointBundle`.
    #[test]
    fn the_digest_is_that_of_2x() {
        let mut bundle = sample();
        bundle.checkpoints[0].remove("contentSha256");
        bundle.message_checkpoints =
            [("b", "cp_1"), ("10", "cp_2"), ("9", "cp_3"), ("a", "cp_4")].map(|(key, id)| (key.into(), id.into())).into_iter().collect();
        bundle.blobs = vec![BundleBlob { hash: "x".into(), size: 1, gzipped: false, data: "AA==".into() }];
        bundle.recipes = Some(vec![json!({"title": "Add Header", "steps": [{"kind": "write_file", "n": 1.5}]})]);
        assert_eq!(bundle.seal().unwrap().content_sha256, "8b111f9d9b99c8946d12533470582a85c9d726002681768412c317a1f355aa52");
    }

    #[test]
    fn a_good_bundle_comes_back() {
        let bundle = sample();
        assert_eq!(check(&bundle), Ok(bundle.clone()));
        // The layout does not matter.
        let mut value = serde_json::to_value(&bundle).unwrap();
        value.sort_all_objects();
        assert_eq!(Bundle::verify(value), Ok(bundle.clone()));
        assert_eq!(bundle.blob_bytes(), 16);
        let large = BundleBlob::encode(&[b'a'; 5000]).unwrap();
        assert!(large.gzipped);
        assert_eq!(large.decode().unwrap(), [b'a'; 5000]);
    }

    #[test]
    fn damaged_bundles_are_refused() {
        let json = js::stringify(&sample()).unwrap();
        let truncated = Bundle::parse(&json.as_bytes()[..40]).unwrap_err();
        assert_eq!(truncated.problem, BundleProblem::Truncated);
        assert!(truncated.message.starts_with("Truncated or invalid checkpoint bundle: "));

        let mut tampered = sample();
        tampered.blobs[0].data = STANDARD.encode("tampered");
        assert_eq!(check(&tampered), Err("Bundle contentSha256 mismatch".into()));

        // Sealed again, the hash of the blob is still wrong.
        let bytes = b"tampered-bytes";
        tampered.blobs[0] = BundleBlob { size: bytes.len() as i64, data: STANDARD.encode(bytes), ..tampered.blobs[0].clone() };
        let hash = tampered.blobs[0].hash.clone();
        assert_eq!(check(&tampered.seal().unwrap()), Err(format!("Blob {hash} failed checksum (got {})", crypto::sha256_hex(bytes))));

        let missing = Bundle { blobs: Vec::new(), ..sample() }.seal().unwrap();
        assert_eq!(check(&missing), Err(format!("Bundle is missing blob {hash} referenced by {ID}")));

        let mut changed = sample();
        changed.checkpoints[0]["fileInventory"] = json!(["b.ts"]);
        assert_eq!(check(&changed.seal().unwrap()), Err(format!("Checkpoint {ID} failed integrity check: contentSha256 mismatch")));

        for (key, value, expected) in [
            ("schemaVersion", json!(99), BundleProblem::SchemaUnsupported),
            ("schemaVersion", json!("1"), BundleProblem::InvalidFormat),
            ("format", json!("x"), BundleProblem::InvalidFormat),
            ("blobs", json!({}), BundleProblem::InvalidFormat),
            ("contentSha256", json!(""), BundleProblem::ChecksumMismatch),
        ] {
            let mut bundle: Value = serde_json::from_str(&json).unwrap();
            bundle[key] = value;
            assert_eq!(problem(Bundle::verify(bundle)), expected, "{key}");
        }
        assert_eq!(problem(Bundle::verify(json!([]))), BundleProblem::InvalidFormat);
    }

    #[test]
    fn recipes_are_covered_by_the_digest() {
        let recipe = json!({"title": "Add Header", "steps": [{"kind": "write_file", "path": "src/H.tsx", "blobHash": "a".repeat(64)}]});
        let empty = Bundle::default().seal().unwrap();
        let sealed = Bundle { recipes: Some(vec![recipe.clone()]), ..Bundle::default() }.seal().unwrap();
        assert_eq!(check(&sealed), Ok(sealed.clone()));
        let mut tampered = sealed;
        tampered.recipes.as_mut().unwrap()[0]["steps"][0]["path"] = "../../.ssh/authorized_keys".into();
        assert_eq!(check(&tampered), Err("Bundle contentSha256 mismatch".into()));
        let added = Bundle { recipes: Some(vec![recipe]), ..empty.clone() };
        assert_eq!(check(&added), Err("Bundle contentSha256 mismatch".into()));
        // No recipes and an empty list are the same bundle, that of before MC-63.
        assert_eq!(Bundle { recipes: Some(Vec::new()), ..Bundle::default() }.seal().unwrap().content_sha256, empty.content_sha256);
    }
}
