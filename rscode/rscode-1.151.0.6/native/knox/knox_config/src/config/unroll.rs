// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Puts the blocks and secrets a `config.yaml` refers to in their place.
//!
//! `uses: owner/package` takes a block from `~/.knoxcoder/registry/owner/package.yaml`; nothing is fetched. `${{ secrets.NAME }}`
//! takes the environment variable NAME.

use super::file::{parse_block, parse_unrolled};
use crate::yaml;
use anyhow::{Result, anyhow, bail};
use indexmap::IndexMap;
use knox_util::paths;
use regex::Captures;
use serde_json::{Map, Value};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Looks up a secret by its name.
pub type Secrets<'a> = &'a (dyn Fn(&str) -> Option<String> + Sync);

/// The environment. An empty variable counts as missing.
pub fn from_environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Replaces each `${{ name }}` that `value` knows.
fn fill(text: &str, mut value: impl FnMut(&str) -> Option<String>) -> String {
    let template = re!(r"\$\{\{\s*([^}\s]+)\s*\}\}");
    template.replace_all(text, |found: &Captures| value(&found[1]).unwrap_or_else(|| found[0].to_string())).into_owned()
}

/// Says in the name of each secret which package it belongs to.
fn qualify_secrets(text: &str, package: &str) -> String {
    fill(text, |name| name.strip_prefix("secrets.").map(|secret| format!("${{{{ secrets.{package}/{secret} }}}}")))
}

/// Fills in qualified secrets. One that is missing is marked, so that nobody takes the template for a key.
fn resolve_secrets(text: &str, secrets: Secrets) -> Result<String> {
    let mut invalid = false;
    let result = fill(text, |name| {
        let path: Vec<&str> = name.strip_prefix("secrets.")?.split('/').collect();
        invalid |= path.len() % 2 == 0;
        let name = path[path.len() - 1];
        Some(secrets(name).unwrap_or_else(|| format!("${{{{ secrets.not_found:{name} }}}}")))
    });
    if invalid {
        bail!("Invalid FQSN format: package slug must have two parts");
    }
    Ok(result)
}

/// The text with its `${{ secrets.NAME }}` filled in.
pub(super) fn fill_secrets(text: &str, secrets: Secrets) -> Result<String> {
    resolve_secrets(&qualify_secrets(text, "/"), secrets)
}

/// The config with every block and secret in place. Of the other top-level keys only `name` and `version` remain.
pub fn unroll(config: &Value, registry: &Path, secrets: Secrets) -> Result<Value> {
    let blocks = qualify_secrets(&yaml::stringify(&unroll_blocks(config, registry)?), "/");
    let filled = resolve_secrets(&blocks, secrets)?;
    // The text is shown with the names of the secrets, not with their values.
    parse_unrolled(&filled).map_err(|error| anyhow!("Failed to parse unrolled assistant: {error}\n\n{blocks}"))
}

fn unroll_blocks(config: &Value, registry: &Path) -> Result<Value> {
    let mut result = Map::new();
    for key in ["name", "version"] {
        result.insert(key.into(), config[key].clone());
    }
    for section in ["models", "context", "data", "prompts", "rules"] {
        let Some(entries) = config[section].as_array() else { continue };
        let mut blocks = Vec::new();
        for entry in entries {
            let Some(uses) = entry["uses"].as_str() else {
                blocks.push(entry.clone());
                continue;
            };
            let mut found = resolve_block(uses, entry["with"].as_object(), registry)?;
            let Some(Value::Array(found)) = found.get_mut(section) else { continue };
            for mut block in found.drain(..).filter(|block| block != "") {
                if let (Some(block), Some(Value::Object(replaced))) = (block.as_object_mut(), entry.get("override")) {
                    block.extend(replaced.clone());
                }
                blocks.push(block);
            }
        }
        result.insert(section.into(), blocks.into());
    }
    Ok(result.into())
}

/// `owner/package` or `owner/package@version`.
struct Package<'a> {
    owner: &'a str,
    /// Empty when it is missing.
    name: &'a str,
    version: Option<&'a str>,
}

impl<'a> Package<'a> {
    fn parse(uses: &'a str) -> Self {
        let mut parts = uses.split(['/', '@']);
        let mut next = || parts.next().unwrap_or_default();
        Self { owner: next(), name: next(), version: Some(next()).filter(|version| !matches!(*version, "" | "latest")) }
    }

    /// The files it may be in, best first. None when a name could leave the registry.
    fn files(&self, registry: &Path) -> Vec<PathBuf> {
        let is_safe = |name: &str| re!(r"^[A-Za-z0-9._-]+$").is_match(name);
        if !is_safe(self.owner) || !is_safe(self.name) || self.owner == ".." {
            return Vec::new();
        }
        let version = self.version.filter(|version| is_safe(version)).map(|version| format!("{}@{version}", self.name));
        let names = version.into_iter().chain([self.name.to_string()]);
        names.flat_map(|name| ["yaml", "yml"].map(|extension| registry.join(self.owner).join(format!("{name}.{extension}")))).collect()
    }

    fn read(&self, registry: &Path) -> Result<String> {
        for file in self.files(registry) {
            match std::fs::read(&file) {
                Ok(text) => return Ok(String::from_utf8_lossy(&text).into_owned()),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => bail!("{}: {error}", file.display()),
            }
        }
        let Self { owner, name, .. } = self;
        bail!(
            "Config block uses: {owner}/{name} was not found in {}. Put YAML at registry/{owner}/{name}.yaml (or {name}@<version>.yaml). Remote registries are not supported.",
            registry.display()
        )
    }
}

fn resolve_block(uses: &str, inputs: Option<&Map<String, Value>>, registry: &Path) -> Result<Value> {
    let package = Package::parse(uses);
    let text = package.read(registry)?;
    let slug = format!("{}/{}", package.owner, package.name);
    let inputs: IndexMap<String, String> =
        inputs.into_iter().flatten().map(|(name, value)| (format!("inputs.{name}"), qualify_secrets(value.as_str().unwrap_or_default(), &slug))).collect();
    parse_block(&fill(&text, |name| {
        let secret = || name.strip_prefix("secrets.").map(|secret| format!("${{{{ secrets.{slug}/{secret} }}}}"));
        inputs.get(name).cloned().or_else(secret)
    }))
}

/// `~/.knoxcoder/registry`.
pub fn registry() -> PathBuf {
    paths::global().join("registry")
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use serde_json::json;

    fn write(dir: &TempDir, name: &str, text: &str) {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn config(blocks: Value) -> Value {
        let mut config = json!({ "name": "Knox", "version": "1" });
        config.as_object_mut().unwrap().extend(blocks.as_object().unwrap().clone());
        config
    }

    #[test]
    fn names_cannot_leave_the_registry() {
        let files = |uses: &str| Package::parse(uses).files(Path::new("/reg")).len();
        assert_eq!((files("acme/tools"), files("my-pkg.v1/x@1.2"), files("acme/tools@latest")), (2, 4, 2));
        for uses in ["../x", "../etc/passwd", "acme", "", "/x", "a b/c", "acme/..\\x"] {
            assert_eq!(files(uses), 0, "{uses}");
        }
    }

    #[test]
    fn blocks_come_from_the_registry() {
        let dir = TempDir::new("registry");
        let block = |name: &str| format!("name: {name}\nversion: 1.0.0\nrules:\n  - {name} for ${{{{ inputs.who }}}}\n");
        write(&dir, "acme/tools.yaml", &block("latest"));
        write(&dir, "acme/tools@1.2.yaml", &block("pinned"));
        write(&dir, "acme/other.yml", &block("other"));
        let rules = |uses: &str| {
            let rule = json!({ "uses": uses, "with": { "who": "${{ secrets.WHO }}" } });
            unroll(&config(json!({ "rules": [rule] })), dir.path(), &|name| Some(format!("<{name}>"))).map(|config| config["rules"][0].clone())
        };
        assert_eq!(rules("acme/tools").unwrap(), "latest for <WHO>");
        assert_eq!(rules("acme/tools@1.2").unwrap(), "pinned for <WHO>");
        assert_eq!(rules("acme/tools@9").unwrap(), "latest for <WHO>");
        assert_eq!(rules("acme/other").unwrap(), "other for <WHO>");
        let missing = rules("acme/missing").unwrap_err().to_string();
        let expected = format!(
            "Config block uses: acme/missing was not found in {}. Put YAML at registry/acme/missing.yaml (or missing@<version>.yaml). Remote registries are not supported.",
            dir.path().display()
        );
        assert_eq!(missing, expected);
    }

    #[test]
    fn a_missing_secret_is_marked() {
        let secrets = |name: &str| (name == "SET").then(|| "from-env".to_string());
        let config = config(json!({ "rules": ["${{ secrets.SET }}", "${{secrets.UNSET}}", "${{ other.SET }}"] }));
        let rules = unroll(&config, Path::new("/none"), &secrets).unwrap()["rules"].clone();
        assert_eq!(rules, json!(["from-env", "${{ secrets.not_found:UNSET }}", "${{ other.SET }}"]));
        let uneven = json!({ "name": "n", "version": "1", "rules": ["${{ secrets.a/b }}"] });
        assert_eq!(unroll(&uneven, Path::new("/none"), &secrets).unwrap_err().to_string(), "Invalid FQSN format: package slug must have two parts");
        assert_eq!(from_environment("KNOX_MISSING_SECRET_THAT_SHOULD_NOT_EXIST"), None);
    }

    #[test]
    fn an_error_does_not_show_secrets() {
        let config = config(json!({ "rules": ["${{ secrets.KEY }}"] }));
        let error = unroll(&config, Path::new("/none"), &|_| Some("12345".into())).unwrap_err().to_string();
        assert!(error.contains("expected string, received number") && error.contains("${{ secrets.//KEY }}") && !error.contains("12345"), "{error}");
    }
}
