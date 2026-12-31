// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which files of a folder belong to its tree (`treeIgnore.ts`, ORG-188): all that its own ignore files do not exclude, so a folder with
//! git and one without give the same tree. The rules of the innermost `.gitignore` go first, and a folder that is excluded is not entered.
//!
//! `.gitignore` and `.git/info/exclude` are read as files; git does not run. A folder without a `.gitignore` gets a short list of caches
//! and installed packages.

use anyhow::{Context, Result};
use knox_util::gitignore::Gitignore;
use knox_util::js;
use std::path::Path;
use std::sync::Arc;
use std::{fs, io};

/// Never in a tree, whatever the rules say.
const NEVER: [&str; 5] = [".git", "node_modules", ".knox", ".knox-debug", ".DS_Store"];

const WITHOUT_GITIGNORE: &str =
    "__pycache__/\n.pytest_cache/\n.mypy_cache/\n.venv/\nvenv/\ntarget/\ndist/\nbuild/\nout/\ncoverage/\n.next/\n.turbo/\n.gradle/\n*.log\n*.pyc";

pub fn is_never_in_tree(name: &str) -> bool {
    NEVER.contains(&name)
}

#[derive(Clone)]
struct Layer {
    /// Where the rules are, relative to the root and with a slash at the end; empty for the root.
    dir: String,
    rules: Arc<Gitignore>,
    /// The rules exclude the folder that is walked now, or one above it. A rule further in may have brought it back.
    is_excluded: bool,
}

/// The rules for the entries of one folder.
#[derive(Clone)]
pub struct Rules(Vec<Layer>);

/// `None`: there is no file, or nothing in it.
fn read(file: &Path) -> Result<Option<Gitignore>> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        // A folder with this name, or a path through a file.
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::IsADirectory) => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", file.display())),
    };
    let text = String::from_utf8_lossy(&bytes);
    if js::trim(&text).is_empty() {
        return Ok(None);
    }
    Gitignore::case_sensitive([&*text]).map(Some).with_context(|| format!("cannot read the rules in {}", file.display()))
}

impl Rules {
    pub fn of_root(root: &Path) -> Result<Self> {
        let own = match read(&root.join(".gitignore"))? {
            None if !root.join(".gitignore").exists() => Some(Gitignore::new([WITHOUT_GITIGNORE])?),
            own => own,
        };
        let exclude = read(&root.join(".git").join("info").join("exclude"))?;
        let layer = |rules| Layer { dir: String::new(), rules: Arc::new(rules), is_excluded: false };
        Ok(Self([exclude, own].into_iter().flatten().map(layer).collect()))
    }

    /// The rules in the folder `dir`, which these rules let in.
    pub fn enter(&self, root: &Path, dir: &str) -> Result<Self> {
        let path = format!("{dir}/");
        let enter = |layer: &Layer| Layer { is_excluded: layer.is_excluded || layer.rules.excludes(&path[layer.dir.len()..]), ..layer.clone() };
        let mut layers: Vec<Layer> = self.0.iter().map(enter).collect();
        if let Some(rules) = read(&root.join(dir).join(".gitignore"))? {
            layers.push(Layer { dir: path, rules: Arc::new(rules), is_excluded: false });
        }
        Ok(Self(layers))
    }

    /// Whether an entry of the folder is excluded.
    pub fn exclude(&self, path: &str, is_dir: bool) -> bool {
        let path = if is_dir { format!("{path}/") } else { path.to_string() };
        let verdict = |layer: &Layer| if layer.is_excluded { Some(true) } else { layer.rules.verdict(&path[layer.dir.len()..]) };
        self.0.iter().rev().find_map(verdict).unwrap_or(false)
    }
}
