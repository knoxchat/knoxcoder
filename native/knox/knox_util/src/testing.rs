// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Folders for tests of any Knox crate.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A new folder that is removed with the value.
pub struct TempDir(PathBuf);

impl TempDir {
    #[expect(clippy::expect_used, reason = "a test cannot go on without its folder")]
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("knox-{name}-{}", crate::crypto::uuid()));
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        // macOS: `/var` is a link to `/private/var`, and code under test resolves links.
        Self(crate::paths::real(&dir).unwrap_or(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A leftover temporary folder does no harm.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// For a test that waits in a loop: it fails after 20 seconds and does not hang. They are real seconds, also when the clock of tokio is
/// paused.
pub struct Patience(Instant);

impl Default for Patience {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Patience {
    #[track_caller]
    pub fn check(&self) {
        assert!(self.0.elapsed() < Duration::from_secs(20), "it did not happen in 20 seconds");
    }

    /// Lets others go on for a moment.
    pub async fn wait(&self) {
        self.check();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// `text` as a fixture made on Linux has it: `name` for the folder `dir`, as a path or in a URI, and `/` in the path that follows.
pub fn like_fixture(text: &str, dir: &Path, name: &str) -> String {
    let path = dir.display().to_string();
    if !cfg!(windows) {
        return text.replace(&path, name);
    }
    let without_scheme = |uri: String| uri.trim_start_matches("file://").to_owned();
    let forms = [without_scheme(crate::uri::editor_uri(dir)), without_scheme(crate::uri::from_path(dir)), path.replace('\\', "/"), path];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, form)) = forms.iter().filter_map(|form| Some((rest.find(form.as_str())?, form))).min_by_key(|(at, _)| *at) {
        out.push_str(&rest[..at]);
        out.push_str(name);
        rest = &rest[at + form.len()..];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'`<>|*?:,;)]}".contains(c)).unwrap_or(rest.len());
        out.push_str(&rest[..end].replace('\\', "/"));
        rest = &rest[end..];
    }
    out + rest
}

/// [`like_fixture`] for every text in `value`, also for the names of its fields.
pub fn value_like_fixture(value: &Value, dir: &Path, name: &str) -> Value {
    let text = |text: &str| like_fixture(text, dir, name);
    match value {
        Value::String(string) => Value::String(text(string)),
        Value::Array(items) => items.iter().map(|item| value_like_fixture(item, dir, name)).collect(),
        Value::Object(fields) => Value::Object(fields.iter().map(|(key, value)| (text(key), value_like_fixture(value, dir, name))).collect()),
        value => value.clone(),
    }
}

/// A link to a folder that anybody may make on Windows. A symbolic link needs a right there.
#[cfg(windows)]
pub fn junction(target: &Path, at: &Path) {
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([at, target]).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
}

/// An empty `~/.knoxcoder` for this thread.
pub struct GlobalDir {
    dir: TempDir,
    before: Option<PathBuf>,
}

impl GlobalDir {
    #[expect(clippy::new_without_default, reason = "it changes the thread, which a default should not")]
    pub fn new() -> Self {
        let dir = TempDir::new("global");
        let before = crate::paths::set_override(Some(dir.path().to_path_buf()));
        Self { dir, before }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for GlobalDir {
    fn drop(&mut self) {
        crate::paths::set_override(self.before.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_folder_is_named_as_in_a_fixture() {
        let dir = TempDir::new("fixture");
        let (file, uri) = (dir.path().join("a").join("b.ts"), crate::uri::editor_uri(&dir.path().join("a")));
        let value = json!({ uri: format!("`{}` is in {}", file.display(), dir.path().display()), "other": [1, "a\\b"] });
        assert_eq!(value_like_fixture(&value, dir.path(), "/ws"), json!({ "file:///ws/a": "`/ws/a/b.ts` is in /ws", "other": [1, "a\\b"] }));
    }
}
