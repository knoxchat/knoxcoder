//! progressIndicator.ts `EditorProgressIndicator`: the 2px progress bar of an editor group under its title, shown
//! while go to definition, rename, format and code actions wait (`IEditorProgressService`). Every upstream caller
//! shows the infinite bar, so the discrete one (`show(total)`) has no port.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Context, Div, Task, WeakEntity};

use super::Workbench;

/// The delay of go to definition's, rename's, format's and code actions' `showWhile`.
pub(super) const SHOW_WHILE_DELAY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct EditorProgress {
    bars: HashMap<u32, GroupProgress>,
    next_reporter: u64,
}

struct GroupProgress {
    /// The reporter that showed the progress last: only it hides the progress when done, not those it replaced.
    reporter: u64,
    /// The group's active editor when it showed: another active editor hides it (`GroupModelChangeKind.EDITOR_ACTIVE`).
    /// shortcut: checked when drawn, so the bar shows again if its editor comes back before it is done; a hook on the
    /// group's active editor change would hide it for good, as upstream.
    editor: u32,
    /// When the bar shows, after its delay (`infiniteShownAt`).
    shown_at: Instant,
}

/// The `IProgressRunner` of one `show`.
#[derive(Clone, Copy, Debug)]
pub(super) struct EditorProgressRunner {
    group: u32,
    reporter: u64,
}

impl Workbench {
    /// `show(true, delay)` in the active group; no editor open, no progress. Showing the infinite bar again while it
    /// shows keeps it running (`showInfinite`): only one still waiting for its delay starts again.
    pub(super) fn show_editor_progress(&mut self, delay: Duration, cx: &mut Context<Self>) -> Option<EditorProgressRunner> {
        let editor = self.editors.active()?.model_id;
        let group = self.editors.id;
        let progress = &mut self.editor_progress;
        progress.next_reporter += 1;
        let reporter = progress.next_reporter;
        let now = cx.background_executor().now();
        let shown_at = match progress.bars.get(&group) {
            Some(bar) if bar.editor == editor && bar.shown_at <= now => bar.shown_at,
            _ => now + delay,
        };
        progress.bars.insert(group, GroupProgress { reporter, editor, shown_at });
        cx.notify();
        if shown_at > now {
            cx.spawn(async move |workbench, cx| {
                cx.background_executor().timer(shown_at - now).await;
                let _ = workbench.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        Some(EditorProgressRunner { group, reporter })
    }

    /// The runner is done: the bar hides when it is the latest reporter of its group.
    pub(super) fn editor_progress_done(&mut self, runner: EditorProgressRunner, cx: &mut Context<Self>) {
        if self.editor_progress.bars.get(&runner.group).is_some_and(|bar| bar.reporter == runner.reporter) {
            self.editor_progress.bars.remove(&runner.group);
            cx.notify();
        }
    }

    /// `showWhile(promise, delay)`: the infinite bar until `task` ends or is dropped (a cancelled promise).
    pub(super) fn show_editor_progress_while<T: 'static>(&mut self, task: Task<T>, delay: Duration, cx: &mut Context<Self>) -> Task<T> {
        let Some(runner) = self.show_editor_progress(delay, cx) else { return task };
        let done = DoneOnDrop { workbench: cx.weak_entity(), cx: cx.to_async(), runner };
        cx.spawn(async move |_, _| {
            let _done = done;
            task.await
        })
    }

    /// The drawn group's bar once its delay passed, for its active editor; the caller places it at the title's bottom
    /// (editorGroupView.ts: `top` is the title's height less 2px).
    pub(super) fn editor_progress_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let bar = self.editor_progress.bars.get(&self.editors.id)?;
        let shown = bar.shown_at <= cx.background_executor().now() && self.editors.active().is_some_and(|editor| editor.model_id == bar.editor);
        shown.then(|| self.progress_bar(super::activity::CompositeProgress::Infinite { after_discrete: false }, "editor-progress"))
    }
}

/// Ends a runner when dropped, after the update that dropped it.
struct DoneOnDrop {
    workbench: WeakEntity<Workbench>,
    cx: AsyncApp,
    runner: EditorProgressRunner,
}

impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        let (workbench, mut cx, runner) = (self.workbench.clone(), self.cx.clone(), self.runner);
        self.cx
            .foreground_executor()
            .spawn(async move {
                let _ = workbench.update(&mut cx, |workbench, cx| workbench.editor_progress_done(runner, cx));
            })
            .detach();
    }
}

#[cfg(test)]
mod tests;
