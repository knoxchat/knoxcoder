// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `org.yaml` and the charters of a workspace, for the two that may write them: the person at the editor, and a decision that the
//! CEO approved. No seat has a way to get here (contract I-5).

use crate::chart::WORKSPACE_ORG_YAML;
use crate::charter::{WORKSPACE_ROLES_DIR, head::is_name};
use crate::files::read_text;
use anyhow::{Context, Result, ensure};
use knox_util::{atomic, crypto};
use std::fs;
use std::path::{Path, PathBuf};

/// Names a text in a proposal or an edit: the first 16 digits of its SHA-256.
pub(crate) fn short_hash(text: &str) -> String {
    crypto::sha256_hex(text)[..16].into()
}

#[derive(Clone)]
pub struct OrgFiles {
    root: PathBuf,
}

impl OrgFiles {
    /// Of the first folder of the workspace.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn org_yaml(&self) -> PathBuf {
        self.root.join(WORKSPACE_ORG_YAML)
    }

    /// `None` without a file.
    pub fn read_org_yaml(&self) -> Result<Option<String>> {
        read_text(&self.org_yaml()).with_context(|| WORKSPACE_ORG_YAML)
    }

    pub fn write_org_yaml(&self, text: &str) -> Result<PathBuf> {
        write(self.org_yaml(), text)
    }

    fn charter(&self, name: &str) -> Result<PathBuf> {
        ensure!(is_name(name), "no charter can be named \"{name}\"");
        // Part by part: on Windows `join` would leave the `/` in a path that people see.
        Ok(self.root.join(WORKSPACE_ROLES_DIR.split('/').collect::<PathBuf>()).join(format!("{name}.md")))
    }

    pub fn read_charter(&self, name: &str) -> Result<Option<String>> {
        read_text(&self.charter(name)?).with_context(|| format!("{WORKSPACE_ROLES_DIR}/{name}.md"))
    }

    pub fn write_charter(&self, name: &str, text: &str) -> Result<PathBuf> {
        write(self.charter(name)?, text)
    }

    /// Writes a charter that does not exist yet.
    pub fn create_charter(&self, name: &str, text: &str) -> Result<PathBuf> {
        ensure!(self.read_charter(name)?.is_none(), "a charter named {name} already exists; nothing was overwritten");
        self.write_charter(name, text)
    }
}

fn write(file: PathBuf, text: &str) -> Result<PathBuf> {
    let written = fs::create_dir_all(file.parent().unwrap_or(&file)).and_then(|()| atomic::write(&file, text));
    written.with_context(|| format!("cannot write {}", file.display()))?;
    Ok(file)
}
