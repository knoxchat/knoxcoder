// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finished repo maps in `~/.knoxcoder/repo-map`, one file per kind of map (HL-20). 2.x reads and writes the same files.

use anyhow::Result;
use knox_util::{crypto, js, paths};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::path::PathBuf;
use std::{fs, io};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Entry {
    version: u32,
    /// Tells whether the files are still the same.
    fingerprint: String,
    content: String,
}

/// What a map shows. The order of the fields is part of the key.
#[derive(Serialize)]
struct Key<'a> {
    dirs: Vec<&'a String>,
    path: &'a str,
    signatures: bool,
    query: &'a str,
}

/// The file for the map of `dirs`.
pub(super) fn file(dirs: &[String], path: &str, signatures: bool, query: &str) -> Result<PathBuf> {
    let mut dirs: Vec<&String> = dirs.iter().collect();
    dirs.sort_by(|a, b| js::compare(a, b));
    let key = crypto::hex(&Sha1::digest(js::stringify(&Key { dirs, path, signatures, query })?));
    Ok(paths::global().join("repo-map").join(format!("{}.json", &key[..20])))
}

pub(super) fn fingerprint(uris: &[String], newest: i64) -> String {
    let uri = |uri: Option<&String>| uri.cloned().unwrap_or_default();
    format!("{}:{newest}:{}:{}", uris.len(), uri(uris.first()), uri(uris.last()))
}

/// The map in `file`, unless it is for other files.
pub(super) fn read(file: &PathBuf, fingerprint: &str) -> Result<Option<String>> {
    let text = match fs::read(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        text => text?,
    };
    let entry: Entry = serde_json::from_slice(&text)?;
    Ok((entry.version == VERSION && entry.fingerprint == fingerprint).then_some(entry.content))
}

pub(super) fn write(file: &PathBuf, fingerprint: String, content: String) -> Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    knox_util::atomic::write(file, js::stringify(&Entry { version: VERSION, fingerprint, content })?)?;
    Ok(())
}
