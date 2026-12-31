// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The digest of a manifest (CP-05): SHA-256 of a JSON with a fixed order, so that how the file is written does not
//! matter. Schema 1 covers the contents in the manifest, schema 2 the hashes of the blobs.

use crate::model::{ChangeType, Manifest};
use knox_util::{crypto, js};
use serde::Serialize;

/// Path → blob hash (CP-07). Schema 1 has the contents in the manifest.
pub const SCHEMA_VERSION: u32 = 2;

#[derive(Serialize)]
pub(super) struct Skipped<'a> {
    pub path: &'a str,
    pub reason: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot<'a> {
    pub relative_path: &'a str,
    pub content: &'a str,
    pub hash: &'a str,
    pub encoding: &'a str,
    pub size: u64,
    pub deleted: bool,
    pub change_type: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Canonical<'a> {
    pub schema_version: u32,
    pub id: &'a str,
    pub file_inventory: Vec<&'a str>,
    pub skipped_files: Vec<Skipped<'a>>,
    pub file_snapshots: Vec<Snapshot<'a>>,
}

impl Canonical<'_> {
    pub fn digest(mut self) -> serde_json::Result<String> {
        self.file_inventory.sort_by(|a, b| js::compare(a, b));
        self.skipped_files.sort_by(|a, b| js::locale_compare(a.path, b.path));
        self.file_snapshots.sort_by(|a, b| js::locale_compare(a.relative_path, b.relative_path));
        for snapshot in &mut self.file_snapshots {
            *(if self.schema_version >= SCHEMA_VERSION { &mut snapshot.content } else { &mut snapshot.hash }) = "";
        }
        Ok(crypto::sha256_hex(js::stringify(&self)?))
    }

    /// Compares with the digest in the file; one without a digest is older than CP-05.
    pub fn verify(self, saved: Option<&str>) -> Result<(), &'static str> {
        let Some(saved) = saved.filter(|saved| !saved.is_empty()) else { return Ok(()) };
        if self.id.is_empty() {
            return Err("missing id");
        }
        if self.digest().is_ok_and(|digest| digest == saved) { Ok(()) } else { Err("contentSha256 mismatch") }
    }
}

fn canonical(manifest: &Manifest) -> Canonical<'_> {
    Canonical {
        schema_version: manifest.info.schema_version.unwrap_or(1),
        id: &manifest.info.id,
        file_inventory: manifest.file_inventory.iter().flatten().map(String::as_str).collect(),
        skipped_files: manifest.info.skipped_files.iter().flatten().map(|skipped| Skipped { path: &skipped.path, reason: skipped.reason.as_str() }).collect(),
        file_snapshots: manifest
            .file_snapshots
            .iter()
            .map(|snapshot| Snapshot {
                relative_path: &snapshot.relative_path,
                content: snapshot.content.as_deref().unwrap_or_default(),
                hash: snapshot.hash.as_deref().unwrap_or_default(),
                encoding: &snapshot.encoding,
                size: snapshot.size,
                deleted: snapshot.deleted,
                change_type: snapshot.change_type.map(|change| match change {
                    ChangeType::Created => "created",
                    ChangeType::Modified => "modified",
                    ChangeType::Deleted => "deleted",
                }),
            })
            .collect(),
    }
}

/// `contentSha256` of a manifest.
pub fn digest(manifest: &Manifest) -> serde_json::Result<String> {
    canonical(manifest).digest()
}

/// The reason why a loaded manifest cannot be trusted.
pub fn verify(manifest: &Manifest) -> Result<(), &'static str> {
    canonical(manifest).verify(manifest.info.content_sha256.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(schema: u32) -> Manifest {
        let snapshot = |path: &str, change: &str| json!({"relativePath": path, "hash": path.repeat(3), "content": path, "encoding": "utf8", "size": 1, "changeType": change});
        serde_json::from_value(json!({
            "id": "cp_11111111-1111-4111-8111-111111111111",
            "schemaVersion": schema,
            "fileInventory": ["b.ts", "a.ts"],
            "skippedFiles": [{"path": "huge.bin", "reason": "too_large"}],
            "fileSnapshots": [snapshot("b.ts", "modified"), snapshot("a.ts", "created")],
        }))
        .unwrap()
    }

    #[test]
    fn the_digest_does_not_depend_on_the_order() {
        // Computed by `computeCheckpointContentSha256`.
        for (schema, expected) in
            [(1, "b60c0a62b3f8e2869bfb37652840bf0ba53b830b9e77b684c833ddab10993ed9"), (2, "72c4db5f1e73ff7cf267fb04b9ec6f69603b3d288e3bb451c37fef103d31ca78")]
        {
            let mut manifest = sample(schema);
            assert_eq!(digest(&manifest).unwrap(), expected);
            manifest.file_inventory.as_mut().unwrap().reverse();
            manifest.file_snapshots.reverse();
            assert_eq!(digest(&manifest).unwrap(), expected);
        }
    }

    #[test]
    fn each_schema_covers_its_own_field() {
        for (schema, content_counts) in [(1, true), (2, false)] {
            let mut manifest = sample(schema);
            manifest.info.content_sha256 = Some(digest(&manifest).unwrap());
            assert_eq!(verify(&manifest), Ok(()));
            manifest.file_snapshots[1].content = Some("pwned".into());
            assert_eq!(verify(&manifest).is_err(), content_counts);
            let mut manifest = Manifest { file_snapshots: sample(schema).file_snapshots, ..manifest };
            manifest.file_snapshots[1].hash = Some("pwned".into());
            assert_eq!(verify(&manifest), if content_counts { Ok(()) } else { Err("contentSha256 mismatch") });
        }
    }

    #[test]
    fn old_manifests_have_no_digest() {
        let mut manifest = sample(1);
        assert_eq!(verify(&manifest), Ok(()));
        manifest.info.content_sha256 = Some(String::new());
        assert_eq!(verify(&manifest), Ok(()));
        manifest.info.content_sha256 = Some("x".into());
        manifest.info.id = String::new();
        assert_eq!(verify(&manifest), Err("missing id"));
    }
}
