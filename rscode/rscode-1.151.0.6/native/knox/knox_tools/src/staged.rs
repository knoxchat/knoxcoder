// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Staged review (K-026, `core/tools/stagedEdits.ts`): while "Review edits" is on, what tools write stays in memory, and the user
//! applies or discards it. Tools read their own staged text, so a file can be edited twice; commands run against the disk and do not see it.

use crate::edit::matching;
use crate::layer::{IdeLayer, Layered};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::{policy, tool_names as names};
use knox_types::protocol::core::{FailedStagedFile, StagedFile as StagedSummary};
use knox_types::{Ide, Range};
use knox_util::log::Logger;
use knox_util::{atomic, js, line_diff};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const LOG: Logger = Logger("StagedReview");

/// One file: its text on disk when it was first staged and the staged text; `None`: no such file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedFile {
    pub before: Option<String>,
    pub after: Option<String>,
}

impl StagedFile {
    fn is_unchanged(&self) -> bool {
        self.before == self.after
    }

    fn kind(&self) -> &'static str {
        match (&self.before, &self.after) {
            (_, None) => "delete",
            (None, _) => "create",
            _ => "modify",
        }
    }

    /// `stagedDiffText`: `-` and `+` lines with two lines around them.
    pub fn diff_text(&self) -> String {
        const CONTEXT: usize = 2;
        let lines = |text: &Option<String>| text.as_deref().unwrap_or_default().split_inclusive('\n').map(str::to_owned).collect::<Vec<_>>();
        let (old, new) = (lines(&self.before), lines(&self.after));
        let hunks = line_diff::diff(&old, &new);
        let mut out: Vec<String> = Vec::new();
        for (index, hunk) in hunks.iter().enumerate() {
            let mut add = |sign: &str, lines: &[String]| out.extend(lines.iter().map(|line| format!("{sign}{}", line.strip_suffix('\n').unwrap_or(line))));
            if !hunk.same {
                add("-", &old[hunk.old.clone()]);
                add("+", &new[hunk.new.clone()]);
                continue;
            }
            let body = &new[hunk.new.clone()];
            let head = if index == 0 { 0 } else { CONTEXT };
            let tail = if index == hunks.len() - 1 { 0 } else { CONTEXT };
            if body.len() <= head + tail {
                add(" ", body);
            } else {
                add(" ", &body[..head]);
                out.push("...".into());
                out.extend(body[body.len() - tail..].iter().map(|line| format!(" {}", line.strip_suffix('\n').unwrap_or(line))));
            }
        }
        out.join("\n")
    }
}

/// `diffCounts`: lines added and removed, without their order, which is enough for a summary.
fn counts(file: &StagedFile) -> (u32, u32) {
    fn lines(text: &Option<String>) -> Vec<&str> {
        let mut lines = matching::lines(text.as_deref().unwrap_or_default());
        if lines.last() == Some(&"") {
            lines.pop();
        }
        lines
    }
    let mut balance: HashMap<&str, i64> = HashMap::new();
    lines(&file.after).into_iter().for_each(|line| *balance.entry(line).or_default() += 1);
    lines(&file.before).into_iter().for_each(|line| *balance.entry(line).or_default() -= 1);
    let sum = |sign: i64| u32::try_from(balance.values().map(|count| (count * sign).max(0)).sum::<i64>()).unwrap_or(u32::MAX);
    (sum(1), sum(-1))
}

/// What [`StagedEdits::apply`] wrote; files that failed stay staged, so the user can try again.
#[derive(Debug, Default)]
pub struct Applied {
    pub applied: Vec<String>,
    pub failed: Vec<FailedStagedFile>,
}

/// The staged files of one session by URI.
#[derive(Default)]
pub struct StagedEdits {
    files: Mutex<IndexMap<String, StagedFile>>,
    /// Where they are kept, so that they survive a restart ([`crate::review`]).
    store: Option<PathBuf>,
    saving: Mutex<()>,
}

/// The file of a session: `[uri, file]` pairs in the order they were staged.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Stored {
    pub enabled: bool,
    #[serde(default)]
    pub files: Vec<(String, StagedFile)>,
}

impl StagedEdits {
    pub(crate) fn stored_in(store: PathBuf, files: Vec<(String, StagedFile)>) -> Self {
        Self { files: Mutex::new(files.into_iter().collect()), store: Some(store), saving: Mutex::default() }
    }

    fn files(&self) -> MutexGuard<'_, IndexMap<String, StagedFile>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn len(&self) -> usize {
        self.files().len()
    }

    pub fn is_empty(&self) -> bool {
        self.files().is_empty()
    }

    pub fn get(&self, uri: &str) -> Option<StagedFile> {
        self.files().get(uri).cloned()
    }

    /// `listStaged`: without files whose text is again what it was.
    pub fn list(&self) -> Vec<StagedSummary> {
        let files = self.files();
        let changed = files.iter().filter(|(_, file)| !file.is_unchanged());
        changed
            .map(|(uri, file)| {
                let (added, removed) = counts(file);
                StagedSummary { file_uri: uri.clone(), kind: file.kind().into(), added, removed }
            })
            .collect()
    }

    /// `persistReview`. Losing the file costs a restart its staged edits, so a failure is only logged.
    pub(crate) fn save(&self) {
        let Some(store) = &self.store else { return };
        let _in_order = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let files = self.files().iter().map(|(uri, file)| (uri.clone(), file.clone())).collect();
        if let Err(error) = write_json(store, &Stored { enabled: true, files }) {
            LOG.warn(format_args!("staged edits were not saved: {error}"));
        }
    }

    async fn save_in_background(self: &Arc<Self>) {
        let staged = Arc::clone(self);
        if let Err(error) = tokio::task::spawn_blocking(move || staged.save()).await {
            LOG.warn(format_args!("staged edits were not saved: {error}"));
        }
    }

    async fn stage(self: &Arc<Self>, disk: &dyn Ide, uri: &str, after: Option<String>) -> Result<()> {
        if self.get(uri).is_none() {
            // A text that cannot be read must not look like a file that is not there: applying would not delete it.
            let before = if disk.file_exists(uri).await? { Some(disk.read_file(uri).await.with_context(|| format!("Cannot stage {uri}"))?) } else { None };
            self.files().entry(uri.into()).or_insert(StagedFile { before, after: None });
        }
        if let Some(file) = self.files().get_mut(uri) {
            file.after = after;
        }
        self.save_in_background().await;
        Ok(())
    }

    /// `applyStaged`: writes all files, or `only` these, through `ide`. Each target is checked again right before, because a command may
    /// have swapped a folder for a link since.
    pub async fn apply(self: &Arc<Self>, ide: &dyn Ide, only: Option<&[String]>, workspace_dirs: &[String]) -> Applied {
        let chosen: Vec<(String, StagedFile)> =
            self.files().iter().filter(|(uri, _)| only.is_none_or(|only| only.contains(uri))).map(|(uri, file)| (uri.clone(), file.clone())).collect();
        let mut result = Applied::default();
        for (uri, file) in chosen {
            let written = if file.is_unchanged() { Ok(()) } else { write_checked(ide, &uri, &file, workspace_dirs).await };
            match written {
                Ok(()) => {
                    let mut files = self.files();
                    // A tool may have staged more in the meantime.
                    match files.get_mut(&uri) {
                        Some(now) if now.after != file.after => now.before = file.after.clone(),
                        _ => drop(files.shift_remove(&uri)),
                    }
                    if !file.is_unchanged() {
                        result.applied.push(uri);
                    }
                }
                Err(error) => result.failed.push(FailedStagedFile { file_uri: uri, error: error.to_string() }),
            }
        }
        self.save_in_background().await;
        result
    }

    /// `discardStaged`: forgets all files, or `only` these; those that were there.
    pub async fn discard(self: &Arc<Self>, only: Option<&[String]>) -> Vec<String> {
        let dropped = {
            let mut files = self.files();
            let chosen: Vec<String> = only.map_or_else(|| files.keys().cloned().collect(), <[String]>::to_vec);
            chosen.into_iter().filter(|uri| files.shift_remove(uri).is_some()).collect()
        };
        self.save_in_background().await;
        dropped
    }

    /// `stagedDiskNotice`: what the model is told after a command that ran on files without the staged edits.
    pub fn disk_notice(&self, tool_name: &str) -> Option<String> {
        const SHOWN: usize = 8;
        let reads_disk = matches!(tool_name, names::RUN_TERMINAL_COMMAND | names::BUILD | names::DEBUG | names::PTY_START | names::PTY_SEND | names::QEMU);
        let files = self.files();
        if !reads_disk || files.is_empty() {
            return None;
        }
        let shown: Vec<&str> = files.keys().take(SHOWN).map(|uri| uri.strip_prefix("file://").unwrap_or(uri)).collect();
        Some(format!(
            "Note: {} edit(s) are staged for review and NOT on disk yet ({}{}). This command ran against the on-disk files, so its result does not include them. Ask the user to apply the staged edits before relying on tests or builds.",
            files.len(),
            shown.join(", "),
            if files.len() > SHOWN { ", ..." } else { "" }
        ))
    }
}

async fn write_checked(ide: &dyn Ide, uri: &str, file: &StagedFile, workspace_dirs: &[String]) -> Result<()> {
    if let Some(problem) = policy::staged_write_problem(uri, workspace_dirs, None) {
        bail!(problem);
    }
    match &file.after {
        Some(text) => ide.write_file(uri, text).await,
        None => ide.remove_file(uri).await,
    }
}

pub(crate) fn write_json(path: &std::path::Path, value: &impl Serialize) -> Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    Ok(atomic::write(path, js::stringify(value)?)?)
}

/// `wrapIdeForStaging`: an editor whose writes are staged.
pub fn staging_ide(ide: Arc<dyn Ide>, staged: Arc<StagedEdits>) -> Arc<dyn Ide> {
    Arc::new(Layered(Staging { ide, staged }))
}

struct Staging {
    ide: Arc<dyn Ide>,
    staged: Arc<StagedEdits>,
}

impl Staging {
    fn staged_text(&self, uri: &str) -> Option<Result<String>> {
        Some(self.staged.get(uri)?.after.ok_or_else(|| anyhow!("File not found: {uri}")))
    }
}

/// The part of `text` in `range`, whose last line counts.
pub fn text_in(text: &str, range: Range) -> String {
    let [start, end] = [range.start, range.end].map(|at| (at.line as usize, isize::try_from(at.character).unwrap_or(isize::MAX)));
    let lines: Vec<&str> = text.split('\n').collect();
    let Some(chosen) = lines.get(start.0..=end.0.min(lines.len() - 1)).filter(|lines| !lines.is_empty()) else { return String::new() };
    let mut chosen = chosen.to_vec();
    if end.0 < lines.len()
        && let Some(last) = chosen.last_mut()
    {
        *last = js::slice(last, 0, Some(end.1));
    }
    chosen[0] = js::slice(chosen[0], start.1, None);
    chosen.join("\n")
}

#[async_trait]
impl IdeLayer for Staging {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.ide
    }
    async fn read_file(&self, uri: &str) -> Result<String> {
        match self.staged_text(uri) {
            Some(text) => text,
            None => self.ide.read_file(uri).await,
        }
    }
    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String> {
        match self.staged_text(uri) {
            Some(text) => Ok(text_in(&text?, range)),
            None => self.ide.read_range_in_file(uri, range).await,
        }
    }
    async fn file_exists(&self, uri: &str) -> Result<bool> {
        match self.staged.get(uri) {
            Some(file) => Ok(file.after.is_some()),
            None => self.ide.file_exists(uri).await,
        }
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        self.staged.stage(&*self.ide, uri, Some(contents.into())).await
    }
    async fn remove_file(&self, uri: &str) -> Result<()> {
        self.staged.stage(&*self.ide, uri, None).await
    }
    /// There is nothing on disk to save or to open.
    async fn save_file(&self, uri: &str) -> Result<()> {
        if self.staged.get(uri).is_some() { Ok(()) } else { self.ide.save_file(uri).await }
    }
    async fn open_file(&self, uri: &str) -> Result<()> {
        if self.staged.get(uri).is_some() { Ok(()) } else { self.ide.open_file(uri).await }
    }
}

#[cfg(test)]
mod tests;
