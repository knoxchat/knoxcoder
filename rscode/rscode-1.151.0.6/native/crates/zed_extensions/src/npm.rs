//! The `nodejs` interface on the port's JavaScript runtime: `node-binary-path` is the bundled Bun, packages install
//! with `bun add` into the extension's work directory, versions come from the npm registry and its `node_modules`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Bun's absolute path: the one next to the app, else the first on `PATH`.
pub(crate) fn node_binary_path() -> Result<PathBuf, String> {
    let bun = exthost::Runtime::Bun.executable();
    if bun.is_absolute() {
        return Ok(bun);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).map(|folder| folder.join(&bun)).find(|candidate| crate::host::is_executable(candidate)).ok_or_else(|| "bun is not installed".to_owned())
}

pub(crate) fn latest_version(registry: &str, package: &str) -> Result<String, String> {
    let url = format!("{registry}/{}", package.replace('/', "%2F"));
    let body = crate::http::get(&url, &[("Accept", "application/vnd.npm.install-v1+json")])?;
    let metadata: serde_json::Value = serde_json::from_slice(&body).map_err(|error| format!("{url}: {error}"))?;
    metadata["dist-tags"]["latest"].as_str().map(str::to_owned).ok_or_else(|| format!("{package} has no latest version"))
}

pub(crate) fn installed_version(work_dir: &Path, package: &str) -> Result<Option<String>, String> {
    check_name(package)?;
    let manifest = work_dir.join("node_modules").join(package).join("package.json");
    let Ok(contents) = std::fs::read(&manifest) else { return Ok(None) };
    let value: serde_json::Value = serde_json::from_slice(&contents).map_err(|error| format!("{}: {error}", manifest.display()))?;
    Ok(value["version"].as_str().map(str::to_owned))
}

/// `bun add --exact <package>@<version>` in the work directory, killed when the extension stops or `limit` passes.
pub(crate) fn install(work_dir: &Path, package: &str, version: &str, stopped: &AtomicBool, limit: Duration) -> Result<(), String> {
    check_name(package)?;
    std::fs::create_dir_all(work_dir).map_err(|error| format!("{}: {error}", work_dir.display()))?;
    let mut bun = Command::new(node_binary_path()?);
    bun.args(["add", "--exact", &format!("{package}@{version}")]).current_dir(work_dir);
    exthost::hide_console(&mut bun);
    let output = crate::process::output(bun, &format!("bun add {package}@{version}"), stopped, limit)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("bun add {package}@{version}: {}", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

/// npm's rules for a package name: `name` or `@scope/name`, each part of URL-safe characters and not starting with
/// `.` or `_`, so a name never leaves `node_modules`.
fn check_name(package: &str) -> Result<(), String> {
    let parts: Vec<&str> = match package.strip_prefix('@') {
        Some(scoped) => scoped.split('/').collect(),
        None => vec![package],
    };
    let valid_part = |part: &&str| !part.is_empty() && !part.starts_with(['.', '_']) && part.chars().all(|character| character.is_ascii_alphanumeric() || "-._~".contains(character));
    if package.len() <= 214 && parts.len() == 1 + usize::from(package.starts_with('@')) && parts.iter().all(valid_part) {
        Ok(())
    } else {
        Err(format!("'{package}' is not an npm package name"))
    }
}

#[cfg(test)]
mod tests {
    use super::check_name;

    #[test]
    fn a_package_name_stays_inside_node_modules() {
        for name in ["typescript", "@vue/language-server", "lodash.merge", "a-b_c~d"] {
            assert_eq!(check_name(name), Ok(()), "{name}");
        }
        for name in ["", "..", "../escape", "@scope/../x", "@scope", "@scope/a/b", "_private", ".hidden", "a/b", "a b", "/abs"] {
            assert!(check_name(name).is_err(), "{name}");
        }
    }
}
