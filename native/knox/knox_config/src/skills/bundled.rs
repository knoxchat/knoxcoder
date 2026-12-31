// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The skills that come with Knox (HL-40, RL-18). They are files on disk like all others, because the model reads their scripts.

use anyhow::{Context, Result};
use knox_util::{atomic, paths};
use std::path::PathBuf;

macro_rules! files {
    ($($name:literal: $mode:expr),* $(,)?) => {
        /// Path, permissions and text.
        const FILES: &[(&str, Option<u32>, &str)] = &[$(($name, $mode, include_str!(concat!("../../skills/", $name)))),*];
    };
}

files! {
    "gdb/SKILL.md": None,
    "kbuild/SKILL.md": None,
    "linux-kernel/SKILL.md": None,
    "qemu/SKILL.md": None,
    "rust/SKILL.md": None,
    "rust/scripts/pre-commit.sh": Some(0o755),
}

pub(crate) fn text(name: &str) -> Option<&'static str> {
    FILES.iter().find(|(file, ..)| *file == name).map(|(.., text)| *text)
}

/// The folder of the shipped skills, up to date.
pub fn bundled() -> Result<PathBuf> {
    let folder = paths::global().join("cache/bundled-skills");
    for (name, mode, text) in FILES {
        let file = folder.join(name);
        if std::fs::read(&file).is_ok_and(|current| current == text.as_bytes()) {
            continue;
        }
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic::write_with_mode(&file, text, *mode).with_context(|| format!("Could not write {}", file.display()))?;
    }
    Ok(folder)
}
