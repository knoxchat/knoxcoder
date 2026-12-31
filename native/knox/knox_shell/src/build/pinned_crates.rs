// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which version of its crates a project has (RL-25, `resolvePinnedCrates` of `context/cargoCard.ts`): the one in
//! Cargo.lock, never the range in Cargo.toml.

use super::lines;
use indexmap::IndexSet;
use knox_util::js;
use std::collections::HashMap;

const MAX_CRATES: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedCrate {
    pub name: String,
    pub version: String,
}

/// The names in the `[dependencies]` tables of a Cargo.toml.
pub fn direct_dependencies(cargo_toml: &str) -> IndexSet<String> {
    let mut names: [IndexSet<String>; 4] = Default::default();
    let mut table = None;
    for line in lines(cargo_toml) {
        if line.starts_with('[') {
            let header = js::trim(line).to_lowercase();
            table = ["[dependencies]", "[dev-dependencies]", "[build-dependencies]", "[workspace.dependencies]"].iter().position(|known| *known == header);
        } else if let Some(table) = table
            && let Some(name) = pattern!(r"^([A-Za-z0-9_-]+)(?:\.(?:workspace|version))?\s*=").captures(js::trim(line))
        {
            names[table].insert(name[1].to_string());
        }
    }
    names.into_iter().flatten().collect()
}

/// The first version of each package in a Cargo.lock.
fn locked_versions(cargo_lock: &str) -> HashMap<&str, &str> {
    let mut versions = HashMap::new();
    let mut name = None;
    for line in lines(cargo_lock).map(js::trim) {
        let value = |key: &str| line.strip_prefix(key).map(js::trim)?.strip_prefix('=').map(js::trim)?.strip_prefix('"')?.strip_suffix('"');
        if line.eq_ignore_ascii_case("[[package]]") {
            name = None;
        } else if let Some(found) = value("name") {
            name = Some(found);
        } else if let Some((name, version)) = name.zip(value("version")) {
            versions.entry(name).or_insert(version);
        }
    }
    versions
}

/// The direct dependencies with their locked versions, by name, 24 at most. None: there is no Cargo.lock, and nothing
/// must be guessed.
pub fn resolve_pinned_crates(cargo_toml: &str, cargo_lock: &str) -> Option<Vec<PinnedCrate>> {
    if js::trim(cargo_lock).is_empty() {
        return None;
    }
    let versions = locked_versions(cargo_lock);
    let pinned = |name: String| Some(PinnedCrate { version: versions.get(name.as_str())?.to_string(), name });
    let mut crates: Vec<PinnedCrate> = direct_dependencies(cargo_toml).into_iter().filter_map(pinned).collect();
    crates.sort_by(|a, b| js::locale_compare(&a.name, &b.name));
    crates.truncate(MAX_CRATES);
    Some(crates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_decides_the_version() {
        let manifest = "[package]\nname = \"x\"\n\n[dependencies]\nserde = \"1\"\n# tokio = \"1\"\nanyhow.workspace = true\naxum = { version = \"0.7\",\n  features = [\"ws\"] }\n[dev-dependencies]\r\nInsta = \"1\"\r\n[[bin]]\nname = \"serde\"\n";
        assert_eq!(direct_dependencies(manifest).into_iter().collect::<Vec<_>>(), ["serde", "anyhow", "axum", "features", "Insta"]);
        let lock = "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.210\"\n\n[[package]]\nname = \"serde\"\nversion = \"0.9.0\"\n\n[[package]]\nname = \"anyhow\"\nversion = \"1.0.1\"\ndependencies = [\n \"serde\",\n]\n";
        let pinned = resolve_pinned_crates(manifest, lock).unwrap();
        let pinned: Vec<(&str, &str)> = pinned.iter().map(|pinned| (pinned.name.as_str(), pinned.version.as_str())).collect();
        assert_eq!(pinned, [("anyhow", "1.0.1"), ("serde", "1.0.210")]);
        assert_eq!(resolve_pinned_crates(manifest, " \n"), None);
    }
}
