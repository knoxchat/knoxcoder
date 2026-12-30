//! editorsObserver.ts `ensureOpenedEditorsLimit`: on an open protect the new editor, on a settings
//! change protect the active one. Close before sending the workbench's tab changes to the host.

use std::cmp::Reverse;

use super::Workbench;
use super::super::terminal_editor::TERMINAL_EDITOR_SCHEME;
use crate::editor::OpenEditor;

impl Workbench {
    pub(in crate::workbench) fn ensure_editor_limit(&mut self, opened: Option<(u32, u32)>) -> bool {
        if self.setting("workbench.editor.limit.enabled") != true {
            return false;
        }
        let Some(limit) = self.setting("workbench.editor.limit.value").as_f64().filter(|limit| *limit > 0.) else { return false };
        let exclude_dirty = self.setting("workbench.editor.limit.excludeDirty") == true;
        let exclude = opened.map(|(_, tab)| tab).or_else(|| self.editors.group_active_tab(self.editor_group_id()).map(|tab| tab.model_id));
        let groups: Vec<_> = self.groups_including_modal().collect();
        if self.setting("workbench.editor.limit.perEditorGroup") != true {
            return self.trim_editors(&groups, limit as usize, exclude_dirty, exclude);
        }
        let mut closed = false;
        for group in groups {
            if opened.is_none_or(|(target, _)| target == group) {
                closed |= self.trim_editors(&[group], limit as usize, exclude_dirty, exclude);
            }
        }
        closed
    }

    fn trim_editors(&mut self, groups: &[u32], limit: usize, exclude_dirty: bool, exclude: Option<u32>) -> bool {
        let mut count = groups.iter().map(|group| self.editors.group_tabs(*group).0.len()).sum::<usize>();
        if count <= limit {
            return false;
        }
        let mut closable = Vec::new();
        for &group in groups {
            for (index, tab) in self.editors.group_tabs(group).0.iter().enumerate() {
                // CustomEditorInput inherits isSaving() = false even with a short file auto save delay.
                if tab.text_model().custom_document_dirty || self.editor_shows_dirty(tab) || self.scratchpad_editor(tab) {
                    if exclude_dirty {
                        count -= 1;
                    }
                    continue;
                }
                // shortcut: keep terminals until terminalEditorInput.ts `showConfirm` can ask before killing a process.
                if !tab.sticky && Some(tab.model_id) != exclude && tab.document().scheme != TERMINAL_EDITOR_SCHEME {
                    closable.push((tab.last_active, group, index));
                }
            }
        }
        if count <= limit || closable.is_empty() {
            return false;
        }
        closable.sort_unstable();
        closable.truncate(count - limit);
        // shortcut: send_tabs sends the final model on group changes, not each intermediate close event.
        // Close the chosen editors in descending index order within each group, preserving focus.
        closable.sort_unstable_by_key(|&(_, group, index)| (group, Reverse(index)));
        for tabs in closable.chunk_by(|a, b| a.1 == b.1) {
            let group = tabs[0].1;
            // Closing the owner removes its secondary group. Never ask with_group to restore that group.
            if self.editors.is_side_group(self.editors.id) {
                let entries = self.editors.group_tabs(group).0;
                if tabs.iter().any(|&(_, _, index)| self.editors.side_by_sides.get(&entries[index].model_id) == Some(&self.editors.id)) {
                    self.leave_side_group();
                }
            }
            self.with_group(group, |workbench| {
                for &(_, _, index) in tabs {
                    workbench.editors.close(index);
                }
            });
            if std::mem::take(&mut self.editors.closed_last_editor) {
                self.close_group_if_empty(group);
            }
        }
        true
    }

    fn scratchpad_editor(&self, tab: &OpenEditor) -> bool {
        let document = tab.document();
        document.scheme == crate::notebook::NOTEBOOK_EDITOR_SCHEME && self.host.notebooks.model(&document.path.to_string_lossy()).is_some_and(|model| model.scratchpad)
    }
}
