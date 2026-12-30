// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Versions of the user's files in `~/.knoxcoder` (`core/util/schemaVersions.ts`).
//!
//! 0 = written before versions existed. Readers accept every version and never refuse newer data; a writer keeps one
//! backup of a file whose version is not its own, so nothing is lost either way.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// `sessions/<id>.json`. `sessions.json` stays a bare array, so an older build still reads it.
pub const SESSION_SCHEMA_VERSION: u64 = 1;

pub const SUPPORTED_CONFIG_SCHEMAS: &[&str] = &["v1"];

/// Copies `file` to `<file>.v<version>.bak` when it exists and the backup does not; the path of a new backup.
pub fn backup_once(file: &Path, version: impl std::fmt::Display) -> Option<PathBuf> {
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".v{version}.bak"));
    let backup = PathBuf::from(name);
    if !file.exists() || backup.exists() {
        return None;
    }
    std::fs::copy(file, &backup).ok().map(|_| backup)
}

pub fn session_version_of(session: &Value) -> u64 {
    session.get("schemaVersion").and_then(Value::as_u64).unwrap_or(0)
}

/// A message when `config.yaml` declares a schema this build does not know.
pub fn config_schema_problem(yaml: &str) -> Option<String> {
    let declared = yaml.lines().find_map(|line| {
        let value = line.strip_prefix("schema:")?.trim_start();
        let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
        let end = value.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '#')).unwrap_or(value.len());
        let rest = value[end..].strip_prefix(['"', '\'']).unwrap_or(&value[end..]).trim_start();
        (end > 0 && (rest.is_empty() || rest.starts_with('#'))).then(|| &value[..end])
    })?;
    (!SUPPORTED_CONFIG_SCHEMAS.contains(&declared)).then(|| {
        format!(
            "config.yaml declares schema \"{declared}\", but this version of Knox supports {}. Some settings may be ignored.",
            SUPPORTED_CONFIG_SCHEMAS.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_schemas() {
        for fine in ["name: x\n", "schema: v1\n", "schema: \"v1\" # current\n", "  schema: v9\n"] {
            assert_eq!(config_schema_problem(fine), None, "{fine}");
        }
        assert!(config_schema_problem("name: x\nschema: 'v2'\n").is_some_and(|message| message.contains("\"v2\"")));
    }

    #[test]
    fn a_backup_is_made_once() {
        let dir = crate::testing::TempDir::new("schema");
        let file = dir.path().join("config.yaml");
        assert_eq!(backup_once(&file, 0), None);
        std::fs::write(&file, "one").unwrap();
        let backup = backup_once(&file, "pre-edit").unwrap();
        assert!(backup.ends_with("config.yaml.vpre-edit.bak"));
        std::fs::write(&file, "two").unwrap();
        assert_eq!(backup_once(&file, "pre-edit"), None);
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "one");
    }
}
