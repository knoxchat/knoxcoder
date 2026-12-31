// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Skills from a server. Its `index.json` has `{ "skills": [{ "name", "files": ["SKILL.md", …], "sha256" }] }`, and the files are
//! at `<url>/<name>/<file>`. They stay in `~/.knoxcoder/cache/skills`.

use super::LOG;
use crate::fetch::{Fetch, Request};
use anyhow::{Context, Result, bail};
use futures::future::join_all;
use indexmap::IndexMap;
use knox_util::{atomic, crypto, js, paths};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use url::Url;

/// `sha256` of SKILL.md for a name; it wins over the one in the index.
type Pins = IndexMap<String, String>;

/// Downloads the skills of an index. Returns the folders of those that are complete and have the right hash.
pub async fn pull(url: &str, pins: Option<&Pins>, http: &dyn Fetch) -> Result<Vec<PathBuf>> {
    let base = Url::parse(&if url.ends_with('/') { url.into() } else { format!("{url}/") })?;
    let index = base.join("index.json")?;
    let response = http.fetch(Request::get(index.as_str())).await.with_context(|| format!("Failed to fetch index: {index}"))?;
    if !response.is_ok() {
        bail!("Failed to fetch index: {index} ({})", response.status);
    }
    let index: Value = serde_json::from_str(&response.body).with_context(|| format!("Invalid index format: {index}"))?;
    let skills = index["skills"].as_array().context("Invalid index format: no skills")?;
    let folders = join_all(skills.iter().map(|skill| async {
        let name = skill["name"].as_str().filter(|name| !name.is_empty())?;
        let files: Vec<&str> = skill["files"].as_array()?.iter().filter_map(Value::as_str).collect();
        let hash = pins.and_then(|pins| pins.get(name)).map(String::as_str).map(js::trim).filter(|hash| !hash.is_empty());
        let hash = hash.or_else(|| skill["sha256"].as_str().map(js::trim).filter(|hash| !hash.is_empty())).map(str::to_lowercase);
        pull_skill(&base, name, &files, hash.as_deref(), http).await.unwrap_or_else(|error| {
            LOG.error(format_args!("Skill \"{name}\" is skipped: {error:#}"));
            None
        })
    }));
    Ok(folders.await.into_iter().flatten().collect())
}

/// A path that stays in its folder. The names come from a server.
fn safe_path(name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    if name.is_empty() || name.contains(['\\', ':']) || !path.components().all(|part| matches!(part, Component::Normal(_))) {
        bail!("\"{name}\" is not a path in the folder of the skill");
    }
    Ok(path.into())
}

async fn pull_skill(base: &Url, name: &str, files: &[&str], hash: Option<&str>, http: &dyn Fetch) -> Result<Option<PathBuf>> {
    let folder = paths::global().join("cache/skills").join(safe_path(name)?);
    let main_file = folder.join("SKILL.md");
    let is_valid = || std::fs::read(&main_file).is_ok_and(|text| hash.is_none_or(|hash| crypto::sha256_hex(text) == hash));
    // A cached file with another hash is an old version.
    let is_old = main_file.exists() && !is_valid();
    let base = base.join(&format!("{}/", js::encode_uri_component(name)))?;
    let downloads = files.iter().map(|file| async {
        let target = folder.join(safe_path(file)?);
        if target.exists() && !(is_old && target == main_file) {
            return Ok(());
        }
        let url = base.join(&file.split('/').map(js::encode_uri_component).collect::<Vec<_>>().join("/"))?;
        let response = http.fetch(Request::get(url.as_str())).await?;
        if !response.is_ok() {
            bail!("{url}: {}", response.status);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(atomic::write(&target, response.body)?)
    });
    for (file, result) in files.iter().zip(join_all(downloads).await) {
        if let Err(error) = result {
            LOG.error(format_args!("Failed to download {file} of \"{name}\": {error:#}"));
        }
    }
    if !main_file.exists() {
        return Ok(None);
    }
    if !is_valid() {
        std::fs::remove_dir_all(&folder).with_context(|| format!("Could not remove {}", folder.display()))?;
        bail!("Integrity check failed (expected sha256 {})", hash.unwrap_or_default());
    }
    Ok(Some(folder))
}
