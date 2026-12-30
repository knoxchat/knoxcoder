//! The sticky scroll widget (stickyScrollWidget.ts, stickyScroll.css) with its controller's mouse and keyboard
//! handling (stickyScrollController.ts) and actions (stickyScrollActions.ts).

use std::ops::Range;

use gpui::{BoxShadow, ClickEvent, Context, Div, FocusHandle, HighlightStyle, Modifiers, ModifiersChangedEvent, MouseButton, MouseMoveEvent, Rgba, Stateful, StyledText, Task, UnderlineStyle, Window, div, point, prelude::*, px};
use serde_json::json;

use super::{DECORATIONS_WIDTH, EditorMetrics, FoldControls, Workbench};
use crate::workbench::editor_options::{STICKY_SCROLL_ENABLED, STICKY_SCROLL_MAX_LINE_COUNT, STICKY_SCROLL_SCROLL_WITH_EDITOR};
use crate::workbench::model_events::Cursor;
use crate::commands::Outcome;
use super::super::goto_symbol::DEFINITION;
use crate::editor::{OpenEditor, Position, Reveal, Selection, expand_tabs, utf16_column};

const ENABLED: &str = "editor.stickyScroll.enabled";

/// The controller's state: keyboard focus on a line, the line that shows its scope's end, the folding icons' fade.
pub(in crate::workbench) struct StickyScroll {
    focus: FocusHandle,
    /// `_focusedStickyElementIndex`.
    focused_index: usize,
    /// The sticky line under the pointer, for Shift pressed without a move.
    hovered_index: Option<usize>,
    /// `_showEndForLine`, with the scroll top it was set at: a scroll resets it.
    show_end_for_line: Option<(usize, f32)>,
    /// `_isOnGlyphMargin`: the expanded folding icons show while the pointer is over the line numbers.
    fold_icons: FoldControls,
    /// The span under the pointer (1-based line, char columns), for the trigger key pressed without a move.
    hovered_span: Option<(usize, Range<usize>)>,
    /// `_stickyRangeProjectedOnEditor`.
    projected_span: Option<(usize, Range<usize>)>,
    /// The `ClickLinkGesture` session: the projected span is underlined once it has definitions; dropping the
    /// request cancels the lookup.
    span_underlined: bool,
    /// `_candidateDefinitionsLength`: the count of the last lookup that found definitions.
    candidate_definitions: usize,
    _span_request: Option<Task<()>>,
}

impl StickyScroll {
    pub(in crate::workbench) fn new(cx: &mut Context<Workbench>) -> Self {
        StickyScroll { focus: cx.focus_handle(), focused_index: 0, hovered_index: None, show_end_for_line: None, fold_icons: FoldControls::default(), hovered_span: None, projected_span: None, span_underlined: false, candidate_definitions: 0, _span_request: None }
    }

    pub(in crate::workbench) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }
}

/// A rendered sticky line: its 1-based model line and the end line a Shift click reveals.
struct StickyLine {
    line: usize,
    end_line: usize,
}

impl Workbench {
    /// `editor.stickyScroll.maxLineCount` (1 to 20) with sticky scroll on, else 0.
    pub(in crate::workbench) fn sticky_scroll_lines(&self, editor: &OpenEditor) -> usize {
        if !self.editor_option(editor, &STICKY_SCROLL_ENABLED) {
            return 0;
        }
        self.editor_option(editor, &STICKY_SCROLL_MAX_LINE_COUNT)
    }

    /// `_findRenderingData`: the lines the widget shows, with the one under Shift showing its scope's end, and
    /// how far the last one is pushed up.
    fn sticky_lines(&self, editor: &OpenEditor) -> (Vec<StickyLine>, f32) {
        let state = editor.sticky_scroll_state(self.editors.viewport);
        let show_end = self.sticky_scroll.show_end_for_line.filter(|(_, top)| *top == editor.scroll.top).map(|(index, _)| index);
        let mut lines = Vec::new();
        for (index, (&start, &end)) in state.start_line_numbers.iter().zip(&state.end_line_numbers).enumerate() {
            let line = if show_end == Some(index) { end } else { start };
            if line <= editor.document().lines.len() {
                lines.push(StickyLine { line, end_line: end });
            }
        }
        (lines, state.last_line_relative_position)
    }

    /// `stickyScrollVisible` and `stickyScrollFocused`.
    pub(in crate::workbench) fn sticky_scroll_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let visible = self.editors.active().is_some_and(|editor| !self.sticky_lines(editor).0.is_empty());
        context.insert(format!("config.{ENABLED}"), self.setting(ENABLED));
        context.insert("stickyScrollVisible".into(), json!(visible));
        context.insert("stickyScrollFocused".into(), json!(self.sticky_scroll.is_focused(window)));
    }

    /// The widget over the top of the text area: line numbers in the gutter color with the folding icons, then
    /// each line's text; the last line slides up under the others as its scope ends.
    pub(super) fn sticky_scroll_widget(&self, editor: &OpenEditor, metrics: EditorMetrics, window: &mut Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (lines, last_line_relative_position) = self.sticky_lines(editor);
        if lines.is_empty() {
            return None;
        }
        let height = lines.len() as f32 * metrics.line_height + last_line_relative_position;
        let now = std::time::Instant::now();
        if self.sticky_scroll.fold_icons.in_transition(now) {
            window.request_animation_frame();
        }
        let fold_icon_opacity = self.sticky_scroll.fold_icons.opacity(now);
        let focused_index = self.sticky_scroll.is_focused(window).then_some(self.sticky_scroll.focused_index);
        let scroll_left = if !self.editor_option(editor, &STICKY_SCROLL_SCROLL_WITH_EDITOR) { 0. } else { editor.scroll.left };
        let gutter = self.color("editorStickyScrollGutter.background");
        let background = self.color("editorStickyScroll.background");
        let hover = self.color("editorStickyScrollHover.background");
        let number_color = self.color("editorLineNumber.foreground");
        let text_color = self.color("editor.foreground");
        let fold_color = self.color("editorGutter.foldingControlForeground");
        let focus_border = self.color("focusBorder");
        let tab_size = editor.document().indentation.tab_size;
        let (mut numbers, mut contents) = (Vec::new(), Vec::new());
        // The last line has z-index 0 under the others' 1, so it goes first.
        let last = lines.len() - 1;
        for index in std::iter::once(last).chain(0..last) {
            let StickyLine { line, end_line } = lines[index];
            let region = editor.folding.region_at_line(line).filter(|&region| editor.folding.regions.get(region).start == line);
            let collapsed = region.map(|region| editor.folding.regions.is_collapsed(region));
            let mut top = index as f32 * metrics.line_height;
            if index == last {
                top += last_line_relative_position + if collapsed == Some(true) { 1. } else { 0. };
            }
            let hovered = move |workbench: &mut Workbench, hovered: &bool, cx: &mut Context<Workbench>| {
                let hovered_index = &mut workbench.sticky_scroll.hovered_index;
                match hovered {
                    true => *hovered_index = Some(index),
                    false if *hovered_index == Some(index) => *hovered_index = None,
                    false => {}
                }
                cx.notify();
            };
            let mut number = div()
                .id(("sticky-number", index))
                .absolute()
                .top(px(top))
                .left_0()
                .w(px(metrics.content_left()))
                .h(px(metrics.line_height))
                .bg(gutter)
                .text_color(number_color)
                .on_hover(cx.listener(move |workbench, is_hovered: &bool, _, cx| hovered(workbench, is_hovered, cx)))
                .on_mouse_move(cx.listener(move |workbench, event: &MouseMoveEvent, _, cx| workbench.show_sticky_end(index, event.modifiers.shift, cx)))
                .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| workbench.click_sticky_line(end_line, None, event, window, cx)))
                .child(super::line_number_column(metrics.line_numbers_width).absolute().left(px(metrics.glyph_margin_width())).child(line.to_string()));
            if let Some(collapsed) = collapsed {
                // StickyFoldingIcon.setVisible: a collapsed icon always shows, an expanded one while over the gutter.
                let opacity = if collapsed { 1. } else { fold_icon_opacity };
                let name = if collapsed { "chevron-right" } else { "chevron-down" };
                let icon = self.icon(name, metrics.line_height, 1.4 * metrics.font_size, Rgba { a: fold_color.a * opacity, ..fold_color });
                let visible = collapsed || self.sticky_scroll.fold_icons.shown;
                number = number.child(
                    div()
                        .id(("sticky-fold", index))
                        .absolute()
                        .left(px(metrics.glyph_margin_width() + metrics.line_numbers_width + 2.))
                        .w(px(DECORATIONS_WIDTH))
                        .h(px(metrics.line_height))
                        .flex()
                        .justify_center()
                        .when(visible, |icon| icon.cursor_pointer())
                        .child(icon)
                        .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            workbench.click_sticky_fold_icon(line, index, end_line, event, window, cx);
                        })),
                );
            }
            numbers.push(number);
            self.shape_editor_model_line(editor, line - 1, metrics, window);
            let text = &editor.document().lines[line - 1];
            // stickyScrollWidget.ts renders the line's first view line only.
            let wrapped_width = editor.wraps().then(|| editor.wrapped_line_width(editor.view_line(line - 1)).unwrap_or_default() * metrics.char_width);
            let colorization = self.bracket_pair_colorization(editor);
            let highlights = editor.document().tokens.highlights(&self.theme, &self.languages, &editor.document().lines, line - 1, tab_size, colorization);
            let highlights = gpui::combine_highlights(highlights, self.sticky_link_styles(editor, line, tab_size));
            let span_starts = std::rc::Rc::new(editor.document().tokens.span_starts(&self.theme, &self.languages, &editor.document().lines, line - 1, colorization));
            let span_at_x = move |workbench: &Workbench, x: gpui::Pixels| {
                let x = f32::from(x) - workbench.text_area_left.get() - metrics.content_left() + scroll_left;
                let editor = workbench.editors.active().expect("sticky lines show only with an editor open");
                // An edit from the host can shrink the document between this frame and the click.
                let text = editor.document().lines.get(line - 1)?.clone();
                let layout = editor.model_text_layout(line - 1);
                span_at_with(&text, &span_starts, x / metrics.char_width, |col| layout.text_x_at(col)).map(|span| (text, span))
            };
            let span_at_move = span_at_x.clone();
            let mut content = div()
                .id(("sticky-line", index))
                .absolute()
                .top(px(top))
                .left_0()
                .right_0()
                .h(px(metrics.line_height))
                .overflow_hidden()
                .bg(background)
                .hover(|content| content.bg(hover))
                .cursor_pointer()
                .text_color(text_color)
                .on_hover(cx.listener(move |workbench, is_hovered: &bool, _, cx| {
                    hovered(workbench, is_hovered, cx);
                    if !is_hovered {
                        workbench.sticky_link_moved(None, Modifiers::default(), cx);
                    }
                }))
                .on_mouse_move(cx.listener(move |workbench, event: &MouseMoveEvent, _, cx| {
                    workbench.show_sticky_end(index, event.modifiers.shift, cx);
                    let span = span_at_move(workbench, event.position.x).filter(|(text, span)| renders_as_plain_text(text, span)).map(|(_, span)| (line, span));
                    workbench.sticky_link_moved(span, event.modifiers, cx);
                }))
                .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                    let column = span_at_x(workbench, event.position().x).map_or(0, |(_, span)| span.start);
                    workbench.click_sticky_line(end_line, Some(Position::new(line - 1, column)), event, window, cx);
                }))
                .child(div().absolute().top_0().left(px(-scroll_left)).when_some(wrapped_width, |text, width| text.w(px(width)).overflow_hidden()).whitespace_nowrap().child(StyledText::new(expand_tabs(text, tab_size)).with_highlights(highlights)));
            // workbench.css `[tabindex="0"]:focus`: a 1px focusBorder outline inside the focused line.
            if focused_index == Some(index) {
                content = content.child(div().absolute().inset_0().border_1().border_color(focus_border));
            }
            contents.push(content);
        }
        let border = self.theme.color("editorStickyScroll.border");
        let shadow = self.theme.color("editorStickyScroll.shadow");
        let widget = div()
            .id("sticky-widget")
            .absolute()
            .top_0()
            .left_0()
            .right(px(self.editors.viewport.vertical_scrollbar_width))
            .h(px(height + if border.is_some() { 1. } else { 0. }))
            .overflow_hidden()
            .track_focus(&self.sticky_scroll.focus)
            .block_mouse_except_scroll()
            // stickyScroll.css: `box-shadow: var(--vscode-editorStickyScroll-shadow) 0 4px 2px -2px`; CSS blur 2px is sigma 1px.
            .when_some(shadow, |widget, shadow| {
                widget.shadow(vec![BoxShadow { color: shadow.into(), offset: point(px(0.), px(4.)), blur_radius: px(1.), spread_radius: px(-2.), inset: false }])
            })
            // _onMouseDown: a press keeps the focus in the editor, as the reveal that follows does.
            .on_mouse_down(MouseButton::Left, cx.listener(|workbench, _, window, cx| window.focus(&workbench.editor_focus, cx)))
            // stickyScrollController.ts `_onContextMenu`: `MenuId.StickyScrollContext` at the pointer.
            .on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &gpui::MouseDownEvent, window, cx| {
                let context = workbench.key_context(window);
                let anchor = gpui::Bounds { origin: event.position, size: gpui::Size::default() };
                workbench.show_context_menu(crate::menus::MenuId::StickyScrollContext, &context, anchor, Vec::new(), window, cx);
            }))
            .child(
                div()
                    .id("sticky-line-numbers")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(metrics.content_left()))
                    .h(px(height))
                    .bg(gutter)
                    .on_hover(cx.listener(|workbench, hovered: &bool, _, cx| {
                        // stickyScroll.css fades the icons with reduced motion too: folding.css's reduce-motion rule is for the margin.
                        workbench.sticky_scroll.fold_icons.set_shown(*hovered, std::time::Instant::now(), true);
                        cx.notify();
                    }))
                    .children(numbers),
            )
            .child(div().absolute().top_0().left(px(metrics.content_left())).right_0().h(px(height)).bg(background).children(contents))
            .when_some(border, |widget, border| widget.child(div().absolute().left_0().right_0().top(px(height)).h(px(1.)).bg(border)));
        Some(widget)
    }

    /// `_onMouseMoveOrKeyDown`: with Shift held over a sticky line, the line shows its scope's end.
    fn show_sticky_end(&mut self, index: usize, shift: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        let show_end = Some((index, editor.scroll.top));
        if shift && self.sticky_scroll.show_end_for_line != show_end {
            self.sticky_scroll.show_end_for_line = show_end;
            cx.notify();
        }
    }

    /// Shift pressed over a sticky line shows its end; any release goes back to the starts (the KEY_UP listener).
    pub(super) fn sticky_modifiers_changed(&mut self, event: &ModifiersChangedEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.sticky_link_moved(self.sticky_scroll.hovered_span.clone(), event.modifiers, cx);
        match (event.modifiers.shift, self.sticky_scroll.hovered_index) {
            (true, Some(index)) => self.show_sticky_end(index, true, cx),
            (false, _) if self.sticky_scroll.show_end_for_line.is_some() => {
                self.sticky_scroll.show_end_for_line = None;
                cx.notify();
            }
            _ => {}
        }
    }

    /// The widget's CLICK listener: only a plain left click acts; with Shift it reveals the scope's end in the
    /// center, on text it goes to the clicked span's start, elsewhere on the line to the line's start.
    fn click_sticky_line(&mut self, end_line: usize, position: Option<Position>, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.modifiers();
        // `_createClickLinkGesture` `onExecute`: a click with the trigger modifier on text goes to the definition of the
        // projected span (the side-by-side one opens it to the side); with several candidates the clicked line is
        // revealed first. On macOS a click with Ctrl is a right click.
        let (trigger, side_by_side) = self.link_modifiers(modifiers);
        let right_click = crate::keybindings::OS == crate::keybindings::Os::Macintosh && modifiers.control;
        if trigger && !right_click && event.standard_click() {
            let (Some(position), Some((line, columns))) = (position, self.sticky_scroll.projected_span.clone()) else { return };
            if self.sticky_scroll.candidate_definitions > 1 {
                let start = Position::new(position.line, 0);
                self.reveal_from_sticky(start, Reveal::Position(start), window, cx);
            }
            window.focus(&self.editor_focus, cx);
            self.go_to_definition_with_location(Position::new(line - 1, columns.start)..Position::new(line - 1, columns.end), side_by_side, window, cx);
            return;
        }
        if modifiers.control || modifiers.alt || modifiers.platform || !event.standard_click() {
            return;
        }
        if modifiers.shift {
            let end = Position::new(end_line - 1, 0);
            self.reveal_from_sticky(end, Reveal::CenterIfOutside(end), window, cx);
            return;
        }
        if let Some(position) = position {
            self.reveal_from_sticky(position, Reveal::Position(position), window, cx);
        }
    }

    /// `onMouseMoveOrRelevantKeyDown` of the controller's `ClickLinkGesture`: with the trigger modifier over a span of
    /// plain text, a new span ends the session and the span is underlined once its definitions come (at its second
    /// character, as upstream asks); anything else ends the session.
    pub(in crate::workbench) fn sticky_link_moved(&mut self, span: Option<(usize, Range<usize>)>, modifiers: Modifiers, cx: &mut Context<Self>) {
        self.sticky_scroll.hovered_span = span.clone();
        let trigger = self.link_modifiers(modifiers).0;
        let Some((line, columns)) = span.filter(|_| trigger) else { return self.clear_sticky_link(cx) };
        if self.editors.active().is_none() {
            return self.clear_sticky_link(cx);
        }
        if self.sticky_scroll.projected_span.as_ref() != Some(&(line, columns.clone())) {
            self.sticky_scroll.projected_span = Some((line, columns.clone()));
            self.clear_sticky_link(cx);
        } else if self.sticky_scroll.span_underlined {
            return;
        }
        let editor = self.editors.active().expect("checked above");
        let text = &editor.document().lines[line - 1];
        let position = json!({ "lineNumber": line, "column": utf16_column(text, columns.start) + 2 });
        let request = self.provide_locations(DEFINITION, editor, position, false, cx);
        self.sticky_scroll._span_request = Some(cx.spawn(async move |workbench, cx| {
            let definitions = request.await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.sticky_scroll.span_underlined = !definitions.is_empty();
                if !definitions.is_empty() {
                    workbench.sticky_scroll.candidate_definitions = definitions.len();
                }
                cx.notify();
            });
        }));
    }

    /// `sessionStore.clear()`: the lookup is cancelled and the underline removed.
    fn clear_sticky_link(&mut self, cx: &mut Context<Self>) {
        self.sticky_scroll._span_request = None;
        if std::mem::take(&mut self.sticky_scroll.span_underlined) {
            cx.notify();
        }
    }

    /// The underlined span of sticky line `line` (1-based), in the text's color.
    pub(in crate::workbench) fn sticky_link_styles(&self, editor: &OpenEditor, line: usize, tab_size: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some((_, columns)) = self.sticky_scroll.projected_span.as_ref().filter(|(span_line, _)| self.sticky_scroll.span_underlined && *span_line == line) else { return Vec::new() };
        let text = &editor.document().lines[line - 1];
        let byte = |column: usize| expand_tabs(&text.chars().take(column).collect::<String>(), tab_size).len();
        vec![(byte(columns.start)..byte(columns.end), HighlightStyle { underline: Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false }), ..Default::default() })]
    }

    /// `_toggleFoldingRegionForLine`, or the Shift click of the line the icon is on.
    fn click_sticky_fold_icon(&mut self, line: usize, index: usize, end_line: usize, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.control || modifiers.alt || modifiers.platform || !event.standard_click() {
            return self.click_sticky_line(end_line, None, event, window, cx);
        }
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("sticky lines show only with an editor open");
        let before = (editor.selections.clone(), editor.folding.hidden().to_vec());
        if editor.toggle_sticky_fold(line, index, viewport) {
            let moved = editor.selections != before.0;
            self.cursor_position_changed(Cursor { moved, source: "api", reveal: Reveal::Nothing }, cx);
            self.folds_changed(&before.1);
            self.editor_scrolled(cx);
        }
    }

    /// `_reveaInEditor`: the sticky focus ends, the position is revealed and selected, the editor focused.
    fn reveal_from_sticky(&mut self, position: Position, reveal: Reveal, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editors.active_mut().expect("sticky lines show only with an editor open");
        let before = editor.selections.clone();
        editor.set_selections(vec![Selection::caret(position)]);
        let moved = editor.selections != before;
        self.cursor_position_changed(Cursor { moved, source: "api", reveal }, cx);
        window.focus(&self.editor_focus, cx);
    }

    pub(in crate::workbench) fn register_sticky_scroll_commands(&mut self) {
        self.commands.register("editor.action.toggleStickyScroll", |workbench, _, window, cx| {
            if workbench.editors.active().is_none() {
                return Outcome::done();
            }
            let enabled = workbench.setting(ENABLED) == json!(true);
            let focused = workbench.sticky_scroll.is_focused(window);
            let mut settings = workbench.settings.lock().unwrap();
            match settings.update_value_derived(ENABLED, Some(&json!(!enabled))) {
                Ok(change) if !change.is_empty() => workbench.host.send_configuration_change(&settings, &change),
                Ok(_) => {}
                Err(error) => return Outcome::error(format!("writing {ENABLED}: {error}")),
            }
            drop(settings);
            if focused {
                window.focus(&workbench.editor_focus, cx);
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("editor.action.focusStickyScroll", |workbench, _, window, cx| {
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            let count = workbench.sticky_lines(editor).0.len();
            // focus(): an already focused widget keeps its line.
            if count > 0 && !workbench.sticky_scroll.is_focused(window) {
                workbench.sticky_scroll.focused_index = count - 1;
                window.focus(&workbench.sticky_scroll.focus, cx);
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("editor.action.selectNextStickyScrollLine", |workbench, _, window, cx| {
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            let count = workbench.sticky_lines(editor).0.len();
            if workbench.sticky_scroll.is_focused(window) && workbench.sticky_scroll.focused_index + 1 < count {
                workbench.sticky_scroll.focused_index += 1;
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("editor.action.selectPreviousStickyScrollLine", |workbench, _, window, cx| {
            if workbench.sticky_scroll.is_focused(window) && workbench.sticky_scroll.focused_index > 0 {
                workbench.sticky_scroll.focused_index -= 1;
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("editor.action.goToFocusedStickyScrollLine", |workbench, _, window, cx| {
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            if !workbench.sticky_scroll.is_focused(window) {
                return Outcome::done();
            }
            let lines = workbench.sticky_lines(editor).0;
            if let Some(sticky) = lines.get(workbench.sticky_scroll.focused_index) {
                let position = Position::new(sticky.line - 1, 0);
                workbench.reveal_from_sticky(position, Reveal::Position(position), window, cx);
            }
            Outcome::done()
        });
        self.commands.register("editor.action.selectEditor", |workbench, _, window, cx| {
            if workbench.sticky_scroll.is_focused(window) {
                window.focus(&workbench.editor_focus, cx);
                cx.notify();
            }
            Outcome::done()
        });
    }
}

/// The char columns of the span under `visible`; `getColumnOfNodeOffset` takes its start. `None` past the text,
/// where the pointer is on the line's element instead of a span.
#[cfg(test)]
fn span_at(text: &str, span_starts: &[usize], visible: f32, tab_size: usize) -> Option<Range<usize>> {
    let layout = crate::editor::injected_text::LineLayout::new(text, tab_size, []);
    span_at_with(text, span_starts, visible, |column| layout.text_x_at(column))
}

fn span_at_with(text: &str, span_starts: &[usize], visible: f32, x_at: impl Fn(usize) -> f32) -> Option<Range<usize>> {
    let mut byte_under = None;
    for (char_index, (byte, _)) in text.char_indices().enumerate() {
        if visible < x_at(char_index + 1) {
            byte_under = Some(byte);
            break;
        }
    }
    let byte = byte_under.filter(|_| visible >= 0.)?;
    let start = span_starts.iter().rev().find(|&&start| start <= byte).copied().unwrap_or(0);
    let end = span_starts.iter().find(|&&start| start > byte).copied().unwrap_or(text.len());
    let column = |byte: usize| text[..byte].chars().count();
    Some(column(start)..column(end))
}

/// `getMouseEventTarget`'s `innerText === innerHTML`: viewLineRenderer.ts writes spaces and tabs as `&nbsp;` and
/// escapes `<`, `>` and `&`, so a span with any of them is no link target.
fn renders_as_plain_text(text: &str, columns: &Range<usize>) -> bool {
    !text.chars().skip(columns.start).take(columns.len()).any(|c| matches!(c, ' ' | '\t' | '<' | '>' | '&' | '\0'))
}

#[cfg(test)]
mod tests {
    use super::{renders_as_plain_text, span_at};

    #[test]
    fn the_span_under_the_pointer_is_found_by_its_columns() {
        let text = "\tfn merge(a) {";
        let starts = [0, 1, 3, 4, 9, 10, 11, 12, 13];
        assert_eq!(span_at(text, &starts, 0.5, 4), Some(0..1));
        assert_eq!(span_at(text, &starts, 9.5, 4), Some(4..9));
        assert_eq!(span_at(text, &starts, 4.2, 4), Some(1..3));
        assert_eq!(span_at(text, &starts, 40., 4), None);
        assert!(renders_as_plain_text(text, &(4..9)));
        assert!(!renders_as_plain_text(text, &(0..1)), "a tab renders as &nbsp;");
    }

    /// stickyScrollController.ts `onMouseMoveOrRelevantKeyDown`: with Cmd over a sticky span that has definitions the
    /// span is underlined, asked at its second character; releasing Cmd or a span without definitions removes it.
    #[gpui::test]
    fn cmd_over_a_sticky_span_with_definitions_underlines_it(cx: &mut gpui::TestAppContext) {
        use crate::workbench::goto_symbol::tests::{answer, link, open};
        let (workbench, cx, receiver, dir) = open(cx, "sticky-link", "function foo() {\n  return 1;\n}\n");
        let cmd = crate::keybindings::ctrl_cmd_key();
        let underlined = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.sticky_link_styles(workbench.editors.active().unwrap(), 1, 4).iter().map(|(range, _)| range.clone()).collect::<Vec<_>>());

        workbench.update(cx, |workbench, cx| workbench.sticky_link_moved(Some((1, 9..12)), gpui::Modifiers::default(), cx));
        cx.run_until_parked();
        assert!(receiver.try_iter().all(|message| message.method != "$provideDefinition"), "no lookup without Cmd");
        workbench.update(cx, |workbench, cx| workbench.sticky_link_moved(Some((1, 9..12)), cmd, cx));
        cx.run_until_parked();
        let asked: Vec<_> = receiver.try_iter().filter(|message| message.method == "$provideDefinition").collect();
        assert_eq!(asked[0].args[2], serde_json::json!({ "lineNumber": 1, "column": 11 }));
        for message in asked {
            let _ = message.reply.expect("a call").send(Ok(serde_json::json!([link(&dir, 1, 10, 13)])));
        }
        cx.run_until_parked();
        assert_eq!(underlined(cx), [9..12]);

        workbench.update(cx, |workbench, cx| workbench.sticky_link_moved(Some((1, 9..12)), gpui::Modifiers::default(), cx));
        assert!(underlined(cx).is_empty(), "releasing Cmd removes the underline");
        workbench.update(cx, |workbench, cx| workbench.sticky_link_moved(Some((1, 0..8)), cmd, cx));
        cx.run_until_parked();
        answer(&receiver, "$provideDefinition", serde_json::json!([]), cx);
        workbench.read_with(cx, |workbench, _| assert!(workbench.sticky_link_styles(workbench.editors.active().unwrap(), 1, 4).is_empty()));
    }
}
