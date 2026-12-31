// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/init`: writes an `AGENTS.md` from what the repository shows (`init.ts`).

use super::{Call, Output, answer};
use crate::context::codebase_card;
use anyhow::Result;
use knox_config::rules::agents_md::{self, Project};
use knox_types::{FileType, Ide};
use knox_util::log::Logger;
use knox_util::oracle::Probe;
use knox_util::uri;

const LOG: Logger = Logger("/init");

async fn text_of(ide: &dyn Ide, root: &str, names: &[String], name: &str) -> Option<String> {
    if !names.iter().any(|other| other == name) {
        return None;
    }
    let read = async { ide.read_file(&uri::join(root, &[name])?).await };
    read.await.inspect_err(|error| LOG.warn(format_args!("{name} cannot be read: {error}"))).ok()
}

async fn init(call: Call) -> Result<String> {
    let ide = &*call.cx.ide;
    let dirs = ide.workspace_dirs().await?;
    let Some(root) = dirs.first() else { return Ok("No workspace directory found.".into()) };
    let target = uri::join(root, &["AGENTS.md"])?;
    if !re!(r"(^|\s)--force\b").is_match(&call.input) && ide.file_exists(&target).await? {
        return Ok("AGENTS.md already exists. Run `/init --force` to replace it, or edit it directly.".into());
    }
    let entries = ide.list_dir(root).await.unwrap_or_else(|error| {
        LOG.warn(format_args!("{root} cannot be listed: {error}"));
        Vec::new()
    });
    let folders: Vec<String> = entries.iter().filter(|(_, kind)| *kind == FileType::Directory).map(|(name, _)| name.clone()).collect();
    let names: Vec<String> = entries.into_iter().map(|(name, _)| name).collect();
    let package_json = text_of(ide, root, &names, "package.json").await;
    let pyproject = text_of(ide, root, &names, "pyproject.toml").await;
    let text = agents_md::build(Project {
        name: &uri::basename(root),
        probe: Probe { entries: &names, package_json: package_json.as_deref(), pyproject: pyproject.as_deref() },
        folders: &folders,
        codebase_card: codebase_card::load(ide).await.as_deref(),
        has_tests: names.iter().any(|name| re!(r"^(tests?|__tests__|spec)$").is_match(name)),
    });
    ide.write_file(&target, &text).await?;
    Ok(format!("Created `AGENTS.md` ({} lines). Review it and fill in the TODO items.", text.split('\n').count()))
}

pub fn run(call: Call) -> Output {
    answer(init(call))
}
