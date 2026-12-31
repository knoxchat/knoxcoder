//! codeCoverageDecorations.ts's inline coverage: the `coverage-deco-inline` fill and outline of each statement and
//! branch, the `countBadge` before it and the missed-branch indicator after it, shown with `showInline` or while
//! the mouse is over the line numbers, and their `hoverMessage`.

use gpui::{AnyElement, BoxShadow, ClickEvent, Context, Div, MouseButton, MouseDownEvent, PathBuilder, Rgba, Window, canvas, div, point, prelude::*, px};
use serde_json::json;

use super::Workbench;
use super::content_hover::{Anchor, Part, PartContent, Participant};
use super::hover::{HoverContent, HoverOptions};
use crate::editor::injected_text::{InjectedText, InjectionOwner, LineLayout, WrapWidth};
use crate::editor::{OpenEditor, Position};
use crate::testing_coverage::{InlineCoverage, describe, inline_coverage};

/// `BRANCH_MISS_INDICATOR_CHARS` of nbsp.
const BRANCH_MISS_INDICATOR: &str = "\u{a0}\u{a0}\u{a0}\u{a0}";

impl Workbench {
    /// `apply` in every editor, run on every render: the file's inline ranges, and the badges and indicators of the
    /// editors that show them as injected text.
    pub(super) fn sync_inline_coverage(&mut self, cx: &mut Context<Self>) {
        let mut inline = std::collections::HashMap::new();
        let mut wanted = Vec::new();
        for editor in self.editors.all_editors() {
            let document = editor.document();
            let ranges = self.file_coverage(&document.uri()).and_then(|file| Some(inline_coverage(self.coverage_details(&file, cx)?, &document.lines))).unwrap_or_default();
            wanted.push(if self.shows_inline_coverage(editor.model_id) { self.coverage_injections(&ranges) } else { Vec::new() });
            inline.insert(editor.model_id, ranges);
        }
        self.testing.coverage.inline = inline;
        for (editor, injections) in self.editors.all_editors_mut().zip(wanted) {
            let current = editor.injected_text.iter().filter(|injection| injection.owner == InjectionOwner::Coverage);
            if !current.eq(injections.iter()) {
                editor.set_injected_text(InjectionOwner::Coverage, injections);
            }
        }
        self.sync_coverage_toolbar_zones();
    }

    /// `CoverageToolbarWidget.show` and `hide`: with `testing.coverageToolbarEnabled`, a 30px zone above the first
    /// line of each editor whose file has coverage makes room for the toolbar.
    fn sync_coverage_toolbar_zones(&mut self) {
        let enabled = self.setting("testing.coverageToolbarEnabled") != false;
        let shown: Vec<bool> = self.editors.all_tabs().map(|editor| enabled && self.file_coverage(&editor.document().uri()).is_some()).collect();
        let zones = &mut self.testing.coverage.toolbar_zones;
        // A zone went with its editor.
        zones.retain(|&id, _| self.editors.all_tabs().any(|editor| editor.model_id == id));
        for (editor, shown) in self.editors.all_tabs_mut().zip(shown) {
            match (zones.get(&editor.model_id).copied(), shown) {
                (None, true) => drop(zones.insert(editor.model_id, editor.add_view_zone(None, 30.))),
                (Some(zone), false) => {
                    editor.remove_view_zone(zone);
                    zones.remove(&editor.model_id);
                }
                _ => {}
            }
        }
    }

    /// `CoverageToolbarWidget`, a `TOP_CENTER` overlay across the editor: the file's statement, function and branch
    /// bars, then Go to Previous and Next Uncovered Line, Show or Hide Inline, the per-test filter and Rerun.
    pub(super) fn coverage_toolbar(&self, editor: &OpenEditor, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.testing.coverage.toolbar_zones.get(&editor.model_id)?;
        let file = self.file_coverage(&editor.document().uri())?;
        let (result, _, _) = self.selected_coverage()?;
        let has_uncovered = file.statement.covered < file.statement.total;
        let context = self.key_context(window);
        let toggle_keybinding = self.keybindings.resolver.lookup_primary_keybinding("testing.toggleInlineCoverage", &context).map(|item| crate::keybindings::label(&item.keybinding));
        let toggle = crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.toggleInlineCoverage"), "Toggle Inline");
        let toggle_label = if self.testing.coverage.show_inline { crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.hideInlineCoverage"), "Hide Inline") } else { crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.showInlineCoverage"), "Show Inline") };
        let mut actions = vec![
            self.coverage_toolbar_action("arrow-up", None, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.goToPreviousMissedLine"), "Go to Previous Uncovered Line").into_owned(), has_uncovered, cx, move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.execute_command("testing.coverage.goToPreviousMissedLine", Vec::new(), window, cx))),
            self.coverage_toolbar_action("arrow-down", None, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.goToNextMissedLine"), "Go to Next Uncovered Line").into_owned(), has_uncovered, cx, move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.execute_command("testing.coverage.goToNextMissedLine", Vec::new(), window, cx))),
            self.coverage_toolbar_action("coverage", Some(&toggle_label), match toggle_keybinding { Some(key) => format!("{toggle} ({key})"), None => toggle.into_owned() }, true, cx, move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.execute_command("testing.toggleInlineCoverage", Vec::new(), window, cx))),
        ];
        let filter_label = match &self.testing.coverage.filter_to_test {
            Some(test) => Some(crate::nls::localize_args("vs/workbench/contrib/testing/browser/codeCoverageDisplayUtils#testing.coverageForTest", "Showing \"{0}\"", &[result.items.get(test.as_str()).map_or("", |item| item.label())])),
            None => (!file.per_test.is_empty()).then(|| crate::nls::localize_args("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.coverageForTestAvailable", "{0} test(s) ran code in this file", &[&file.per_test.len().to_string()])),
        };
        if let Some(label) = &filter_label {
            actions.push(self.coverage_toolbar_action("filter", Some(label), label.clone(), true, cx, move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.execute_command("testing.coverageFilterToTestInEditor", Vec::new(), window, cx))));
        }
        let running = self.testing.coverage.toolbar_rerun.as_ref().is_some_and(|run| self.testing.results.iter().find(|result| &result.id == run).is_some_and(|result| result.completed_at.is_none()));
        let rerun = crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDecorations#testing.rerun"), "Rerun");
        actions.push(self.coverage_toolbar_action("debug-rerun", Some(&rerun), rerun.to_string(), !running, cx, |workbench, window, cx| workbench.rerun_coverage_test(window, cx)));
        let bars = self.coverage_bars(file.statement, file.branch, file.declaration, false, false);
        let row = div().flex().items_center().px(px(22.)).h(px(25.)).child(bars).child(div().flex().items_center().children(actions));
        let shadow = self.theme.color("editorStickyScroll.shadow");
        let widget = div()
            .id("coverage-summary-widget")
            .debug_selector(|| "coverage-summary-widget".into())
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .font_family(".SystemUIFont")
            .text_color(self.color("editor.foreground"))
            .bg(self.color("editor.background"))
            // testing.css: `box-shadow: var(--vscode-editorStickyScroll-shadow) 0 3px 2px -2px`; CSS blur 2px is sigma 1px.
            .when_some(shadow, |widget, shadow| widget.shadow(vec![BoxShadow { color: shadow.into(), offset: point(px(0.), px(3.)), blur_radius: px(1.), spread_radius: px(-2.), inset: false }]))
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
                let context = workbench.key_context(window);
                let anchor = gpui::Bounds { origin: event.position, size: gpui::Size::default() };
                workbench.show_context_menu(crate::menus::MenuId::StickyScrollContext, &context, anchor, Vec::new(), window, cx);
            }))
            .child(row);
        Some(widget.into_any_element())
    }

    /// `rerunTest`: the coverage's run again, its Rerun disabled until that run completes.
    fn rerun_coverage_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((result, _, _)) = self.selected_coverage() else { return };
        let request = result.request.clone();
        self.testing.coverage.toolbar_rerun = Some(self.run_resolved_tests(request, window, cx));
        cx.notify();
    }

    /// An `ActionWithIcon`: `iconOnly` as a codicon `ActionViewItem`, else a `CodiconActionViewItem` of icon and label
    /// (testing.css `.coverage-summary-widget .action-label`).
    fn coverage_toolbar_action(&self, icon: &str, label: Option<&str>, tooltip: String, enabled: bool, cx: &mut Context<Self>, run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> AnyElement {
        let color = if enabled { self.color("editor.foreground") } else { self.color("disabledForeground") };
        let mut item = div().id(gpui::SharedString::from(format!("coverage-toolbar-{icon}"))).mx(px(3.)).px(px(4.)).flex().items_center().rounded(px(5.)).text_size(px(13.)).whitespace_nowrap();
        item = match label {
            Some(label) => item.child(self.icon(icon, 16., 16., color).mr(px(4.))).child(div().text_color(color).child(label.to_owned())),
            None => item.child(self.icon(icon, 16., 16., color)),
        };
        let hover = self.hover_target(gpui::SharedString::from(format!("coverage-toolbar-hover-{icon}")), HoverContent::Text(tooltip), HoverOptions::action_item());
        let item = item.child(hover);
        if !enabled {
            return item.into_any_element();
        }
        item.cursor_pointer()
            .hover(|item| item.bg(self.color("toolbar.hoverBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                run(workbench, window, cx);
            }))
            .into_any_element()
    }

    /// `applyHoverOptions` holds for every range: `showInline`, or `hoverLineNumber` of the editor.
    fn shows_inline_coverage(&self, model_id: u32) -> bool {
        self.testing.coverage.show_inline || self.testing.coverage.hovered_line_numbers == Some(model_id)
    }

    /// The `countBadge` before each primary range (`id` its index) and the indicator after each missed branch.
    fn coverage_injections(&self, ranges: &[InlineCoverage]) -> Vec<InjectedText> {
        let font_size = self.active_editor_font_size();
        let char_width = self.editors.viewport.char_width;
        let mut injections = Vec::new();
        for (id, range) in ranges.iter().enumerate() {
            if let Some(count) = &range.count {
                // testing.css `.coverage-deco-inline-count`: 0.7em text with its 0.4em and 0.7em margins and 0.2em padding.
                let columns = 0.7 * count.chars().count() as f32 + 0.7 * 1.3 * font_size / char_width;
                let position = Position::new(range.start.0, range.start.1);
                injections.push(InjectedText { position, columns, content: count.clone(), wrap: WrapWidth::Chars, owner: InjectionOwner::Coverage, id, at_range_start: true });
            }
            if range.branch_miss {
                let position = Position::new(range.end.0, range.end.1);
                injections.push(InjectedText { position, columns: 4., content: BRANCH_MISS_INDICATOR.into(), wrap: WrapWidth::Chars, owner: InjectionOwner::Coverage, id, at_range_start: false });
            }
        }
        injections.sort_by_key(|injection| injection.position);
        injections
    }

    /// The `coverage-deco-inline` boxes on model line `line`: the hit or miss fill with its 1px outline inset by
    /// `outline-offset: -1px`, stronger on the hovered range (theme.ts `.coverage-deco-hovered`).
    pub(super) fn coverage_inline_boxes(&self, editor: &OpenEditor, line: usize, layout: &LineLayout, char_width: f32) -> Vec<Div> {
        if !self.shows_inline_coverage(editor.model_id) {
            return Vec::new();
        }
        let Some(ranges) = self.testing.coverage.inline.get(&editor.model_id) else { return Vec::new() };
        let line_length = editor.document().lines[line].chars().count();
        let high_contrast = self.theme.kind.is_high_contrast();
        let mut boxes = Vec::new();
        for (index, range) in ranges.iter().enumerate().filter(|(_, range)| !range.branch_miss && range.start.0 <= line && line <= range.end.0) {
            let from = if line == range.start.0 { range.start.1 } else { 0 };
            let to = if line == range.end.0 { range.end.1 } else { line_length };
            if from == to {
                continue;
            }
            let (start, end) = layout.range(from, to);
            let (background, border) = if range.hit { ("testing.coveredBackground", "testing.coveredBorder") } else { ("testing.uncoveredBackground", "testing.uncoveredBorder") };
            let (mut background, mut border) = (self.theme.color(background), self.theme.color(border));
            if self.testing.coverage.hovered_range == Some((editor.model_id, index)) {
                background = background.map(|color| transparent(color, 1.3));
                border = border.map(|color| transparent(color, 2.));
            }
            let mut area = div().absolute().top_0().bottom_0().left(px(start * char_width)).w(px((end - start) * char_width));
            if let Some(background) = background {
                area = area.bg(background);
            }
            if let Some(border) = border {
                // testing.css: the high contrast outline of a hit is dashed.
                area = area.border_1().border_color(border).when(high_contrast && range.hit, |area| area.border_dashed());
            }
            boxes.push(area.debug_selector(move || format!("coverage-inline-{line}-{index}")));
        }
        boxes
    }

    /// A `coverage-deco-inline-count` badge, or the `coverage-deco-branch-miss-indicator` with its `question` icon.
    pub(super) fn coverage_injection_element(&self, content: &str, left: f32, line_height: f32) -> AnyElement {
        let font_size = self.active_editor_font_size();
        let char_width = self.editors.viewport.char_width;
        if content == BRANCH_MISS_INDICATOR {
            let icon = self.icon("question", line_height / 2., line_height / 2., self.color("editor.foreground"));
            let mut marker = div().p(px(line_height / 10.)).rounded(px(2.)).border_1().child(icon);
            // theme.ts: no rule where the theme has no `testing.uncoveredBackground`.
            if let Some(miss) = self.theme.color("testing.uncoveredBackground") {
                let badge = crate::theme::make_opaque(transparent(miss, 2.), self.color("editor.background"));
                marker = marker.border_color(transparent(badge, 1.3)).bg(badge);
            }
            let indicator = div().absolute().top_0().left(px(left)).w(px(4. * char_width)).h(px(line_height)).flex().items_center().justify_center().child(marker);
            return indicator.debug_selector(|| "coverage-branch-miss".into()).into_any_element();
        }
        let (background, foreground) = (self.color("testing.coverCountBadgeBackground"), self.color("testing.coverCountBadgeForeground"));
        let em = 0.7 * font_size;
        let height = 1.2 * em + 0.4 * em;
        let label = div().h(px(height)).pl(px(0.2 * em)).flex().items_center().rounded_l(px(2.)).bg(background).text_color(foreground).text_size(px(em)).child(content.to_owned());
        // The `::after` arrow: two triangles of the badge color meeting at the middle of its right side.
        let arrow = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (x, y, size) = (bounds.origin.x, bounds.origin.y, bounds.size);
                let mut path = PathBuilder::fill();
                path.move_to(point(x, y));
                path.line_to(point(x + size.width, y + size.height / 2.));
                path.line_to(point(x, y + size.height));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, background);
                }
            },
        )
        .w(px(0.5 * em))
        .h(px(height));
        let badge = div().flex().child(label).child(arrow);
        let row = div().absolute().top_0().left(px(left + 0.4 * em)).h(px(line_height)).flex().items_center().whitespace_nowrap().child(badge);
        row.debug_selector(|| "coverage-count-badge".into()).into_any_element()
    }

    /// markdownHoverParticipant.ts `computeSync` over the shown ranges' `hoverMessage` (`describe`).
    pub(super) fn coverage_hover_parts(&self, editor: &OpenEditor, anchor: Anchor) -> Vec<Part> {
        if !self.shows_inline_coverage(editor.model_id) {
            return Vec::new();
        }
        let Some(ranges) = self.testing.coverage.inline.get(&editor.model_id) else { return Vec::new() };
        let Some(details) = self.file_coverage(&editor.document().uri()).and_then(|file| self.cached_coverage_details(&file)) else { return Vec::new() };
        let lines = &editor.document().lines;
        let mut parts = Vec::new();
        for range in ranges.iter().filter(|range| range.start.0 <= anchor.line && anchor.line <= range.end.0) {
            let from = if range.start.0 == anchor.line { range.start.1 } else { 0 };
            let to = if range.end.0 == anchor.line { range.end.1 } else { lines[anchor.line].chars().count() };
            if from > anchor.start || anchor.end > to {
                continue;
            }
            let content = PartContent::Markdown(vec![json!({ "value": describe(details, range.detail, range.branch, lines) })]);
            let (start, end) = (Position::new(range.start.0, range.start.1), Position::new(range.end.0, range.end.1));
            parts.push(Part { participant: Participant::Markdown, ordinal: parts.len(), start, end, content, source: None, copy_content: None });
        }
        parts
    }

    /// `onMouseMove` in the active editor: over its line numbers `hoverLineNumber`, over its text with `showInline`
    /// `hoverInlineDecoration` of the first range touching `text` (line, model x), else neither.
    pub(super) fn coverage_mouse_moved(&mut self, line_numbers: bool, text: Option<(usize, f32)>, cx: &mut Context<Self>) {
        let model_id = self.editors.active().map_or(u32::MAX, |editor| editor.model_id);
        let coverage = &self.testing.coverage;
        let has_ranges = coverage.inline.get(&model_id).is_some_and(|ranges| !ranges.is_empty());
        let hovered_line_numbers = (line_numbers && has_ranges && !coverage.show_inline).then_some(model_id);
        let hovered_range = match text.filter(|_| coverage.show_inline && !line_numbers) {
            Some((line, x)) => self.editors.active().and_then(|editor| {
                let text = &editor.document().lines[line];
                let column = LineLayout::new(text, editor.document().indentation.tab_size, std::iter::empty()).column_at(x);
                let position = (line, column);
                let ranges = coverage.inline.get(&model_id)?;
                ranges.iter().position(|range| range.start <= position && position <= range.end).map(|index| (model_id, index))
            }),
            None => None,
        };
        if (hovered_line_numbers, hovered_range) != (coverage.hovered_line_numbers, coverage.hovered_range) {
            self.testing.coverage.hovered_line_numbers = hovered_line_numbers;
            self.testing.coverage.hovered_range = hovered_range;
            cx.notify();
        }
    }
}

/// color.ts `transparent`: the alpha times `factor`.
fn transparent(color: Rgba, factor: f32) -> Rgba {
    Rgba { a: (color.a * factor).min(1.), ..color }
}
