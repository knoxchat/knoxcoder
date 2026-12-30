// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Folders for tests of any Knox crate.

use std::path::{Path, PathBuf};

/// A new folder that is removed with the value.
pub struct TempDir(PathBuf);

impl TempDir {
    #[expect(clippy::expect_used, reason = "a test cannot go on without its folder")]
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("knox-{name}-{}", crate::crypto::uuid()));
        std::fs::create_dir_all(&dir).expect("a temporary folder");
        // macOS: `/var` is a link to `/private/var`, and code under test resolves links.
        Self(dir.canonicalize().unwrap_or(dir))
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
