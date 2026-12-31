//! textFileEditorTracker.ts `ensureDirtyTextFilesAreOpened`: a text file or untitled model that turns dirty without
//! an editor of its own (an edit in a diff or multi diff side, or by an extension) opens as an inactive pinned editor
//! 800ms later, unless a short auto save delay saves it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, Task};

use super::Workbench;

const DIRTY_TEXT_FILE_TRACKER_DELAY: Duration = Duration::from_millis(800);

#[derive(Default)]
pub(super) struct TextFileEditorTracker {
    dirty: HashSet<(String, PathBuf)>,
    /// `RunOnceWorker`: the models that turned dirty since the scheduled run.
    turned_dirty: Vec<(String, PathBuf)>,
    scheduled: Option<Task<()>>,
}

impl Workbench {
    /// `textFileService.files.onDidChangeDirty` and `untitled.onDidChangeDirty`, for models that turn dirty.
    pub(super) fn track_dirty_text_files(&mut self, cx: &mut Context<Self>) {
        let dirty: HashSet<(String, PathBuf)> = self
            .editors
            .all_editors()
            .filter(|model| matches!(model.document().scheme.as_str(), "file" | "untitled") && model.is_dirty())
            .map(|model| (model.document().scheme.clone(), model.document().path.clone()))
            .collect();
        let tracker = &mut self.text_file_editor_tracker;
        for resource in dirty.difference(&tracker.dirty) {
            if !tracker.turned_dirty.contains(resource) {
                tracker.turned_dirty.push(resource.clone());
            }
        }
        tracker.dirty = dirty;
        if tracker.turned_dirty.is_empty() || tracker.scheduled.is_some() {
            return;
        }
        tracker.scheduled = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(DIRTY_TEXT_FILE_TRACKER_DELAY).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.ensure_dirty_text_files_are_opened();
                // The opened tabs reach the host: TypeScript validates only files with a text tab.
                workbench.editors_changed(cx);
            });
        }));
    }

    fn ensure_dirty_text_files_are_opened(&mut self) {
        let tracker = &mut self.text_file_editor_tracker;
        tracker.scheduled = None;
        for (scheme, path) in std::mem::take(&mut tracker.turned_dirty) {
            let Some(model) = self.editors.model(&scheme, &path) else { continue };
            if !model.is_dirty() || self.editor_is_saving(model) {
                continue;
            }
            // editorService.ts `isOpened` matches an editor's resource: a diff or merge editor's edited side.
            if !self.editors.all_tabs().any(|tab| self.editors.editor_model(tab).document().is(&scheme, &path)) {
                self.editors.open_inactive(&scheme, &path);
            }
        }
    }
}
