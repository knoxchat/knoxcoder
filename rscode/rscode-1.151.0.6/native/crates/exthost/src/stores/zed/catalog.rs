//! The public catalog travels with the editor. Search stays local. Installation fetches
//! the pinned files from GitHub. The details view can separately fetch the README.
use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{GalleryExtension, ZedStore, encode_component, github_repository, zed_id, zed_manifest};

fn index() -> anyhow::Result<Vec<Value>> {
    Ok(serde_json::from_str(include_str!("catalog.json"))?)
}

/// Answer the same queries as a remote Zed registry, with one version per id.
pub(super) fn rows(path_and_query: &str) -> anyhow::Result<Vec<Value>> {
    let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
    let parameter =
        |key| query.split('&').filter_map(|pair| pair.split_once('=')).find_map(|(name, value)| (name == key).then(|| config::uri::percent_decode(value))).unwrap_or_default();
    let filter = parameter("filter").to_lowercase();
    let kind = parameter("provides");
    let ids = parameter("ids");
    let mut rows = index()?;
    rows.retain(|row| {
        let id = row["id"].as_str().unwrap_or_default();
        match path {
            "/extensions" => {
                let matches = |s: &str| s.to_lowercase().contains(&filter);
                (kind.is_empty() || row["provides"].as_array().is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some(kind.as_str()))))
                    && (matches(&format!("zed.{id}"))
                        || ["name", "description", "repository"].iter().any(|key| row[*key].as_str().is_some_and(matches))
                        || row["authors"].as_array().is_some_and(|authors| authors.iter().filter_map(Value::as_str).any(matches)))
            }
            "/extensions/updates" => ids.split(',').any(|value| value.eq_ignore_ascii_case(id)),
            _ => path.strip_prefix("/extensions/").is_some_and(|value| value.eq_ignore_ascii_case(id)),
        }
    });
    Ok(rows)
}

/// Use only the bundled source and checksums, even if a gallery result or a
/// previously cached archive supplied a different URL or different bytes.
pub(super) fn download(store: &ZedStore, extension: &GalleryExtension, location: &Path) -> anyhow::Result<PathBuf> {
    let id = zed_id(&extension.id).context("Invalid Zed extension id")?;
    let row = index()?
        .into_iter()
        .find(|row| row["id"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(id)) && row["version"] == extension.version)
        .context("This version is absent from the bundled Zed catalog")?;
    let bytes = package(&row, |url| {
        let response = store.get(url)?;
        ensure!(response.status == 200, "Downloading {url} returned {}", response.status);
        Ok(response.body)
    })?;

    // Replace stale cache entries without following a symlink or exposing a partial archive.
    let temporary = location.with_extension(format!("{}.tmp", getrandom::u64()?));
    let mut file = std::fs::File::create_new(&temporary)?;
    let result = file.write_all(&bytes);
    drop(file);
    if let Err(error) = result.and_then(|()| std::fs::rename(&temporary, location)) {
        let _ = std::fs::remove_file(temporary);
        return Err(error.into());
    }
    Ok(location.to_owned())
}

fn checksum(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("writing to a String");
    }
    hex
}

fn package(row: &Value, fetch: impl Fn(&str) -> anyhow::Result<Vec<u8>>) -> anyhow::Result<Vec<u8>> {
    let (owner, repo) = row["repository"].as_str().and_then(github_repository).context("Expected a GitHub repository")?;
    let revision = row["revision"].as_str().context("Missing revision")?;
    ensure!(revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()), "Expected a full Git commit id");
    let files = row["files"].as_object().context("Missing file list")?;
    ensure!(files.contains_key(zed_manifest::FILE_NAME), "Missing extension.toml");
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    for (path, expected) in files {
        let theme = path.strip_prefix("themes/").is_some_and(|name| !name.contains('/') && name.ends_with(".json"));
        let license = matches!(path.to_ascii_lowercase().as_str(), "license" | "license.md" | "license.txt");
        ensure!(!path.contains(['\\', ':']) && (theme || license || path == zed_manifest::FILE_NAME), "Unexpected catalog file {path}");
        let encoded = path.split('/').map(encode_component).collect::<Vec<_>>().join("/");
        let data = fetch(&format!("https://raw.githubusercontent.com/{owner}/{repo}/{revision}/{encoded}"))?;
        ensure!(expected.as_str() == Some(checksum(&data).as_str()), "SHA-256 mismatch for {path}");
        if path == zed_manifest::FILE_NAME {
            let manifest = zed_manifest::parse(std::str::from_utf8(&data)?)?;
            ensure!(manifest["id"] == row["id"] && manifest["version"] == row["version"], "Catalog and manifest disagree");
        }
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        archive.append_data(&mut header, path, data.as_slice())?;
    }
    Ok(archive.into_inner()?.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targz::Package;
    use serde_json::json;

    #[test]
    fn catalog_filters_search_updates_and_versions() {
        let all = rows("/extensions").unwrap();
        assert!(!all.is_empty());
        let id = all[0]["id"].as_str().unwrap();
        let name = encode_component(&all[0]["name"].as_str().unwrap().to_uppercase());
        assert!(rows(&format!("/extensions?filter={name}&provides=themes")).unwrap().contains(&all[0]));
        assert!(rows("/extensions?provides=languages").unwrap().is_empty());
        assert_eq!(rows(&format!("/extensions/updates?ids=absent,{}", id.to_uppercase())).unwrap(), all[..1]);
        assert_eq!(rows(&format!("/extensions/{id}?max_schema_version=1")).unwrap(), all[..1]);
    }

    #[test]
    fn catalog_pins_source_checks_bytes_and_excludes_code() {
        let manifest = b"id='demo'\nversion='1.0.0'\n";
        let revision = "a".repeat(40);
        let mut row = json!({
            "id":"demo", "version":"1.0.0", "repository":"https://github.com/editor/demo", "revision":revision,
            "files":{"extension.toml":checksum(manifest), "themes/A B.json":checksum(b"{}")}
        });
        let fetch = |url: &str| {
            let path = url.strip_prefix(&format!("https://raw.githubusercontent.com/editor/demo/{revision}/")).unwrap();
            Ok(match path {
                "extension.toml" => manifest.to_vec(),
                "themes/A%20B.json" => b"{}".to_vec(),
                _ => panic!("unexpected source {path}"),
            })
        };
        let archive = Package::open(&package(&row, fetch).unwrap()).unwrap();
        assert_eq!(archive.file("themes/A B.json").unwrap(), b"{}");
        assert!(package(&row, |_| Ok(b"tampered".to_vec())).unwrap_err().to_string().contains("SHA-256"));
        row["files"]["extension.wasm"] = json!("invalid");
        assert!(package(&row, fetch).unwrap_err().to_string().contains("Unexpected catalog file"));
    }

    #[test]
    #[ignore = "downloads the pinned theme sources from GitHub"]
    fn public_catalog_live_packages() -> anyhow::Result<()> {
        let store = ZedStore { id: "zed".into(), publisher_authority: None, url: super::super::CATALOG_URL.into(), product_version: "1.151.0".into() };
        let root = std::env::temp_dir().join(format!("zed-catalog-{}", getrandom::u64()?));
        std::fs::create_dir(&root)?;
        let user = crate::extension_management::UserExtensions::new(root.join("extensions"), &store.product_version);
        let entries = index()?;
        assert!(!entries.is_empty());
        let result = entries.iter().try_for_each(|row| -> anyhow::Result<()> {
            let extension = store.to_extension(row).context("Invalid gallery row")?;
            let path = store.download(&extension, &root.join("cache")).with_context(|| extension.id.clone())?;
            let installed = user.install_gallery(&path, &extension)?;
            ensure!(installed.description["contributes"]["themes"].as_array().is_some_and(|themes| !themes.is_empty()), "{} has no themes", extension.id);
            Ok(())
        });
        std::fs::remove_dir_all(root)?;
        result
    }
}
