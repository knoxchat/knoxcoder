// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files Knox may show the model by itself: not those that `.gitignore` or `.knoxignore` leave out, and none with secrets.

use knox_config::walk::IgnoreLayers;
use knox_types::Ide;
use knox_util::redact::is_sensitive_secret_file;
use knox_util::uri;
use std::collections::HashSet;

/// Reads the ignore files on the way to each file it is asked about, once.
pub(crate) struct Visibility<'a> {
    ide: &'a dyn Ide,
    dirs: &'a [String],
    layers: IgnoreLayers,
    folders: HashSet<String>,
}

impl<'a> Visibility<'a> {
    pub fn new(ide: &'a dyn Ide, dirs: &'a [String]) -> Self {
        Self { ide, dirs, layers: IgnoreLayers::default(), folders: HashSet::new() }
    }

    /// Whether the model may see the file. Outside the workspace there are no ignore files, only secrets.
    pub async fn shows(&mut self, file: &str) -> bool {
        if is_sensitive_secret_file(&uri::to_path(file).to_string_lossy()) {
            return false;
        }
        for dir in self.dirs.iter().filter(|dir| is_inside(file, dir)) {
            let mut folder = uri::parent(file);
            while let Some(open) = folder.filter(|open| *open == dir.trim_end_matches('/') || is_inside(open, dir)) {
                if !self.folders.insert(open.to_string()) {
                    break;
                }
                for name in knox_config::walk::IGNORE_FILES {
                    self.layers.read(self.ide, open, name).await;
                }
                folder = uri::parent(open);
            }
        }
        !self.layers.ignores(file, false)
    }
}

pub(crate) fn is_inside(uri: &str, dir: &str) -> bool {
    uri.strip_prefix(dir.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::World;

    #[tokio::test]
    async fn ignored_files_and_secrets_are_not_shown() {
        let world = World::named("app");
        world.put("src/.knoxignore", "drafts/\n");
        let dirs = [world.root.clone()];
        let ide = world.ide();
        let mut visibility = Visibility::new(&*ide, &dirs);
        for (name, shown) in [
            ("src/app.ts", true),
            ("src/old.bak", false),
            ("private/keys.ts", false),
            ("generated/api.ts", false),
            ("src/drafts/a/b.ts", false),
            ("docs/drafts/a.ts", true),
            (".env", false),
        ] {
            assert_eq!(visibility.shows(&ide.0.at(name)).await, shown, "{name}");
        }
        assert!(visibility.shows("file:///tmp/knox-fixture/other/a.bak").await);
        assert!(!visibility.shows("file:///tmp/knox-fixture/other/.env").await);
    }
}
