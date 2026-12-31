// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The dialogs before files are restored, and of two checkpoints that are compared (`dialogs.ts`).

use std::collections::HashSet;

use indexmap::IndexSet;
use knox_types::checkpoint::{FailedFile, RestorePreview, RestorePreviewFile};
use knox_util::js;

use super::details::cut_name;
use super::diff_view::DiffView;
use crate::text::Text;

/// What a restore does to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreAction {
    Overwrite,
    Create,
    /// The checkpoint does not have it.
    Delete,
}

impl RestoreAction {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Overwrite => "restorePreviewWillOverwrite",
            Self::Create => "restorePreviewWillCreate",
            Self::Delete => "restorePreviewWillDelete",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreFile {
    pub path: String,
    pub action: RestoreAction,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: u32,
}

impl From<RestorePreviewFile> for RestoreFile {
    fn from(file: RestorePreviewFile) -> Self {
        let action = match file.action.as_str() {
            "create" => RestoreAction::Create,
            "delete" => RestoreAction::Delete,
            _ => RestoreAction::Overwrite,
        };
        Self { path: file.relative_path, action, additions: file.additions, deletions: file.deletions, hunks: file.hunk_count }
    }
}

/// What a restore would change now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    pub description: String,
    pub modified: u32,
    pub added: u32,
    pub deleted: u32,
    /// Files that are written.
    pub writes: Vec<RestoreFile>,
    /// Files that the checkpoint does not have. They stay unless the user ticks them, or the box to remove them.
    pub extras: Vec<RestoreFile>,
    /// `path (reason)`
    pub skipped: String,
    /// The host found no file at all.
    pub is_empty: bool,
    write_paths: Vec<String>,
    extra_paths: IndexSet<String>,
}

impl From<RestorePreview> for Preview {
    fn from(preview: RestorePreview) -> Self {
        let files = preview.files.into_iter().filter(|file| !file.relative_path.is_empty()).map(RestoreFile::from);
        let (mut extras, writes): (Vec<_>, Vec<_>) = files.partition(|file| file.action == RestoreAction::Delete);
        let is_empty = extras.is_empty() && writes.is_empty();
        let mut seen: HashSet<String> = extras.iter().map(|file| file.path.clone()).collect();
        for path in &preview.extra_paths {
            if seen.insert(path.clone()) {
                extras.push(RestoreFile { path: path.clone(), action: RestoreAction::Delete, additions: 0, deletions: 0, hunks: 0 });
            }
        }
        let skipped: Vec<String> = preview.skipped_files.iter().map(|file| format!("{} ({})", file.path, file.reason)).collect();
        Self {
            description: preview.description,
            modified: preview.modified,
            added: preview.added,
            deleted: preview.deleted,
            writes,
            extras,
            skipped: skipped.join(", "),
            is_empty,
            write_paths: preview.write_paths,
            extra_paths: preview.extra_paths.into_iter().collect(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RestoreDialog {
    pub id: String,
    /// The description of the checkpoint, when it is known here.
    pub(crate) description: String,
    pub rewinds_memory: bool,
    pub is_loading: bool,
    pub preview: Option<Preview>,
    pub error: Option<Text>,
    selected: IndexSet<String>,
    /// "Restore all" also removes the files that the checkpoint does not have.
    pub removes_extras: bool,
    pub shows_diff: bool,
    pub diff: Option<DiffView>,
    /// A restore runs. The dialog cannot be closed.
    pub is_restoring: bool,
}

impl RestoreDialog {
    pub(crate) fn new(id: &str, description: String, rewinds_memory: bool) -> Self {
        Self { id: id.into(), description, rewinds_memory, is_loading: true, ..Self::default() }
    }

    pub(crate) fn show(&mut self, preview: Preview) {
        self.selected = preview.write_paths.iter().cloned().collect();
        (self.is_loading, self.preview) = (false, Some(preview));
    }

    pub(crate) fn fail(&mut self, error: Text) {
        (self.is_loading, self.error) = (false, Some(error));
    }

    pub fn subtitle(&self) -> Text {
        let previewed = self.preview.as_ref().map(|preview| &preview.description);
        let name = [Some(&self.description), previewed].into_iter().flatten().find(|name| !name.is_empty());
        name.map_or(Text::key("restorePreviewSubtitle"), |name| Text::Plain(name.clone()))
    }

    pub fn is_selected(&self, path: &str) -> bool {
        self.selected.contains(path)
    }

    pub(crate) fn select(&mut self, path: &str, is_selected: bool) {
        if is_selected {
            self.selected.insert(path.into());
        } else {
            self.selected.shift_remove(path);
        }
    }

    /// Every file that is written is ticked.
    pub fn is_all_selected(&self) -> bool {
        self.preview.as_ref().is_some_and(|preview| !preview.writes.is_empty() && preview.writes.iter().all(|file| self.is_selected(&file.path)))
    }

    /// Ticks the files that are written, or none of them. The others stay as they are.
    pub(crate) fn select_all(&mut self, is_selected: bool) {
        let Some(preview) = &self.preview else { return };
        let extras = self.selected.iter().filter(|path| preview.extra_paths.contains(*path)).cloned();
        let writes = preview.write_paths.iter().filter(|_| is_selected).cloned();
        self.selected = writes.chain(extras).collect();
    }

    pub fn selected_label(&self) -> Text {
        Text::with("restoreSelectedCount", &[("count", &self.selected.len())])
    }

    pub fn all_label_key(&self) -> &'static str {
        if self.preview.as_ref().is_some_and(|preview| preview.is_empty) { "restoreAnyway" } else { "restoreAll" }
    }

    /// Nothing is restored without a preview.
    pub fn can_restore_all(&self) -> bool {
        !self.is_restoring && !self.is_loading && self.preview.is_some()
    }

    pub fn can_restore_selected(&self) -> bool {
        self.can_restore_all() && !self.selected.is_empty()
    }

    /// The ticked files that the preview has.
    pub(crate) fn paths(&self) -> Vec<String> {
        let Some(preview) = &self.preview else { return Vec::new() };
        let is_known = |path: &&String| preview.extra_paths.contains(*path) || preview.write_paths.contains(path);
        self.selected.iter().filter(is_known).cloned().collect()
    }

    /// "Restore all" leaves files that only the workspace has, until the user ticks the box.
    pub(crate) fn cleans_up(&self) -> bool {
        self.removes_extras || self.preview.as_ref().is_some_and(|preview| preview.extra_paths.is_empty())
    }
}

/// Why a restore did not work.
pub(crate) fn failure(message: Option<&str>, failed: &[FailedFile]) -> Text {
    let texts = message.into_iter().chain(failed.first().map(|file| file.error.as_str()));
    let text = texts.map(js::trim).find(|text| !text.is_empty());
    text.map_or(Text::key("restoreFailed"), |text| Text::Plain(text.into()))
}

/// Two checkpoints side by side.
#[derive(Clone, Debug, Default)]
pub struct CompareDialog {
    /// The descriptions, or the ids.
    pub(crate) names: [String; 2],
    pub is_loading: bool,
    pub error_key: Option<&'static str>,
    pub diff: Option<DiffView>,
}

impl CompareDialog {
    pub fn subtitle(&self) -> String {
        let [left, right] = [0, 1].map(|side| cut_name(&self.names[side]));
        format!("{left} → {right}")
    }
}

#[cfg(test)]
mod tests {
    use knox_types::checkpoint::SkippedFile;
    use knox_util::i18n::Language;

    use super::*;
    use crate::text::assert_translated;

    fn preview() -> RestorePreview {
        let file =
            |path: &str, action: &str| RestorePreviewFile { relative_path: path.into(), action: action.into(), additions: 1, deletions: 2, hunk_count: 1 };
        RestorePreview {
            checkpoint_id: "cp".into(),
            description: "Before".into(),
            files: vec![file("a.ts", "overwrite"), file("b.ts", "create"), file("old.ts", "delete"), file("", "create")],
            write_paths: vec!["a.ts".into(), "b.ts".into()],
            extra_paths: vec!["old.ts".into(), "new.ts".into()],
            skipped_files: vec![SkippedFile { path: "big.bin".into(), reason: "too_large".into() }],
            ..RestorePreview::default()
        }
    }

    #[test]
    fn a_preview() {
        let preview = Preview::from(preview());
        let show = |files: &[RestoreFile]| files.iter().map(|file| (file.path.clone(), file.action)).collect::<Vec<_>>();
        assert_eq!(show(&preview.writes), [("a.ts".into(), RestoreAction::Overwrite), ("b.ts".into(), RestoreAction::Create)]);
        assert_eq!(show(&preview.extras), [("old.ts".into(), RestoreAction::Delete), ("new.ts".into(), RestoreAction::Delete)]);
        assert_eq!((preview.skipped.as_str(), preview.is_empty), ("big.bin (too_large)", false));
        assert_translated([RestoreAction::Overwrite, RestoreAction::Create, RestoreAction::Delete].map(RestoreAction::label_key));
    }

    #[test]
    fn files_that_the_checkpoint_does_not_have_need_a_tick() {
        let mut dialog = RestoreDialog::new("cp", String::new(), false);
        assert!(!dialog.can_restore_all() && !dialog.cleans_up());
        assert_eq!(dialog.subtitle(), Text::key("restorePreviewSubtitle"));
        dialog.show(preview().into());
        assert!(dialog.can_restore_all() && dialog.is_all_selected() && !dialog.cleans_up());
        assert_eq!((dialog.paths(), dialog.subtitle()), (vec!["a.ts".into(), "b.ts".into()], Text::Plain("Before".into())));
        dialog.select("old.ts", true);
        dialog.select("a.ts", false);
        dialog.select("not-in-the-preview.ts", true);
        assert_eq!((dialog.paths(), dialog.is_all_selected()), (vec!["b.ts".into(), "old.ts".into()], false));
        dialog.select_all(true);
        assert_eq!(dialog.paths(), ["a.ts", "b.ts", "old.ts"]);
        dialog.select_all(false);
        assert_eq!((dialog.paths(), dialog.selected_label().show(Language::English).contains('1')), (vec!["old.ts".to_string()], true));
        dialog.select("old.ts", false);
        assert!(!dialog.can_restore_selected() && dialog.can_restore_all());
        dialog.removes_extras = true;
        assert!(dialog.cleans_up());
        dialog.is_restoring = true;
        assert!(!dialog.can_restore_all());
    }

    #[test]
    fn nothing_to_restore() {
        let mut dialog = RestoreDialog::new("cp", "Mine".into(), true);
        dialog.show(RestorePreview::default().into());
        assert_eq!((dialog.all_label_key(), dialog.subtitle()), ("restoreAnyway", Text::Plain("Mine".into())));
        assert!(dialog.can_restore_all() && !dialog.can_restore_selected() && dialog.cleans_up() && !dialog.is_all_selected());
        dialog = RestoreDialog::new("cp", String::new(), true);
        dialog.fail(Text::key("restorePreviewFailed"));
        assert!(!dialog.can_restore_all() && dialog.preview.is_none());
        assert_translated(["restoreAnyway", "restoreAll", "restoreSelectedCount", "restorePreviewSubtitle", "restorePreviewFailed", "restoreFailed"]);
    }

    #[test]
    fn why_it_failed() {
        let failed = [FailedFile { path: "a".into(), error: " locked ".into() }];
        assert_eq!(failure(Some(" disk full "), &failed), Text::Plain("disk full".into()));
        assert_eq!(failure(Some(" "), &failed), Text::Plain("locked".into()));
        assert_eq!(failure(None, &[]), Text::key("restoreFailed"));
    }
}
