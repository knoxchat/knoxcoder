// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edits that are not in the workspace yet: the session's worktree, and the review of single files (K-026).

use knox_util::uri;

use super::git::FileType;
use crate::State;
use crate::state::ChatMode;
use crate::text::Text;

fn plural(key: &'static str, plural: &'static str, count: usize) -> &'static str {
    if count == 1 { key } else { plural }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePanel {
    pub title: Text,
    /// Apply and Discard show.
    pub is_active: bool,
    pub can_apply: bool,
    pub can_discard: bool,
    pub path: Option<String>,
    /// Shows instead of the path.
    pub error: Option<String>,
}

impl WorktreePanel {
    pub fn new(state: &State) -> Option<Self> {
        let worktree = &state.panels.worktree;
        let (is_active, count) = (worktree.state.enabled, worktree.state.files.len());
        if state.chat.mode != ChatMode::Agent || (!is_active && worktree.error.is_none()) {
            return None;
        }
        let branch = worktree.state.branch.as_deref().unwrap_or("knox/agent");
        Some(Self {
            title: if is_active {
                Text::with(plural("worktreeActive", "worktreeActive_plural", count), &[("branch", &branch), ("count", &count)])
            } else {
                Text::key("worktreeChip")
            },
            is_active,
            can_apply: is_active && !worktree.busy && count > 0,
            can_discard: is_active && !worktree.busy,
            path: worktree.state.path.clone().filter(|path| !path.is_empty()),
            error: worktree.error.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Added,
    Removed,
    Same,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewFile {
    pub uri: String,
    /// New, edit or delete.
    pub kind_key: &'static str,
    pub file_type: FileType,
    /// In the workspace: relative to it.
    pub name: String,
    pub path: String,
    pub added: u32,
    pub removed: u32,
    /// Apply and Discard of this file.
    pub can_settle: bool,
    /// The diff, while it is open.
    pub diff: Option<Vec<(LineKind, String)>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPanel {
    pub is_open: bool,
    pub title: Text,
    pub error: Option<String>,
    /// Apply all and Discard all.
    pub can_settle_all: bool,
    /// The host works: files and diffs cannot be opened.
    pub is_busy: bool,
    pub files: Vec<ReviewFile>,
}

impl ReviewPanel {
    /// `workspace`: the URI of the folder ([`Controller::workspace`](crate::controller::Controller::workspace)).
    pub fn new(state: &State, workspace: &str) -> Option<Self> {
        let review = &state.panels.review;
        if state.chat.mode != ChatMode::Agent || (!review.enabled && review.error.is_none()) {
            return None;
        }
        let can_settle = !review.busy && !state.chat.is_streaming;
        let folders: Vec<String> = Some(workspace.to_string()).filter(|folder| !folder.is_empty()).into_iter().collect();
        let files = review.files.iter().map(|file| {
            let path = uri::to_path(&file.file_uri).to_string_lossy().into_owned();
            let found = uri::find_in_dirs(&file.file_uri, &folders).ok().filter(|found| found.found_in_dir.is_some());
            let diff = review.open.as_ref().filter(|(open, _)| *open == file.file_uri).map(|(_, diff)| {
                let line = |line: &str| match line.as_bytes().first() {
                    Some(b'+') => (LineKind::Added, line.into()),
                    Some(b'-') => (LineKind::Removed, line.into()),
                    _ => (LineKind::Same, line.into()),
                };
                diff.split('\n').map(line).collect()
            });
            ReviewFile {
                uri: file.file_uri.clone(),
                kind_key: match file.kind.as_str() {
                    "create" => "reviewKind_create",
                    "delete" => "reviewKind_delete",
                    _ => "reviewKind_modify",
                },
                file_type: FileType::new(&path),
                name: found.map_or_else(|| path.clone(), |found| found.relative_path_or_basename),
                path,
                added: file.added,
                removed: file.removed,
                can_settle,
                diff,
            }
        });
        let count = review.files.len();
        Some(Self {
            is_open: state.panels.review_open,
            title: Text::with(plural("reviewPending", "reviewPending_plural", count), &[("count", &count)]),
            error: review.error.clone(),
            can_settle_all: can_settle && count > 0,
            is_busy: review.busy,
            files: files.collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::json;

    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn worktrees() {
        let mut state = State::default();
        assert_eq!(WorktreePanel::new(&state), None);
        state.panels.worktree.error = Some("no git".into());
        let panel = WorktreePanel::new(&state).unwrap();
        assert_eq!((panel.title, panel.is_active, panel.can_discard), (Text::key("worktreeChip"), false, false));
        state.panels.worktree.error = None;
        state.panels.worktree.state = serde_json::from_value(json!({ "enabled": true, "path": "/tmp/tree" })).unwrap();
        let panel = WorktreePanel::new(&state).unwrap();
        assert_eq!((panel.title.show(Language::English), panel.can_apply, panel.can_discard), ("knox/agent · 0 changed files".into(), false, true));
        state.panels.worktree.state.files = vec!["a.ts".into()];
        assert!(WorktreePanel::new(&state).is_some_and(|panel| panel.can_apply && panel.title.show(Language::English).ends_with("1 changed file")));
        state.panels.worktree.busy = true;
        assert!(WorktreePanel::new(&state).is_some_and(|panel| !panel.can_apply && !panel.can_discard));
    }

    #[test]
    fn files_that_wait() {
        let mut state = State::default();
        let show = |state: &State| ReviewPanel::new(state, "file:///tmp/my%20app");
        assert_eq!(show(&state), None);
        let review = &mut state.panels.review;
        review.enabled = true;
        review.files = serde_json::from_value(json!([
            { "fileUri": "file:///tmp/my%20app/src/a%20b.ts", "kind": "create", "added": 3, "removed": 0 },
            { "fileUri": "file:///tmp/other/c.json", "kind": "delete", "added": 0, "removed": 2 },
        ]))
        .unwrap();
        review.open = Some(("file:///tmp/other/c.json".into(), "@@ -1 +0 @@\n-{}\n".into()));
        let panel = show(&state).unwrap();
        assert_eq!((panel.title.show(Language::English), panel.can_settle_all, panel.is_open), ("2 files waiting for review".into(), true, true));
        assert_eq!(
            panel.files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(),
            ["src/a b.ts", if cfg!(windows) { r"\tmp\other\c.json" } else { "/tmp/other/c.json" }]
        );
        let line = |kind, text: &str| (kind, text.to_string());
        let diff = vec![line(LineKind::Same, "@@ -1 +0 @@"), line(LineKind::Removed, "-{}"), line(LineKind::Same, "")];
        assert_eq!((&panel.files[0].diff, &panel.files[1].diff), (&None, &Some(diff)));
        state.chat.is_streaming = true;
        assert!(show(&state).is_some_and(|panel| !panel.can_settle_all && !panel.files[0].can_settle && !panel.is_busy));
        assert_translated(["reviewKind_create", "reviewKind_modify", "reviewKind_delete", "worktreeActive", "worktreeActive_plural", "worktreeChip"]);
    }
}
