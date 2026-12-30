//! editor/contrib/gotoError: the marker list of markerNavigationService.ts, the `MarkerController` of gotoError.ts
//! and its `MarkerNavigationWidget` (gotoErrorWidget.ts), a peek view (peekView.ts) in a view zone (zoneWidget.ts).

use std::sync::Arc;

use gpui::{AnyElement, ClickEvent, Context, PathBuilder, Window, canvas, div, point, prelude::*, px};
use serde_json::Value;

use super::Workbench;
use super::editor_view::font_info::EditorFont;
use super::hover::HoverOptions;
use super::model_events::Cursor;
use crate::editor::Reveal;
use crate::commands::Outcome;
use crate::editor::marker_decorations::validate;
use crate::editor::{OpenEditor, Position, Selection, TextDocument, VerticalReveal, utf16_column};
use crate::languages::Languages;
use crate::markers::{ERROR, INFO, Marker, MarkerService, ReadOptions, WARNING};

/// zoneWidget.ts: the arrow is a third of a line high, the frame `frameWidth` 1.
const ARROW_HEIGHT: f32 = 6.;
const FRAME_WIDTH: f32 = 1.;
const UI_FONT: &str = ".SystemUIFont";

/// A 1-based line and UTF-16 column, as markers count.
type MarkerPosition = (usize, usize);

/// markerNavigationService.ts `MarkerList` over the errors, warnings and infos of one resource, or of all.
pub(super) struct MarkerList {
    resource: Option<String>,
    markers: Vec<Arc<Marker>>,
    next: Option<usize>,
}

impl MarkerList {
    fn new(resource: Option<String>, service: &MarkerService, by_position: bool) -> Self {
        let mut list = MarkerList { resource, markers: Vec::new(), next: None };
        list.update(service, by_position);
        list
    }

    /// `updateMarker`: whether the sorted markers differ in resource, range, severity or message.
    fn update(&mut self, service: &MarkerService, by_position: bool) -> bool {
        let mut markers = service.read(ReadOptions { resource: self.resource.as_deref(), severities: Some(ERROR | WARNING | INFO), ..Default::default() });
        markers.sort_by(|a, b| {
            let by_range = range_of(a).cmp(&range_of(b));
            let by_severity = b.severity.cmp(&a.severity);
            a.resource.cmp(&b.resource).then(if by_position { by_range.then(by_severity) } else { by_severity.then(by_range) })
        });
        let same = |a: &Arc<Marker>, b: &Arc<Marker>| a.resource == b.resource && range_of(a) == range_of(b) && a.severity == b.severity && a.message == b.message;
        if markers.len() == self.markers.len() && markers.iter().zip(&self.markers).all(|(a, b)| same(a, b)) {
            return false;
        }
        self.markers = markers;
        true
    }

    /// `selected`: the marker with its 1-based index and the count.
    fn selected(&self) -> Option<(Arc<Marker>, usize, usize)> {
        let index = self.next?;
        Some((self.markers.get(index)?.clone(), index + 1, self.markers.len()))
    }

    /// `_initIdx`: in the model's resource, the marker at or after `position` (an empty marker spans its word);
    /// in another resource, the first marker of the resource after it, or the last one before it going back.
    fn init_index(&mut self, forward: bool, resource: &str, document: &TextDocument, languages: &Languages, position: MarkerPosition) {
        let count = self.markers.len();
        let next = match self.markers.iter().position(|marker| marker.resource == resource) {
            None => {
                let index = self.markers.partition_point(|marker| marker.resource.as_str() < resource);
                if forward { index } else { (count + index - 1) % count }
            }
            Some(first) => {
                let mut found = None;
                for (index, marker) in self.markers.iter().enumerate().skip(first) {
                    if marker.resource != resource {
                        break;
                    }
                    let (start, end) = word_range(marker, document, languages);
                    if contains((start, end), position) || position <= start {
                        found = Some((index, !contains((start, end), position)));
                        break;
                    }
                }
                match found {
                    None if forward => 0,
                    None => count - 1,
                    // Went past the position: going back starts at the marker before.
                    Some((index, true)) if !forward => index.checked_sub(1).unwrap_or(count - 1),
                    Some((index, _)) => index,
                }
            }
        };
        // Forward past the last resource the index is the count and nothing is selected, as upstream.
        self.next = Some(next);
    }

    /// `move`: whether the selected marker changed.
    fn move_to(&mut self, forward: bool, resource: &str, document: &TextDocument, languages: &Languages, position: MarkerPosition) -> bool {
        let count = self.markers.len();
        if count == 0 {
            return false;
        }
        let old = self.next;
        match self.next {
            None => self.init_index(forward, resource, document, languages, position),
            Some(index) if forward => self.next = Some((index + 1) % count),
            Some(index) => self.next = Some((index + count - 1) % count),
        }
        old != self.next
    }

    /// `find`: the marker of `resource` containing `position`.
    fn find(&self, resource: &str, position: MarkerPosition) -> Option<(Arc<Marker>, usize, usize)> {
        let first = self.markers.iter().position(|marker| marker.resource == resource)?;
        let index = (first..self.markers.len()).find(|&index| contains(range_of(&self.markers[index]), position))?;
        Some((self.markers[index].clone(), index + 1, self.markers.len()))
    }
}

fn range_of(marker: &Marker) -> (MarkerPosition, MarkerPosition) {
    ((marker.start_line, marker.start_column), (marker.end_line, marker.end_column))
}

/// `Range.containsPosition`.
fn contains((start, end): (MarkerPosition, MarkerPosition), position: MarkerPosition) -> bool {
    start <= position && position <= end
}

/// An empty marker's range grows to `getWordAtPosition` of its start.
fn word_range(marker: &Marker, document: &TextDocument, languages: &Languages) -> (MarkerPosition, MarkerPosition) {
    let lines = &document.lines;
    let (start, end) = range_of(marker);
    if start != end {
        return (start, end);
    }
    let Some(line) = lines.get(start.0 - 1) else { return (start, end) };
    let column = validate(lines, start.0, start.1).column;
    match document.word_at(languages, start.0 - 1, column) {
        Some(word) => ((start.0, utf16_column(line, word.start) + 1), (start.0, utf16_column(line, word.end) + 1)),
        None => (start, end),
    }
}

fn marker_position(editor: &OpenEditor, position: Position) -> MarkerPosition {
    (position.line + 1, utf16_column(&editor.document().lines[position.line], position.column) + 1)
}

/// The `MarkerController` session: the list and the widget, from the first navigation until it closes.
#[derive(Default)]
pub(super) struct MarkerNavigation {
    session: Option<Session>,
    /// The message's `ScrollableElement`.
    pub(super) scroll: gpui::ScrollHandle,
}

struct Session {
    list: MarkerList,
    model_id: u32,
    widget: Option<MarkerWidget>,
}

struct MarkerWidget {
    zone_id: u32,
    marker: Arc<Marker>,
    index: usize,
    total: usize,
    stale: bool,
}

impl Workbench {
    pub(super) fn register_marker_navigation_commands(&mut self) {
        let actions = [("editor.action.marker.next", true, false), ("editor.action.marker.prev", false, false), ("editor.action.marker.nextInFiles", true, true), ("editor.action.marker.prevInFiles", false, true)];
        for (id, forward, multi_file) in actions {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.navigate_markers(forward, multi_file, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("closeMarkersNavigation", |workbench, _, window, cx| {
            workbench.close_marker_navigation(true, window, cx);
            Outcome::done()
        });
    }

    /// `markersNavigationVisible`: set from the first navigation until the session ends, shown or not.
    pub(super) fn markers_navigation_visible(&self) -> bool {
        self.marker_navigation.session.is_some()
    }

    /// `MarkerController.navigate`.
    fn navigate_markers(&mut self, forward: bool, multi_file: bool, window: &mut Window, cx: &mut Context<Self>) {
        let by_position = self.setting("problems.sortOrder") == "position";
        let Some(editor) = self.editors.active() else { return };
        let resource = editor.document().uri_string();
        let position = marker_position(editor, editor.selection().head);
        let model_id = editor.model_id;
        let filter = (!multi_file).then(|| resource.clone());
        // `_getOrCreateModel`: a list of other resources ends the session; the new list starts past the cursor.
        if self.marker_navigation.session.as_ref().is_none_or(|session| session.list.resource != filter) {
            let reuse_position = self.marker_navigation.session.is_some();
            self.end_marker_session();
            let mut list = MarkerList::new(filter, &self.diagnostics.service, by_position);
            let editor = self.editors.active().expect("checked above");
            if reuse_position {
                list.move_to(true, &resource, &editor.document(), &self.languages, position);
            }
            self.marker_navigation.session = Some(Session { list, model_id, widget: None });
        }
        let editor = self.editors.active().expect("checked above");
        let session = self.marker_navigation.session.as_mut().expect("created above");
        session.list.move_to(forward, &resource, &editor.document(), &self.languages, position);
        let Some((marker, index, total)) = session.list.selected() else { return cx.notify() };
        if marker.resource == resource {
            return self.show_at_marker(marker, index, total, window, cx);
        }
        // Another resource: its editor opens with the marker selected near the top and navigates there.
        self.end_marker_session();
        let Some(path) = crate::editor_history::file_path(&marker.resource) else { return cx.notify() };
        self.open_file(path, false, window, cx);
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active_mut().filter(|editor| editor.document().uri_string() == marker.resource) else { return cx.notify() };
        let document = editor.document();
        let lines = &document.lines;
        let (start, end) = (validate(lines, marker.start_line, marker.start_column), validate(lines, marker.end_line, marker.end_column));
        drop(document);
        editor.set_selections(vec![Selection { anchor: start, head: end }]);
        editor.reveal_range(start, end, VerticalReveal::NearTop, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "code.jump", reveal: Reveal::Nothing }, cx);
        window.focus(&self.editor_focus, cx);
        self.navigate_markers(forward, multi_file, window, cx);
    }

    /// `MarkerController.showAtMarker` (the hover's View Problem): the list of the editor's resource, its index reset
    /// and moved forward from the marker's start.
    pub(super) fn show_marker_navigation_at(&mut self, marker: &Marker, window: &mut Window, cx: &mut Context<Self>) {
        let by_position = self.setting("problems.sortOrder") == "position";
        let Some(editor) = self.editors.active() else { return };
        let resource = editor.document().uri_string();
        let model_id = editor.model_id;
        if self.marker_navigation.session.as_ref().is_none_or(|session| session.list.resource.as_deref() != Some(resource.as_str())) {
            self.end_marker_session();
            let list = MarkerList::new(Some(resource.clone()), &self.diagnostics.service, by_position);
            self.marker_navigation.session = Some(Session { list, model_id, widget: None });
        }
        let editor = self.editors.active().expect("checked above");
        let session = self.marker_navigation.session.as_mut().expect("created above");
        session.list.next = None;
        session.list.move_to(true, &resource, &editor.document(), &self.languages, (marker.start_line, marker.start_column));
        if let Some((marker, index, total)) = session.list.selected() {
            self.show_at_marker(marker, index, total, window, cx);
        }
    }

    /// `MarkerNavigationWidget.showAtMarker`: the zone below the cursor when the marker contains it, else below the
    /// marker's start, the cursor moved there, revealed, and the editor focused.
    fn show_at_marker(&mut self, marker: Arc<Marker>, index: usize, total: usize, window: &mut Window, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("the session's editor is active");
        let document = editor.document();
        let lines = &document.lines;
        let (start, end) = (validate(lines, marker.start_line, marker.start_column), validate(lines, marker.end_line, marker.end_column));
        let head = editor.selection().head;
        let position = if start <= head && head <= end { head } else { start };
        drop(document);
        let session = self.marker_navigation.session.as_mut().expect("navigating");
        if let Some(widget) = session.widget.take() {
            editor.remove_view_zone(widget.zone_id);
        }
        // `_getMaximumHeightInLines`: max(12, 80% of the editor).
        let height_in_lines = (3 + message_lines(&marker).min(17)) as f32;
        let height_in_lines = height_in_lines.min(12f32.max(viewport.height / viewport.line_height * 0.8));
        let zone_id = editor.add_view_zone(Some(position), height_in_lines * viewport.line_height);
        let aria_label = marker_aria_label(&marker, &editor.document().lines);
        session.widget = Some(MarkerWidget { zone_id, marker, index, total, stale: false });
        editor.set_selections(vec![Selection::caret(position)]);
        // `_showImpl.revealRange`: the line and the zone below it, the last line near the top.
        let below = Position::new((position.line + 1).min(lines_len(editor) - 1), 0);
        match position.line + 1 == lines_len(editor) {
            true => editor.reveal_range(position, position, VerticalReveal::NearTop, viewport),
            false => editor.reveal_range(Position::new(position.line, 0), below, VerticalReveal::Simple, viewport),
        }
        editor.reveal_range(position, position, VerticalReveal::CenterIfOutsideViewport, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
        self.aria_status(&aria_label);
        self.editor_scrolled(cx);
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// `MarkerController.close`.
    fn close_marker_navigation(&mut self, focus_editor: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.end_marker_session();
        if focus_editor {
            window.focus(&self.editor_focus, cx);
        }
        cx.notify();
    }

    /// `_cleanUp`: the widget's zone goes with the session.
    fn end_marker_session(&mut self) {
        let Some(session) = self.marker_navigation.session.take() else { return };
        let Some(widget) = session.widget else { return };
        if let Some(editor) = self.editors.all_editors_mut().find(|editor| editor.model_id == session.model_id) {
            editor.remove_view_zone(widget.zone_id);
        }
    }

    /// The controller's editor listeners, run on every render: another model ends the session
    /// (`onDidChangeModel`), a cursor outside the selected marker resets the list (`onDidChangeCursorPosition`).
    pub(super) fn follow_marker_navigation_cursor(&mut self) {
        let Some(session) = &self.marker_navigation.session else { return };
        let Some(editor) = self.editors.active().filter(|editor| editor.model_id == session.model_id) else { return self.end_marker_session() };
        let position = marker_position(editor, editor.selection().head);
        let session = self.marker_navigation.session.as_mut().expect("checked above");
        if !session.list.selected().is_some_and(|(marker, ..)| contains(range_of(&marker), position)) {
            session.list.next = None;
        }
    }

    /// The list's `onDidChange`: the widget shows the marker now at its position, or its old one as stale.
    pub(super) fn marker_navigation_markers_changed(&mut self) {
        let by_position = self.setting("problems.sortOrder") == "position";
        let Some(session) = self.marker_navigation.session.as_mut() else { return };
        if !session.list.update(&self.diagnostics.service, by_position) {
            return;
        }
        session.list.next = None;
        let Some(widget) = session.widget.as_mut() else { return };
        let Some(editor) = self.editors.editors.iter().find(|editor| editor.model_id == session.model_id) else { return };
        let Some(zone) = editor.view_zone(widget.zone_id) else { return };
        let found = session.list.find(&editor.document().uri_string(), marker_position(editor, zone.anchor.expect("marker zones follow a line")));
        match found {
            Some((marker, index, total)) => {
                let aria_label = marker_aria_label(&marker, &editor.document().lines);
                (widget.marker, widget.index, widget.total, widget.stale) = (marker, index, total, false);
                self.aria_status(&aria_label);
            }
            None => widget.stale = true,
        }
    }

    /// The widget over its zone's whitespace, `left` 0 and as wide as the editor without the minimap and the vertical
    /// scrollbar (`_getWidth`), with the arrow at the zone's position (`Arrow`).
    pub(super) fn marker_navigation_widget(&self, editor: &OpenEditor, content_left: f32, char_width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.marker_navigation.session.as_ref().filter(|session| session.model_id == editor.model_id)?;
        let widget = session.widget.as_ref()?;
        let viewport = self.editors.viewport;
        let zone = editor.view_zone(widget.zone_id)?;
        let top = editor.view_zone_top(widget.zone_id, viewport)? - editor.scroll.top;
        let width = content_left + viewport.width - viewport.vertical_scrollbar_width;
        let (frame_key, header_key, icon) = match widget.marker.severity {
            WARNING => ("editorMarkerNavigationWarning.background", "editorMarkerNavigationWarning.headerBackground", "warning"),
            INFO => ("editorMarkerNavigationInfo.background", "editorMarkerNavigationInfo.headerBackground", "info"),
            _ => ("editorMarkerNavigationError.background", "editorMarkerNavigationError.headerBackground", "error"),
        };
        let icon_color = match widget.marker.severity {
            WARNING => self.color("problemsWarningIcon.foreground"),
            INFO => self.color("problemsInfoIcon.foreground"),
            _ => self.color("problemsErrorIcon.foreground"),
        };
        let frame = self.color(frame_key);
        // zoneWidget.ts `show`: the arrow is not pretty at column 1 and moves to column 2.
        let anchor = zone.anchor.expect("marker zones follow a line");
        let line_len = editor.document().lines[anchor.line].chars().count();
        let arrow_column = anchor.column.max(1).min(line_len.max(1));
        let arrow_x = content_left + editor.column_x_of(anchor.line, arrow_column) * char_width - editor.scroll.left;
        let arrow = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (x, y) = (bounds.origin.x, bounds.origin.y);
                let mut path = PathBuilder::fill();
                path.move_to(point(x, y + px(ARROW_HEIGHT)));
                path.line_to(point(x + px(2. * ARROW_HEIGHT), y + px(ARROW_HEIGHT)));
                path.line_to(point(x + px(ARROW_HEIGHT), y));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, frame);
                }
            },
        )
        .absolute()
        .top_0()
        .left(px(arrow_x - ARROW_HEIGHT))
        .w(px(2. * ARROW_HEIGHT))
        .h(px(ARROW_HEIGHT));
        let container_height = zone.height - 2. * ARROW_HEIGHT - 2. * FRAME_WIDTH;
        let file_name = editor.document().path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let detail = marker_detail(widget.index, widget.total);
        let title = div()
            .ml(px(20.))
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_baseline()
            .text_size(px(13.))
            .child(div().self_center().mr(px(4.)).child(self.icon(icon, 16., 16., icon_color)))
            .child(div().whitespace_nowrap().text_color(self.color("peekViewTitleLabel.foreground")).child(file_name))
            .child(div().whitespace_nowrap().ml(px(0.5 * 0.9 * 13.)).text_size(px(0.9 * 13.)).text_color(self.color("peekViewTitleDescription.foreground")).child(detail));
        // The title menu (next, previous) before the peek view's close action.
        let actions = div()
            .flex_1()
            .flex()
            .justify_end()
            .items_center()
            .pr(px(2.))
            .child(self.peek_action("arrow-down", "Go to Next Problem (Error, Warning, Info)", "editor.action.marker.next", cx))
            .child(self.peek_action("arrow-up", "Go to Previous Problem (Error, Warning, Info)", "editor.action.marker.prev", cx))
            .child(self.peek_action("close", "Close", "closeMarkersNavigation", cx));
        let head_height = self.peek_head_height();
        let head = div()
            .h(px(head_height))
            .line_height(px(head_height))
            .flex()
            .justify_between()
            .flex_nowrap()
            .font_family(UI_FONT)
            .when_some(self.theme.color(header_key), |head, color| head.bg(color))
            .child(title)
            .child(actions);
        let body = div()
            .h(px(container_height - head_height))
            .border_t(px(1.))
            .border_color(frame)
            .bg(self.color("editorMarkerNavigation.background"))
            .child(self.marker_message(&widget.marker, widget.stale, self.editor_font_info(editor), cx));
        let container = div()
            .absolute()
            .top(px(ARROW_HEIGHT))
            .left_0()
            .right_0()
            .h(px(container_height + 2. * FRAME_WIDTH))
            .overflow_hidden()
            .border_t(px(FRAME_WIDTH))
            .border_b(px(FRAME_WIDTH))
            .border_color(frame)
            .child(head)
            .child(body);
        let widget = div()
            .id("marker-navigation-widget")
            .absolute()
            .left_0()
            .top(px(top))
            .w(px(width))
            .h(px(zone.height))
            .cursor_default()
            .occlude()
            .child(container)
            .child(arrow);
        Some(widget.into_any_element())
    }

    /// `MessageWidget.update`: the message lines in the editor's font info (`applyFontInfo`), the source and code after the last one, then the
    /// related information, scrolled inside the body.
    fn marker_message(&self, marker: &Marker, stale: bool, font: EditorFont, cx: &mut Context<Self>) -> impl IntoElement {
        let link = self.color("textLink.activeForeground");
        let lines: Vec<&str> = marker.message.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
        let mut details = div().flex().pl(px(6.));
        if let Some(source) = &marker.source {
            details = details.child(div().opacity(0.6).child(source.clone()));
        }
        match &marker.code {
            Value::String(code) => details = details.child(div().opacity(0.6).child(format!("({code})"))),
            Value::Object(code) => {
                let value = code.get("value").and_then(Value::as_str).unwrap_or_default().to_string();
                let target = code.get("target").cloned().unwrap_or(Value::Null);
                details = details.child(
                    div()
                        .id("marker-code-link")
                        .flex()
                        .opacity(0.6)
                        .cursor_pointer()
                        .child("(")
                        .child(div().underline().text_color(link).child(value))
                        .child(")")
                        .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            workbench.open_marker_code(&target, window, cx);
                        })),
                )
            }
            _ => {}
        }
        let has_details = marker.source.is_some() || !marker.code.is_null();
        let mut message = div().flex().flex_col();
        let (last, first_lines) = lines.split_last().expect("split yields a line");
        for line in first_lines {
            message = message.child(div().h(px(font.line_height)).child(line.to_string()));
        }
        message = message.child(div().flex().h(px(font.line_height)).child(last.to_string()).when(has_details, |row| row.child(details)));
        let mut related_block = div();
        let related = marker.related_information.as_array().cloned().unwrap_or_default();
        if !related.is_empty() {
            let mut node = div().pt(px((font.line_height * 0.66).floor()));
            for (index, item) in related.into_iter().enumerate() {
                let resource = super::host_requests::uri_parts(&item["resource"]).ok().map(|(scheme, path)| crate::editor::uri_string(scheme, &path));
                let basename = resource.as_deref().and_then(|uri| uri.rsplit('/').next()).unwrap_or_default().to_string();
                let label = format!("{basename}({}, {}): ", item["startLineNumber"], item["startColumn"]);
                let message = item["message"].as_str().unwrap_or_default().to_string();
                node = node.child(
                    div()
                        .flex()
                        .h(px(font.line_height))
                        .child(div().id(("marker-related", index)).cursor_pointer().text_color(link).child(label).on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                            workbench.open_related_information(&item, window, cx);
                        })))
                        .child(message),
                );
            }
            related_block = related_block.child(node);
        }
        let body = div()
            .id("marker-widget-message")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.marker_navigation.scroll)
            .when(stale, |body| body.opacity(0.6).italic())
            .child(div().pt(px(8.)).pr(px(12.)).pl(px(20.)).whitespace_nowrap().font_family(font.family).font_weight(font.weight).text_size(px(font.size)).line_height(px(font.line_height)).child(message).child(related_block));
        div().relative().size_full().child(body).child(self.list_scroll_layer(super::list_scroll::ListId::MarkerMessage, cx))
    }

    /// `onDidSelectRelatedInformation`: the resource opens pinned with the cursor at the related range's start and
    /// the session closes without focusing the old editor.
    fn open_related_information(&mut self, related: &Value, window: &mut Window, cx: &mut Context<Self>) {
        self.close_marker_navigation(false, window, cx);
        self.open_marker_related(related, window, cx);
    }

    /// The opener service on a marker code's target: web links in the browser, other resources in an editor.
    pub(super) fn open_marker_code(&mut self, target: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let part = |key: &str| target[key].as_str().unwrap_or_default().to_string();
        match part("scheme").as_str() {
            "http" | "https" => {
                let query = Some(part("query")).filter(|query| !query.is_empty()).map(|query| format!("?{query}")).unwrap_or_default();
                let fragment = Some(part("fragment")).filter(|fragment| !fragment.is_empty()).map(|fragment| format!("#{fragment}")).unwrap_or_default();
                cx.open_url(&format!("{}://{}{}{query}{fragment}", part("scheme"), part("authority"), part("path")));
            }
            _ => {
                self.execute_command("vscode.open", vec![target.clone()], window, cx);
            }
        }
    }

    /// A related information's resource opened pinned with the cursor at its start.
    pub(super) fn open_marker_related(&mut self, related: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let Ok((scheme, path)) = super::host_requests::uri_parts(&related["resource"]) else { return };
        if scheme != "file" {
            return;
        }
        self.open_file(path, true, window, cx);
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active_mut() else { return };
        let line = related["startLineNumber"].as_u64().unwrap_or(1) as usize;
        let column = related["startColumn"].as_u64().unwrap_or(1) as usize;
        let position = validate(&editor.document().lines, line, column);
        editor.set_selections(vec![Selection::caret(position)]);
        editor.reveal_range(position, position, VerticalReveal::CenterIfOutsideViewport, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "code.jump", reveal: Reveal::Nothing }, cx);
        self.editor_scrolled(cx);
    }

    /// An action of the peek view's action bar: a 16px codicon in a 22px box with the toolbar hover.
    pub(super) fn peek_action(&self, icon: &str, title: &'static str, command: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = self.color("toolbar.hoverBackground");
        self.icon(icon, 22., 16., self.foreground_or("icon.foreground"))
            .id(command)
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |action| action.bg(hover))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                workbench.execute_command(command, Vec::new(), window, cx);
            }))
            .child(self.action_hover(title, command, HoverOptions::mouse()))
    }
}

fn lines_len(editor: &OpenEditor) -> usize {
    editor.document().lines.len()
}

/// `MessageWidget._lines`: the message lines, and with related information a spacer line and one per item.
fn message_lines(marker: &Marker) -> usize {
    let related = marker.related_information.as_array().map_or(0, Vec::len);
    marker.message.split('\n').count() + if related > 0 { 1 + related } else { 0 }
}

fn marker_detail(index: usize, total: usize) -> String {
    let (index, total_text) = (index.to_string(), total.to_string());
    if total > 1 {
        crate::nls::localize_args("vs/editor/contrib/gotoError/browser/gotoErrorWidget#problems", "{0} of {1} problems", &[&index, &total_text])
    } else {
        crate::nls::localize_args("vs/editor/contrib/gotoError/browser/gotoErrorWidget#change", "{0} of {1} problem", &[&index, &total_text])
    }
}

/// `MessageWidget.getAriaLabel`: the marker's line, then its severity, message and start.
fn marker_aria_label(marker: &Marker, lines: &[String]) -> String {
    let severity = match marker.severity {
        8 => crate::nls::localize_key(Some("vs/editor/contrib/gotoError/browser/gotoErrorWidget#Error"), "Error"),
        4 => crate::nls::localize_key(Some("vs/editor/contrib/gotoError/browser/gotoErrorWidget#Warning"), "Warning"),
        2 => crate::nls::localize_key(Some("vs/editor/contrib/gotoError/browser/gotoErrorWidget#Info"), "Info"),
        1 => crate::nls::localize_key(Some("vs/editor/contrib/gotoError/browser/gotoErrorWidget#Hint"), "Hint"),
        _ => "".into(),
    };
    let label = crate::nls::localize_args("vs/editor/contrib/gotoError/browser/gotoErrorWidget#marker aria", "{0}: {1} at {2}. ", &[&severity, &marker.message, &format!("{}:{}", marker.start_line, marker.start_column)]);
    match marker.start_line.checked_sub(1).and_then(|line| lines.get(line)) {
        Some(line) => format!("{line}, {label}"),
        None => label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service(markers: &[(&str, u8, [usize; 4])]) -> MarkerService {
        let mut service = MarkerService::default();
        let mut by_resource: Vec<(String, Vec<Value>)> = Vec::new();
        for (resource, severity, [start_line, start_column, end_line, end_column]) in markers {
            let data = json!({ "severity": severity, "message": "m", "startLineNumber": start_line, "startColumn": start_column, "endLineNumber": end_line, "endColumn": end_column });
            match by_resource.iter_mut().find(|(uri, _)| uri == resource) {
                Some((_, list)) => list.push(data),
                None => by_resource.push((resource.to_string(), vec![data])),
            }
        }
        for (resource, data) in by_resource {
            service.change_one("owner", &resource, &data, false);
        }
        service
    }

    fn document() -> TextDocument {
        let text = vec!["let value = 1;"; 20].join("\n");
        TextDocument::untitled(std::path::Path::new("Untitled-1"), &text, Some("plaintext"), &Languages::new(&[]), &crate::default_settings().lock().unwrap())
    }

    #[test]
    fn localized_problem_counts_preserve_diagnostic_text() {
        let _pack = crate::nls::test_pack::set(json!({"vs/editor/contrib/gotoError/browser/gotoErrorWidget": {
            "change": "{0} z {1} problemu", "problems": "Z {1} problemów wybrano {0}",
            "Error": "Błąd", "marker aria": "{2} {0}: {1}"
        }}));
        assert_eq!(marker_detail(1, 1), "1 z 1 problemu");
        assert_eq!(marker_detail(1, 3), "Z 3 problemów wybrano 1");
        let marker = Marker::new("owner", "file:///a", &json!({"severity": ERROR, "message": "Error", "startLineNumber": 1, "startColumn": 2, "endLineNumber": 1, "endColumn": 3})).unwrap();
        assert_eq!(marker_aria_label(&marker, &[]), "1:2 Błąd: Error");
    }

    #[test]
    fn moves_from_the_cursor_and_wraps() {
        let service = service(&[("file:///a", ERROR, [2, 1, 2, 4]), ("file:///a", WARNING, [5, 1, 5, 4]), ("file:///a", INFO, [9, 1, 9, 4])]);
        let mut list = MarkerList::new(Some("file:///a".into()), &service, true);
        assert!(list.move_to(true, "file:///a", &document(), &Languages::new(&[]), (3, 1)));
        assert_eq!(list.selected().map(|(marker, index, total)| (marker.start_line, index, total)), Some((5, 2, 3)));
        list.move_to(true, "file:///a", &document(), &Languages::new(&[]), (3, 1));
        list.move_to(true, "file:///a", &document(), &Languages::new(&[]), (3, 1));
        assert_eq!(list.selected().map(|(marker, ..)| marker.start_line), Some(2));
        list.next = None;
        list.move_to(false, "file:///a", &document(), &Languages::new(&[]), (3, 1));
        assert_eq!(list.selected().map(|(marker, ..)| marker.start_line), Some(2));
        list.next = None;
        list.move_to(false, "file:///a", &document(), &Languages::new(&[]), (12, 1));
        assert_eq!(list.selected().map(|(marker, ..)| marker.start_line), Some(9));
    }

    #[test]
    fn sorts_by_severity_unless_by_position_and_finds_other_resources() {
        let service = service(&[("file:///a", INFO, [1, 1, 1, 4]), ("file:///a", ERROR, [5, 1, 5, 4]), ("file:///c", ERROR, [1, 1, 1, 2])]);
        let list = MarkerList::new(None, &service, false);
        assert_eq!(list.markers.iter().map(|marker| (marker.resource.as_str(), marker.start_line)).collect::<Vec<_>>(), [("file:///a", 5), ("file:///a", 1), ("file:///c", 1)]);
        let mut list = MarkerList::new(None, &service, true);
        assert_eq!(list.markers[0].start_line, 1);
        list.move_to(true, "file:///b", &document(), &Languages::new(&[]), (1, 1));
        assert_eq!(list.selected().map(|(marker, ..)| marker.resource.clone()), Some("file:///c".to_string()));
        list.next = None;
        list.move_to(false, "file:///b", &document(), &Languages::new(&[]), (1, 1));
        assert_eq!(list.selected().map(|(marker, index, _)| (marker.resource.clone(), index)), Some(("file:///a".to_string(), 2)));
        assert_eq!(list.find("file:///a", (5, 2)).map(|(_, index, _)| index), Some(2));
    }

    #[test]
    fn an_empty_marker_spans_its_word() {
        let service = service(&[("file:///a", ERROR, [1, 6, 1, 6])]);
        let mut list = MarkerList::new(Some("file:///a".into()), &service, true);
        // The cursor at the end of `value` is inside the word, so going back selects the marker itself.
        list.move_to(false, "file:///a", &document(), &Languages::new(&[]), (1, 10));
        assert_eq!(list.selected().map(|(_, index, _)| index), Some(1));
    }

    /// gotoErrorWidget.ts `MessageWidget`: a message taller than the widget gets a 6px `ScrollableElement` scrollbar;
    /// a press on its track below the slider scrolls the message.
    #[gpui::test]
    fn a_long_message_scrolls_with_its_6px_scrollbar(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "marker-scrollbar", "let value = 1;\n");
        let message = (1..=40).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n");
        workbench.update_in(cx, |workbench, window, cx| {
            let uri = crate::editor::uri_string("file", &dir.join("a.txt"));
            let marker = json!({ "severity": ERROR, "message": message, "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 4 });
            workbench.diagnostics.service.change_one("test", &uri, &[marker], false);
            drop(workbench.execute_command("editor.action.marker.next", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let bounds = workbench.read_with(cx, |workbench, _| workbench.marker_navigation.scroll.bounds());
        assert!(bounds.size.height > gpui::px(0.), "the message is laid out");
        let offset = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.marker_navigation.scroll.offset().y);
        let near_bottom = bounds.bottom() - gpui::px(20.);
        // scrollbars.css `.invisible`: the track takes presses once the pointer over the message reveals it.
        cx.simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        cx.simulate_click(gpui::point(bounds.right() - gpui::px(8.), near_bottom), gpui::Modifiers::none());
        assert_eq!(offset(cx), gpui::px(0.), "a press left of the 6px track does not scroll");
        cx.simulate_click(gpui::point(bounds.right() - gpui::px(3.), near_bottom), gpui::Modifiers::none());
        assert!(offset(cx) < gpui::px(0.), "a press on the track scrolls the message");
    }
}
