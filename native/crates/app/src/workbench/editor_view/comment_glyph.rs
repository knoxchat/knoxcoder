//! commentGlyphWidget.ts: the gutter glyph of each comment thread on the last line of its range, a 3px
//! `editorGutter.commentRangeForeground` bar with an 18px box holding the comment icon (review.css
//! `.comment-range-glyph`). A click toggles the thread widget (commentsController.ts `onEditorMouseUp`).
//! A right click, or Ctrl+click on macOS, opens `MenuId.CommentGlyphContext` instead (#352925).

use gpui::{Context, Div, MouseButton, MouseDownEvent, Rgba, Window, div, prelude::*, px};

use super::EditorMetrics;
use crate::editor::OpenEditor;
use crate::workbench::Workbench;

/// commentsController.ts `getWithCommentsLineDecorationWidth`: `lineDecorationsWidth` 24px wider, less the 11px the
/// folding controls had in an editor with folding (not a diff editor's sides).
pub(super) fn reserved_width(folding: bool) -> f32 {
    if folding { 13. } else { 24. }
}

impl Workbench {
    /// `tryUpdateReservedSpace`: the model has threads or commenting ranges.
    pub(super) fn editor_has_comment_threads(&self, editor: &OpenEditor) -> bool {
        let uri = editor.document().uri();
        !self.comments.commenting_disabled && (self.comment_threads_of(&uri).next().is_some() || self.editor_has_commenting_ranges(editor))
    }

    fn comment_threads_of<'a>(&'a self, uri: &'a serde_json::Value) -> impl Iterator<Item = &'a crate::workbench::comments::Thread> {
        let threads = self.comments.controllers.iter().flat_map(|controller| &controller.threads);
        threads.filter(move |thread| thread.resource["path"] == uri["path"] && thread.resource["scheme"] == uri["scheme"])
    }

    /// The glyph decoration's `overviewRuler` marks on each thread's last line (center lane): resolved, unresolved and
    /// draft threads, in their `editorOverviewRuler.comment*Foreground`.
    pub(in crate::workbench) fn comment_ruler_lines(&self, editor: &OpenEditor) -> [(Vec<(usize, usize)>, Rgba); 3] {
        let mut lines: [Vec<(usize, usize)>; 3] = Default::default();
        if !self.comments.commenting_disabled {
            let uri = editor.document().uri();
            for thread in self.comment_threads_of(&uri) {
                let Some(end) = thread.range.as_ref().and_then(|range| range["endLineNumber"].as_u64()) else { continue };
                let draft = thread.comments.iter().any(|comment| comment["state"] == 1);
                let kind = match (draft, thread.state) {
                    (true, _) => 2,
                    (false, Some(0)) => 1,
                    _ => 0,
                };
                let line = (end as usize).saturating_sub(1);
                lines[kind].push((line, line));
            }
        }
        let [resolved, unresolved, draft] = lines.map(|mut lines| {
            lines.sort();
            lines
        });
        [
            (resolved, self.color("editorOverviewRuler.commentForeground")),
            (unresolved, self.color("editorOverviewRuler.commentUnresolvedForeground")),
            (draft, self.color("editorOverviewRuler.commentDraftForeground")),
        ]
    }

    pub(in crate::workbench) fn comment_glyph(&self, editor: &OpenEditor, index: usize, metrics: EditorMetrics, cx: &mut Context<Self>) -> Option<Div> {
        if self.comments.commenting_disabled {
            return None;
        }
        let uri = editor.document().uri();
        let thread = self.comments.controllers.iter().flat_map(|controller| controller.threads.iter().map(move |thread| (controller.handle, thread))).find(|(_, thread)| {
            let end = thread.range.as_ref().and_then(|range| range["endLineNumber"].as_u64());
            end == Some(index as u64 + 1) && thread.resource["path"] == uri["path"] && thread.resource["scheme"] == uri["scheme"]
        });
        let Some((controller, thread)) = thread else { return self.commenting_range_glyph(editor, index, metrics, cx) };
        let thread_handle = thread.handle;
        // Priority: draft > unresolved > resolved.
        let draft = thread.comments.iter().any(|comment| comment["state"] == 1);
        let (icon, glyph_color) = match (draft, thread.state) {
            (true, _) => ("comment-draft", "editorGutter.commentDraftGlyphForeground"),
            (false, Some(0)) => ("comment-unresolved", "editorGutter.commentUnresolvedGlyphForeground"),
            _ => ("comment", "editorGutter.commentGlyphForeground"),
        };
        let range_color = self.color("editorGutter.commentRangeForeground");
        let left = metrics.glyph_margin_width() + metrics.line_numbers_width;
        let bar = div().absolute().top_0().left(px(13.)).w(px(3.)).h_full().bg(range_color);
        let glyph = self.icon(icon, 18., 13., self.color(glyph_color)).absolute().top_0().left(px(2.)).h_full().rounded(px(3.)).bg(range_color).cursor_pointer();
        let toggle = cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            if comment_glyph_context_menu(event) {
                workbench.show_comment_glyph_menu(event.position, window, cx);
                return;
            }
            workbench.toggle_comment_thread(controller, thread_handle, cx);
        });
        Some(div().debug_selector(|| "comment-range-glyph".into()).absolute().top_0().left(px(left)).h(px(metrics.line_height)).w(px(20.)).child(bar).child(glyph).on_mouse_down(MouseButton::Left, toggle).on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            workbench.show_comment_glyph_menu(event.position, window, cx);
        })))
    }

    /// review.css `.comment-diff-added`: a 3px bar 10px into the lane on a commenting range's lines, and on the
    /// hovered one (`line-hover`) the 18px `+` box, which a click or a drag along the bars turns into a new thread.
    fn commenting_range_glyph(&self, editor: &OpenEditor, index: usize, metrics: EditorMetrics, cx: &mut Context<Self>) -> Option<Div> {
        if !self.line_has_commenting_range(editor, index) {
            return None;
        }
        let range_color = self.color("editorGutter.commentRangeForeground");
        let left = metrics.glyph_margin_width() + metrics.line_numbers_width;
        let bar = div().absolute().top_0().left(px(10.)).w(px(3.)).h_full().bg(range_color);
        let model_id = editor.model_id;
        let hovered = self.comments.commenting.hover_line == Some((model_id, index));
        let plus = hovered.then(|| self.icon("add", 18., 16., self.color("editorGutter.commentGlyphForeground")).absolute().top_0().left(px(2.)).h_full().rounded(px(3.)).bg(range_color));
        let glyph = div()
            .absolute()
            .top_0()
            .left(px(left))
            .h(px(metrics.line_height))
            .w(px(20.))
            .cursor_pointer()
            .child(bar)
            .children(plus)
            .on_mouse_move(cx.listener(move |workbench, _: &gpui::MouseMoveEvent, _, cx| workbench.commenting_hover_moved(Some((model_id, index)), cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if comment_glyph_context_menu(event) {
                    workbench.show_comment_glyph_menu(event.position, window, cx);
                    return;
                }
                workbench.commenting_glyph_mouse_down(model_id, index);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_comment_glyph_menu(event.position, window, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(move |workbench, event: &gpui::MouseUpEvent, window, cx| {
                cx.stop_propagation();
                workbench.commenting_glyph_mouse_up(model_id, index, event.position, window, cx);
            }));
        Some(glyph)
    }

    /// commentsController.ts `showCommentGlyphContextMenu`: `MenuId.CommentGlyphContext` at the pointer, then the editor
    /// takes the focus back. An empty menu does not open.
    fn show_comment_glyph_menu(&mut self, pointer: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let context = self.key_context(window);
        let actions = crate::menus::menu_actions(&self.menus, crate::menus::MenuId::CommentGlyphContext, &context);
        if actions.is_empty() {
            return;
        }
        self.show_context_menu_actions(actions, &context, super::super::editor_menus::point_anchor(pointer), Vec::new(), window, cx);
    }
}

/// commentsController.ts `isContextMenuMouseEvent`: a right click, or on macOS a click with Ctrl held.
fn comment_glyph_context_menu(event: &MouseDownEvent) -> bool {
    is_context_menu_mouse_event(event.button == MouseButton::Right, event.button == MouseButton::Left, event.modifiers.control, cfg!(target_os = "macos"))
}

/// `isContextMenuMouseEvent`, with `macintosh` so a test can check both platforms.
pub(super) fn is_context_menu_mouse_event(right_button: bool, left_button: bool, ctrl: bool, macintosh: bool) -> bool {
    right_button || (macintosh && left_button && ctrl)
}
