// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The viewer of a diff (`checkpoints/diff.ts`): the changed files as a tree, and the lines of one of them.

use std::collections::HashSet;
use std::sync::Arc;

use super::diff::{CheckpointDiff, DiffFile, DiffRow, FileLines};
use crate::text::Text;

/// How every diff of the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffLook {
    /// The old and the new lines below each other, not side by side.
    pub is_unified: bool,
    pub wraps: bool,
    pub hides_tree: bool,
}

impl Default for DiffLook {
    fn default() -> Self {
        Self { is_unified: false, wraps: true, hides_tree: false }
    }
}

/// Where a diff shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffPlace {
    Restore,
    Compare,
    Details,
}

/// The lines of a file, with the rows for the look that was chosen.
#[derive(Clone, Debug)]
pub struct ShownFile {
    index: usize,
    /// `None` for a binary file: see [`DiffFile::binary_sides`].
    pub lines: Option<Arc<FileLines>>,
    pub rows: Arc<Vec<DiffRow>>,
}

#[derive(Clone, Debug)]
pub struct DiffView {
    pub diff: Arc<CheckpointDiff>,
    /// What is compared: the old side, and the new one.
    pub names: [Text; 2],
    /// The entries of the file tree that are not in a closed folder.
    pub tree_rows: Arc<Vec<usize>>,
    closed_folders: HashSet<String>,
    /// The file whose lines show. Another one replaces it as soon as it is compared.
    shown: Option<ShownFile>,
    selected: usize,
    /// The unchanged lines that were opened, by file and line.
    opened: HashSet<(usize, usize)>,
}

impl DiffView {
    /// Compares the lines of the first file: not for the thread that draws.
    pub(crate) fn new(diff: CheckpointDiff, is_with_workspace: bool, look: DiffLook) -> Self {
        let new_name = if is_with_workspace { Text::key("currentWorkspaceOption") } else { Text::Plain(diff.new.description.clone()) };
        let mut view = Self {
            names: [Text::Plain(diff.old.description.clone()), new_name],
            tree_rows: Arc::new(diff.tree.visible(|_| true)),
            diff: Arc::new(diff),
            closed_folders: HashSet::new(),
            shown: None,
            selected: 0,
            opened: HashSet::new(),
        };
        if let Some(lines) = compare_lines(&view.diff, 0) {
            view.show(0, lines, look);
        }
        view
    }

    /// The selected file. There is none when nothing changed.
    pub fn file(&self) -> Option<&DiffFile> {
        self.diff.files.get(self.selected)
    }

    pub fn is_selected(&self, file: usize) -> bool {
        self.selected == file
    }

    /// The lines of the selected file, unless they are still compared.
    pub fn shown(&self) -> Option<&ShownFile> {
        self.shown.as_ref().filter(|shown| shown.index == self.selected)
    }

    pub(crate) fn select(&mut self, file: usize) {
        self.selected = file.min(self.diff.files.len().saturating_sub(1));
    }

    pub(crate) fn show(&mut self, file: usize, lines: Option<Arc<FileLines>>, look: DiffLook) {
        self.shown = Some(ShownFile { index: file, lines, rows: Arc::default() });
        self.lay_out(look);
    }

    /// Computes the rows again, for another look or an opened gap.
    pub(crate) fn lay_out(&mut self, look: DiffLook) {
        let Some(shown) = &mut self.shown else { return };
        let opened = self.opened.iter().filter(|(file, _)| *file == shown.index).map(|(_, start)| *start).collect();
        shown.rows = Arc::new(shown.lines.as_ref().map(|lines| lines.rows(look.is_unified, &opened)).unwrap_or_default());
    }

    pub(crate) fn open_gap(&mut self, start: usize, look: DiffLook) {
        self.opened.insert((self.selected, start));
        self.lay_out(look);
    }

    pub(crate) fn toggle_folder(&mut self, path: &str) {
        if !self.closed_folders.remove(path) {
            self.closed_folders.insert(path.into());
        }
        self.tree_rows = Arc::new(self.diff.tree.visible(|path| !self.closed_folders.contains(path)));
    }

    pub fn is_folder_open(&self, path: &str) -> bool {
        !self.closed_folders.contains(path)
    }
}

/// `None` when there is no such file, `Some(None)` when it is binary.
pub(crate) fn compare_lines(diff: &CheckpointDiff, file: usize) -> Option<Option<Arc<FileLines>>> {
    let file = diff.files.get(file)?;
    Some((!file.is_binary).then(|| Arc::new(FileLines::new(file))))
}

#[cfg(test)]
mod tests {
    use knox_types::checkpoint::CheckpointRef;

    use super::*;
    use crate::checkpoints::diff::Content;

    fn view() -> DiffView {
        let numbered = |first: &str| (0..12).map(|line| if line == 0 { first.into() } else { format!("l{line}") }).collect::<Vec<_>>().join("\n");
        let file = |path: &str, old: String, new: String, encoding: Option<&str>| {
            let content = |text| Some(Content::new(text, encoding.map(String::from)));
            DiffFile::new(path.into(), "modified", None, content(old), content(new))
        };
        let files = [
            file("src/a.ts", numbered("l0"), numbered("changed"), None),
            file("src/b.ts", "x".into(), "y\nz".into(), None),
            file("logo.png", "AAAA".into(), "BBBB".into(), Some("base64")),
        ];
        DiffView::new(CheckpointDiff::new(CheckpointRef::default(), CheckpointRef::default(), files.into_iter()), true, DiffLook::default())
    }

    /// K-08: 1 gap, 3 files, +3 −2.
    #[test]
    fn files_and_gaps() {
        let mut view = view();
        assert_eq!(view.names, [Text::Plain(String::new()), Text::key("currentWorkspaceOption")]);
        assert_eq!((view.diff.files.len(), view.diff.additions, view.diff.deletions), (3, 3, 2));
        let gaps = |view: &DiffView| view.shown().unwrap().rows.iter().filter(|row| matches!(row, DiffRow::Gap { .. })).count();
        assert_eq!((view.file().unwrap().path.as_str(), gaps(&view)), ("src/a.ts", 1));
        view.open_gap(5, DiffLook::default());
        assert_eq!((gaps(&view), view.shown().unwrap().rows.len()), (0, 1 + 12));
        view.lay_out(DiffLook { is_unified: true, ..DiffLook::default() });
        assert_eq!(view.shown().unwrap().rows.len(), 1 + 13, "the gap stays open");

        view.select(1);
        assert!(view.shown().is_none(), "its lines are not compared yet");
        let lines = compare_lines(&view.diff, 1).unwrap();
        view.show(1, lines, DiffLook::default());
        assert_eq!(view.shown().unwrap().rows.len(), 1 + 2);
        let lines = compare_lines(&view.diff, 0).unwrap();
        view.select(0);
        view.show(0, lines, DiffLook::default());
        assert_eq!(gaps(&view), 0);
        assert!(compare_lines(&view.diff, 2).unwrap().is_none() && compare_lines(&view.diff, 3).is_none());
        view.select(9);
        assert_eq!(view.file().unwrap().path, "logo.png");
    }

    #[test]
    fn folders() {
        let mut view = view();
        assert_eq!(view.tree_rows.len(), 4);
        view.toggle_folder("src");
        assert_eq!((view.tree_rows.len(), view.is_folder_open("src")), (2, false));
        view.toggle_folder("src");
        assert_eq!(view.tree_rows.len(), 4);
        let empty = DiffView::new(CheckpointDiff::default(), false, DiffLook::default());
        assert!(empty.file().is_none() && empty.shown().is_none(), "nothing changed");
    }
}
