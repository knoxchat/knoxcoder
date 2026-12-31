//! commentsController.ts `CommentingRangeDecorator` and `addOrToggleCommentAtLine`: the active model's commenting ranges
//! as `$provideCommentingRanges` answers them, a 3px `editorGutter.commentRangeForeground` bar on their lines, the `+`
//! glyph on the hovered line, and a click on it (or a drag along it) that asks the controller for a new thread
//! (`$createCommentThreadTemplate`), which opens with its reply form focused.

use std::time::Duration;

use futures::future::join_all;
use gpui::{Bounds, Context, Pixels, Point, Task, Window};
use serde_json::{Value, json};

use super::Workbench;
use crate::commands::Outcome;
use crate::editor::{OpenEditor, Position};
use crate::menus::MenuAction;

/// `_computeCommentingRangeScheduler`: the ranges are asked again 200ms after the last edit.
const CONTENT_CHANGE_DELAY: Duration = Duration::from_millis(200);

/// commentsAccessibility.ts `CommentsAccessibilityHelpProvider.provideContent`, the help of a focused comment input.
pub(super) const COMMENTS_ACCESSIBILITY_HELP: [&str; 7] = [
    "This widget contains a text area, for composition of new comments, and actions, that can be tabbed to once tab moves focus mode has been enabled with the command Toggle Tab Key Moves Focus<keybinding:editor.action.toggleTabFocusMode>.",
    "Some useful comment commands include:",
    "- Dismiss Comment<keybinding:workbench.action.hideComment>.",
    "- Add Comment on Current Selection<keybinding:workbench.action.addComment>.",
    "- Submit Comment<keybinding:editor.action.submitComment>.",
    "- Go to Next Commenting Range<keybinding:editor.action.nextCommentingRange>.",
    "- Go to Previous Commenting Range<keybinding:editor.action.previousCommentingRange>.",
];

/// editorAccessibilityHelp.ts `getCommentCommandInfo`.
const COMMENT_COMMAND_INFO: &str = "The editor contains commentable range(s). Some useful commands include:
- Add Comment on Current Selection<keybinding:workbench.action.addComment>.
- Go to Next Comment Thread<keybinding:editor.action.nextCommentThreadAction>.
- Go to Previous Comment Thread<keybinding:editor.action.previousCommentThreadAction>.
- Go to Next Commenting Range<keybinding:editor.action.nextCommentingRange>.
- Go to Previous Commenting Range<keybinding:editor.action.previousCommentingRange>.";

#[derive(Default)]
pub(super) struct CommentingRanges {
    /// The active model's ranges per controller, 0-based inclusive lines.
    pub(super) ranges: Vec<ControllerRanges>,
    request: Option<Task<()>>,
    /// `updateHover`: the model id and line whose `+` glyph shows.
    pub(super) hover_line: Option<(u32, usize)>,
    /// `mouseDownInfo`: the model id and line a press on the gutter glyph started on.
    mouse_down_line: Option<(u32, usize)>,
}

pub(super) struct ControllerRanges {
    controller: u64,
    resource: Value,
    /// 0-based, with the provider's columns.
    ranges: Vec<(Position, Position)>,
}

impl Workbench {
    pub(super) fn register_commenting_commands(&mut self) {
        // commentsEditorContribution.ts `CommentCommandId.Add`: the selection, or the cursor's line.
        self.commands.register("workbench.action.addComment", |workbench, args, window, cx| {
            let Some(editor) = workbench.editors.pane_editor() else { return Outcome::done() };
            let range = match args.first().map(|arg| &arg["range"]) {
                Some(range) if range.is_object() => Some((line_of(range, "startLineNumber"), line_of(range, "endLineNumber"))),
                _ => Some((editor.selection().start().line, editor.selection().end().line)).filter(|_| args.first().is_none_or(|arg| arg["fileComment"] != true)),
            };
            let model_id = editor.model_id;
            workbench.add_or_toggle_comment_at(model_id, range, None, window, cx);
            Outcome::done()
        });
    }

    /// `workspaceHasCommenting`, `activeCursorHasCommentingRange`, `activeEditorHasCommentingRange`,
    /// `activeCursorHasComment` and `commentWidgetVisible` (a thread of the editor is expanded).
    pub(super) fn commenting_context(&self, context: &mut crate::contextkey::KeyContext) {
        context.insert("workspaceHasCommenting".into(), json!(self.comments_view_registered()));
        context.insert("commentingEnabled".into(), json!(!self.comments.commenting_disabled));
        let Some(editor) = self.editors.pane_editor() else { return };
        let line = editor.selection().head.line;
        let ranges = self.commenting_ranges_of(editor);
        context.insert("activeEditorHasCommentingRange".into(), json!(ranges.clone().next().is_some()));
        context.insert("activeCursorHasCommentingRange".into(), json!(ranges.flat_map(|ranges| &ranges.ranges).any(|(start, end)| (start.line..=end.line).contains(&line))));
        let uri = editor.document().uri();
        let threads = self.comments.controllers.iter().flat_map(|controller| &controller.threads);
        let has_comment = threads.filter(|thread| thread.resource["path"] == uri["path"] && thread.resource["scheme"] == uri["scheme"]).any(|thread| {
            thread.range.as_ref().is_some_and(|range| (line_of(range, "startLineNumber")..=line_of(range, "endLineNumber")).contains(&line))
        });
        context.insert("activeCursorHasComment".into(), json!(has_comment));
        context.insert("commentWidgetVisible".into(), json!(self.comments.widgets.iter().any(|widget| widget.model_id == editor.model_id)));
    }

    fn commenting_ranges_of<'a>(&'a self, editor: &OpenEditor) -> impl Iterator<Item = &'a ControllerRanges> + Clone {
        let uri = editor.document().uri();
        self.comments.commenting.ranges.iter().filter(move |ranges| ranges.resource["path"] == uri["path"] && ranges.resource["scheme"] == uri["scheme"])
    }

    /// The commenting ranges of `editor`'s model by start, each controller's together.
    pub(super) fn commenting_ranges(&self, editor: &OpenEditor) -> Vec<(Position, Position)> {
        let mut ranges: Vec<(Position, Position)> = self.commenting_ranges_of(editor).flat_map(|ranges| ranges.ranges.iter().copied()).collect();
        ranges.sort_by_key(|(start, end)| (start.line, start.column, end.line, end.column));
        ranges
    }

    /// `getCommentCommandInfo`: the comment commands, when the active editor has commenting ranges.
    pub(super) fn comment_command_info(&self) -> Option<&'static str> {
        let editor = self.editors.pane_editor()?;
        self.commenting_ranges_of(editor).next().is_some().then_some(COMMENT_COMMAND_INFO)
    }

    /// Whether the editor's model has commenting ranges, which reserve the gutter space as threads do.
    pub(super) fn editor_has_commenting_ranges(&self, editor: &OpenEditor) -> bool {
        self.commenting_ranges_of(editor).any(|ranges| !ranges.ranges.is_empty())
    }

    /// Whether line `index` is in one of the model's commenting ranges.
    pub(super) fn line_has_commenting_range(&self, editor: &OpenEditor, index: usize) -> bool {
        self.commenting_ranges_of(editor).flat_map(|ranges| &ranges.ranges).any(|(start, end)| (start.line..=end.line).contains(&index))
    }

    /// `beginCompute`: every controller that set a commenting range provider answers for each shown model (the active
    /// one, and a diff editor's original, which has its own comments controller upstream); with `delay` (an edit)
    /// the request waits `CONTENT_CHANGE_DELAY`.
    pub(super) fn refresh_commenting_ranges(&mut self, delay: bool, cx: &mut Context<Self>) {
        // A comment editor has no comments contribution (simpleCommentEditor.ts): its pane's editor keeps the ranges.
        let Some(editor) = self.editors.pane_editor() else {
            self.comments.commenting.ranges.clear();
            self.comments.commenting.request = None;
            return;
        };
        let cursor_line = (editor.model_id, editor.selection().head.line);
        let mut uris = vec![editor.document().uri()];
        if let Some(diff) = self.editors.active_diff() {
            uris.push(crate::editor::uri_value(&diff.original.scheme, &diff.original.path));
        }
        // Each side of each multi diff file is a code editor with its own comments controller upstream.
        for file in self.editors.active_multi_diff().into_iter().flat_map(|input| &input.files) {
            uris.extend([&file.original, &file.modified].into_iter().flatten().map(|side| crate::editor::uri_value(&side.scheme, &side.path)));
        }
        let controllers: Vec<u64> = self.comments.controllers.iter().filter(|controller| controller.has_commenting_ranges).map(|controller| controller.handle).collect();
        if controllers.is_empty() {
            self.comments.commenting.ranges.clear();
            return;
        }
        self.comments.commenting.request = Some(cx.spawn(async move |workbench, cx| {
            if delay {
                cx.background_executor().timer(CONTENT_CHANGE_DELAY).await;
            }
            let Ok(calls) = workbench.update(cx, |workbench, _| {
                let mut calls = Vec::new();
                for uri in &uris {
                    for handle in &controllers {
                        calls.push((*handle, uri.clone(), workbench.host.call_cancellable("ExtHostComments", "$provideCommentingRanges", vec![json!(handle), uri.clone()])));
                    }
                }
                calls
            }) else {
                return;
            };
            let (keys, calls): (Vec<_>, Vec<_>) = calls.into_iter().map(|(controller, uri, call)| ((controller, uri), call)).unzip();
            let answers = join_all(calls).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let mut ranges = Vec::new();
                for ((controller, resource), answer) in keys.into_iter().zip(answers) {
                    let answer = answer.ok().and_then(Result::ok).unwrap_or(Value::Null);
                    let found = answer["ranges"].as_array().into_iter().flatten().map(|range| (position_of(range, "startLineNumber", "startColumn"), position_of(range, "endLineNumber", "endColumn"))).collect();
                    ranges.push(ControllerRanges { controller, resource, ranges: found });
                }
                let commenting = &mut workbench.comments.commenting;
                commenting.ranges = ranges;
                // `update(editor, infos, cursorLine)`: the cursor's line is emphasized until the pointer moves.
                commenting.hover_line = commenting.hover_line.or(Some(cursor_line));
                // The ranges show in the editor's gutter.
                workbench.notify_active_editor_parts(cx);
            });
        }));
    }

    /// `onEditorMouseMove` / `onEditorMouseLeave`: the `+` glyph follows the pointer's line.
    pub(super) fn commenting_hover_moved(&mut self, line: Option<(u32, usize)>, cx: &mut Context<Self>) {
        if self.comments.commenting.hover_line != line {
            self.comments.commenting.hover_line = line;
            // Only a commenting range's lines show the hover (review.css `line-hover`): with none, a move from one line to
            // the next changes nothing on screen and draws nothing.
            if self.comments.commenting.ranges.iter().any(|controller| !controller.ranges.is_empty()) {
                cx.notify();
            }
        }
    }

    /// `onEditorMouseDown` on a `comment-range-glyph`.
    pub(super) fn commenting_glyph_mouse_down(&mut self, model_id: u32, line: usize) {
        self.comments.commenting.mouse_down_line = Some((model_id, line));
    }

    /// `onEditorMouseUp` on a `comment-range-glyph`: from the press's line to this one, or this line alone.
    pub(super) fn commenting_glyph_mouse_up(&mut self, model_id: u32, line: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((down_model, down)) = self.comments.commenting.mouse_down_line.take() else { return };
        if down_model != model_id {
            return;
        }
        self.add_or_toggle_comment_at(model_id, Some((down.min(line), down.max(line))), Some(position), window, cx);
    }

    /// `addOrToggleCommentAtLine`: the threads whose glyph is on the range's last line toggle; else the controllers
    /// with a commenting range there are asked for a new thread, through a menu when there are several.
    fn add_or_toggle_comment_at(&mut self, model_id: u32, lines: Option<(usize, usize)>, anchor: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.code_editors().find(|editor| editor.model_id == model_id) else { return };
        let uri = editor.document().uri();
        if let Some((_, end)) = lines {
            let threads: Vec<(u64, u64)> = self
                .comments
                .controllers
                .iter()
                .flat_map(|controller| controller.threads.iter().map(move |thread| (controller.handle, thread)))
                .filter(|(_, thread)| thread.resource["path"] == uri["path"] && thread.range.as_ref().is_some_and(|range| line_of(range, "endLineNumber") == end))
                .map(|(controller, thread)| (controller, thread.handle))
                .collect();
            if !threads.is_empty() {
                for (controller, thread) in threads {
                    self.toggle_comment_thread(controller, thread, cx);
                }
                return;
            }
        }
        let Some((start, end)) = lines else {
            return self.notify_error(crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsController#comments.addFileCommentCommand.error"), "File comments are not allowed on this file."));
        };
        let matched: Vec<(u64, (usize, usize))> = self
            .commenting_ranges_of(editor)
            .flat_map(|ranges| ranges.ranges.iter().map(move |(start, end)| (ranges.controller, (start.line, end.line))))
            .filter(|(_, (range_start, range_end))| *range_start <= end && start <= *range_end)
            .collect();
        if matched.is_empty() {
            return self.notify_error(crate::nls::localize_key(Some("vs/workbench/contrib/comments/browser/commentsController#comments.addCommand.error"), "The cursor must be within a commenting range to add a comment."));
        }
        let document = editor.document();
        // `clipUserRangeToCommentRange`, then a one-line range at column 1 or the dragged lines in full.
        let range_for = |(range_start, range_end): (usize, usize)| {
            let (first, last) = (start.max(range_start), end.min(range_end));
            let end_column = if first == last { 1 } else { document.lines[last].encode_utf16().count() + 1 };
            json!({ "startLineNumber": first + 1, "startColumn": 1, "endLineNumber": last + 1, "endColumn": end_column })
        };
        let matched: Vec<(u64, Value)> = matched.into_iter().map(|(controller, range)| (controller, range_for(range))).collect();
        drop(document);
        if let [(controller, range)] = matched.as_slice() {
            return self.create_comment_thread_template(*controller, uri, range.clone());
        }
        // `getContextMenuActions` with the mouse, else the "Select Comment Provider" pick; both list the labels.
        let mut actions = Vec::new();
        for (controller, range) in matched {
            let label = self.comments.controllers.iter().find(|candidate| candidate.handle == controller).map(|controller| controller.label.clone()).unwrap_or_default();
            let id = format!("comments.addCommentThread.{controller}");
            let uri = uri.clone();
            self.commands.register(id.clone(), move |workbench, _, _, _| {
                workbench.create_comment_thread_template(controller, uri.clone(), range.clone());
                Outcome::done()
            });
            actions.push(MenuAction::Command { id, title: label, enabled: true, checked: false, alt: None });
        }
        let position = anchor.or_else(|| self.cursor_anchor(window)).unwrap_or_default();
        let context = self.key_context(window);
        self.show_context_menu_actions(actions, &context, Bounds { origin: position, size: gpui::Size::default() }, Vec::new(), window, cx);
    }

    /// `addCommentAtLine2`: the controller creates a template thread, which comes back through `$createCommentThread`.
    pub(super) fn create_comment_thread_template(&mut self, controller: u64, uri: Value, range: Value) {
        drop(self.host.call("ExtHostComments", "$createCommentThreadTemplate", vec![json!(controller), uri, range]));
    }

    /// `deleteCommentThread` of an empty thread's Delete (or its collapse): the controller disposes it.
    pub(super) fn delete_comment_thread(&mut self, controller: u64, thread: u64, cx: &mut Context<Self>) {
        drop(self.host.call("ExtHostComments", "$deleteCommentThread", vec![json!(controller), json!(thread)]));
        if let Some(owner) = self.comments.controllers.iter_mut().find(|candidate| candidate.handle == controller) {
            owner.threads.retain(|candidate| candidate.handle != thread);
        }
        self.close_comment_forms(controller, Some(thread));
        self.sync_comment_widgets();
        cx.notify();
    }

    pub(super) fn close_comment_forms(&mut self, controller: u64, thread: Option<u64>) {
        let forms: Vec<_> = self.comments.forms.iter().filter(|form| form.controller == controller && thread.is_none_or(|id| id == form.thread)).map(|form| (form.thread, form.comment)).collect();
        for (thread, comment) in forms {
            self.close_comment_editor(controller, thread, comment);
        }
    }
}

fn line_of(range: &Value, key: &str) -> usize {
    (range[key].as_u64().unwrap_or(1) as usize).max(1) - 1
}

fn position_of(range: &Value, line: &str, column: &str) -> Position {
    Position::new(line_of(range, line), line_of(range, column))
}

#[cfg(test)]
mod tests;
