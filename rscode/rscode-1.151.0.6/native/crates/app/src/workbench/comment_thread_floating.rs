//! commentThreadFloatingWidget.ts and commentThreadConnector.ts: with `comments.thread.experimental.style` `floating`
//! an expanded thread shows in a window over the editor instead of a zone. The window is placed by
//! comment_thread_floating_layout.rs, moves with its code as the editor scrolls, is moved by dragging its title,
//! resized from its edges, put back by a double click on its title, and a line ties it to the outlined code.
//! Coordinates: x from the left of the code area (`contentLeft`), y from the editor's top or the document's top.

use gpui::{AnyElement, BoxShadow, ContentMask, Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Rgba, ScrollHandle, ScrollEvent, Window, canvas, div, point, prelude::*, px, rgba};
use serde_json::Value;

use super::Workbench;
use super::comment_node::{REACTIONS_ROW, comment_text};
use super::comment_thread_floating_layout::{
    BesideLines, ChosenSize, ConnectorDirection, ContentHeights, ContentWidths, EDGE_MARGIN, Layout, MIN_HEIGHT, Obstacle, OutlineCorner, PlacementRequest, Point, Rect, Size, SizeModel, SizeRange, Span, centered_top, clamp, connector_path,
    default_floating_widget_width, floating_widget_placement, is_in_the_way_of, placement_beside_lines, rects_intersect, reveal_scroll_top, rise_to_show_bottom, rows_outline, should_dock_floating_widgets, view_zone_offset,
    width_beside_code,
};
use super::list_scroll::ListId;
use super::comment_thread_widget::{BODY_LINE, COMMENT_CHROME, EDIT_FORM, Place, REPLY_EDITOR_FORM, ThreadWidget, additional_actions, comment_thread_label, floating_additional_actions_height};
use super::peek_view::UI_FONT;
use crate::editor::injected_text::InjectionOwner;
use crate::editor::{OpenEditor, Position, Scroll, Viewport};
use crate::menus::{MenuAction, MenuId, menu_actions};

#[cfg(test)]
mod tests;

/// `--vscode-cornerRadius-large`, the widget's corners, and `--vscode-cornerRadius-small`, the outline's.
const CORNER_RADIUS: f32 = 8.;
const OUTLINE_CORNER_RADIUS: f32 = 4.;
/// `--vscode-strokeThickness`: the frame, the outline and the connector.
const STROKE: f32 = 1.;
/// Space between the commented code and its outline.
const OUTLINE_PADDING: f32 = 2.;
/// How far the outline may reach into the gutter, so code at the first column keeps its outline.
const CONNECTOR_GUTTER_BLEED: f32 = OUTLINE_PADDING + 2.;
/// sash.ts `size` of the ResizableHTMLElement's sashes, centered on the edges.
const SASH_SIZE: f32 = 4.;
/// commentsController.ts `_floatingWidgetLayouts`, an `LRUCache` of 500.
const LAYOUT_CACHE_SIZE: usize = 500;
/// commentReply.ts: the "Reply..." button's 1px border and review.css's 6px padding each side, and the 12px margins of a
/// floating widget's `.comment-form-container`.
const REPLY_BUTTON_CHROME: f32 = 2. + 12.;
const FORM_MARGINS: f32 = 24.;
/// The reply button's form: 8px above, the 25px button, 12px below.
const REPLY_BUTTON_FORM: f32 = 8. + 25. + 12.;
/// The head's 12px title margin, the 16px title icon with its 8px margin, 4px actions padding and each 22px action
/// with its 4px margin (review.css 1.150.0).
const HEAD_CHROME: f32 = 12. + 16. + 8. + 4.;
/// review.css 1.150.0: the head's 4px padding above and below its row.
const HEAD_PADDING: f32 = 4.;
const HEAD_ACTION: f32 = 22. + 4.;
/// `.review-comment`: 12px padding each side, and the 20px avatar with its 6px margin before the text (1.150.0).
const COMMENT_CHROME_WIDTH: f32 = 12. + 12. + 20. + 6.;
/// commentNode.ts `MAX_COMMENT_BODY_HEIGHT_EM`: 20em of the 13px body.
const MAX_COMMENT_BODY_HEIGHT: f32 = 20. * 13.;
/// review.css `.comment-body.collapsed`: `max-height: 4lh`.
pub(super) const COLLAPSED_BODY_LINES: f32 = 4.;
/// review.css `.comment-body-toggle`: 4px above a line of the body's text.
const BODY_TOGGLE: f32 = 4. + BODY_LINE;

/// One floating widget: the `ReviewFloatingWidget` state that lives while its thread is expanded.
pub(super) struct Floating {
    layout: Option<Layout>,
    size: SizeModel,
    /// `_resizable.size`.
    width: f32,
    height: f32,
    /// The left as last rendered (`_renderedLeft`) and the document top.
    left: f32,
    top: f32,
    comments_height: f32,
    /// Placement still to do: Some(true) where the user last put it, Some(false) placed automatically (double click).
    pending_placement: Option<bool>,
    /// A reveal still to do: Some(true) places a widget for code in view within the view (a new comment's).
    pending_reveal: Option<bool>,
    comments_scroll: ScrollHandle,
    /// `_isDocked`: below its code in a view zone of the editor, as wide as the code area, instead of over the code.
    docked: bool,
    /// `FloatingWidgetDockZone`: the view zone a docked widget sits in.
    dock_zone: Option<u32>,
    /// `_initialDockedHeight`: the docked height the user last chose for any widget, when this one docked.
    initial_docked_height: Option<f32>,
    /// Which comments are long at the widget's width, and get the toggle that collapses them.
    pub(super) long_bodies: Vec<bool>,
}

impl Floating {
    pub(super) fn new(reveal: bool) -> Floating {
        Floating {
            layout: None,
            size: SizeModel::default(),
            width: 0.,
            height: 0.,
            left: 0.,
            top: 0.,
            comments_height: 0.,
            pending_placement: Some(true),
            pending_reveal: reveal.then_some(true),
            comments_scroll: ScrollHandle::new(),
            docked: false,
            dock_zone: None,
            initial_docked_height: None,
            long_bodies: Vec::new(),
        }
    }

    /// The view zone a docked widget sits in, which goes with the widget.
    pub(super) fn dock_zone(&self) -> Option<u32> {
        self.dock_zone
    }
}

/// `AUTOMATIC_DOCKED_LAYOUT`: a docked widget that hasn't floated yet; it's placed among the others once it floats.
const AUTOMATIC_DOCKED_LAYOUT: Layout = Layout { offset_top: None, left: 0., width: 0., height: None, docked_height: None, is_chosen_by_user: false };

/// Where a widget is placed and the size it's placed at (`ISizedFloatingWidgetPlacement`).
#[derive(Clone, Copy)]
struct Placed {
    top: f32,
    left: f32,
    centered: bool,
    width: f32,
    height: f32,
}

/// The floating widgets' shared state: the layouts the controller keeps per thread, the widget in front, the gesture.
#[derive(Default)]
pub(super) struct FloatingWidgets {
    layouts: Vec<(String, Layout)>,
    /// `CommentController._floatingWidgetChosenSize`: kept for the window's session.
    chosen_size: ChosenSize,
    front: Option<WidgetKey>,
    gesture: Option<Gesture>,
    /// A dock zone changed after the hosts' line tops were measured: the frame is drawn again.
    pub(super) dock_zones_changed: bool,
    /// The long comments the user collapsed (`_isBodyCollapsed`), by controller, thread and `uniqueIdInThread`.
    pub(super) collapsed_bodies: std::collections::HashSet<(u64, u64, u64)>,
}

type WidgetKey = (u64, u64, u32);

/// A title drag or an edge resize in progress, in window pixels.
struct Gesture {
    key: WidgetKey,
    start: (f32, f32),
    kind: GestureKind,
}

enum GestureKind {
    Drag { layout: Layout, top: f32, left: f32, head_height: f32 },
    Resize(ResizeSession),
}

/// `IResizeSession`; `edges` is the sash that was grabbed: north, east, south, west.
struct ResizeSession {
    layout: Layout,
    top: f32,
    left: f32,
    width: f32,
    height: f32,
    width_range: SizeRange,
    edges: [bool; 4],
    /// The left or right edge moved, which chooses the width.
    horizontal: bool,
    /// The top or bottom edge moved, which chooses the height.
    vertical: bool,
}

/// What the thread's content needs, measured once per frame: its widths and the parts of its height.
struct Content {
    widths: ContentWidths,
    fixed: f32,
    comments: Vec<CommentSize>,
    is_editing: bool,
    is_new: bool,
}

/// A comment's `uniqueIdInThread`, its height without its body, the widths of its body's lines, and whether the user
/// collapsed it.
struct CommentSize {
    id: u64,
    chrome: f32,
    lines: Vec<f32>,
    collapsed: bool,
}

/// `_getConnectorAnchor`: where the connector meets the widget, in the viewport. Docked, or above or below the code,
/// it enters the nearer top or bottom edge just inside the rounded corner; beside the code, the nearer side edge level
/// with the middle of the head.
fn connector_anchor(code_lines: &[Rect], floating: &Floating, top: f32, head_middle: f32) -> (Point, ConnectorDirection) {
    let (left, width, height) = (floating.left, floating.width, floating.height);
    if floating.docked {
        let last_left = code_lines.last().map_or(left, |line| line.left);
        let x = clamp(last_left + CORNER_RADIUS, left + CORNER_RADIUS, left + width - CORNER_RADIUS);
        return (Point { x, y: top }, ConnectorDirection::Vertical);
    }
    if let (Some(first), Some(last)) = (code_lines.first(), code_lines.last()) {
        let code_left = code_lines.iter().map(|line| line.left).fold(f32::INFINITY, f32::min);
        let code_right = code_lines.iter().map(|line| line.left + line.width).fold(f32::NEG_INFINITY, f32::max);
        let code_bottom = last.top + last.height;
        let beside_code = left >= code_right || left + width <= code_left;
        if !beside_code && (top >= code_bottom || top + height <= first.top) {
            let y = if top >= code_bottom { top } else { top + height };
            return (Point { x: left + CORNER_RADIUS, y }, ConnectorDirection::Vertical);
        }
        if left + width <= code_left {
            return (Point { x: left + width, y: top + head_middle }, ConnectorDirection::Horizontal);
        }
    }
    (Point { x: left, y: top + head_middle }, ConnectorDirection::Horizontal)
}

/// Adds an outline's or a connector's corners to a path: a line to each, around the rounded ones.
fn trace_corners(path: &mut PathBuilder, corners: &[OutlineCorner], at: impl Fn(Point) -> gpui::Point<gpui::Pixels>) {
    for (i, corner) in corners.iter().enumerate() {
        let (start, end) = match *corner {
            OutlineCorner::Sharp(p) => (p, None),
            OutlineCorner::Rounded { start, corner, end } => (start, Some((corner, end))),
        };
        if i == 0 { path.move_to(at(start)) } else { path.line_to(at(start)) }
        if let Some((corner, end)) = end {
            path.curve_to(at(end), at(corner));
        }
    }
}

/// The head: its row, a line and a fifth of the editor's, between its padding.
fn floating_head_height(line_height: f32) -> f32 {
    (line_height * 1.2).ceil() + 2. * HEAD_PADDING
}

impl CommentSize {
    /// The body in full at a text width, and whether it's long: taller than a body that scrolls within its own
    /// height (commentNode.ts `MAX_COMMENT_BODY_HEIGHT_EM`), so it gets the toggle that collapses it.
    fn body(&self, text_width: f32) -> (f32, bool) {
        let rows: f32 = self.lines.iter().map(|line| (line / text_width).ceil().max(1.)).sum();
        let height = rows * BODY_LINE;
        (height, height > MAX_COMMENT_BODY_HEIGHT)
    }
}

impl Content {
    /// `measureHeights` at a widget width: body lines wrap at the comment's text width; a long body has its toggle
    /// below it, and shows its first lines while collapsed.
    fn heights(&self, width: f32) -> ContentHeights {
        let text_width = Self::text_width(width);
        let mut comments = 0.;
        for comment in &self.comments {
            let (body, long) = comment.body(text_width);
            comments += comment.chrome + match (long, comment.collapsed) {
                (false, _) => body,
                (true, false) => body + BODY_TOGGLE,
                (true, true) => COLLAPSED_BODY_LINES * BODY_LINE + BODY_TOGGLE,
            };
        }
        ContentHeights { fixed: self.fixed, comments }
    }

    /// Which comments are long at a widget width.
    fn long_bodies(&self, width: f32) -> Vec<bool> {
        self.comments.iter().map(|comment| comment.body(Self::text_width(width)).1).collect()
    }

    fn text_width(width: f32) -> f32 {
        (width - 2. * STROKE - COMMENT_CHROME_WIDTH).max(1.)
    }
}

/// The code area an editor's floating widgets show over, measured before its widgets are borrowed: the editor's own
/// view, or the one a diff view draws by hand.
pub(super) struct FloatingHost {
    pub(super) model_id: u32,
    /// `width` from the code area's left (`contentLeft`) to the editor's right edge.
    pub(super) viewport: Viewport,
    pub(super) scroll: Scroll,
    pub(super) scrollable_height: f32,
    /// Where the view draws each model line, None for a hidden one; None when the editor lays itself out.
    pub(super) tops: Option<Vec<Option<f32>>>,
    /// `FloatingWidgetRoom.getViewport` of an editor as tall as its content (multi diff): the part of its document
    /// the list shows; None for an editor that scrolls itself.
    pub(super) room: Option<Span>,
}

impl FloatingHost {
    pub(super) fn of(editor: &OpenEditor, viewport: Viewport) -> FloatingHost {
        FloatingHost { model_id: editor.model_id, viewport, scroll: editor.scroll, scrollable_height: editor.scroll_height(viewport).max(viewport.height), tops: None, room: None }
    }

    fn frame(&self) -> EditorFrame {
        let view = self.room.unwrap_or(Span { top: self.scroll.top, bottom: self.scroll.top + self.viewport.height });
        EditorFrame { right: self.viewport.width - self.viewport.vertical_scrollbar_width, viewport: self.viewport, scroll_top: self.scroll.top, scrollable_height: self.scrollable_height, view }
    }
}

/// `CommentedCodeGeometry`: where the commented code shows in an editor, its lines' text measured from their columns.
struct CodeGeometry<'a> {
    editor: &'a OpenEditor,
    host: &'a FloatingHost,
    range: Option<&'a Value>,
}

/// The commented lines, 0-based: a range ending at a further line's start doesn't cover that line.
struct CodeLines {
    start: usize,
    end: usize,
    start_column: usize,
    end_column: usize,
    empty: bool,
}

impl CodeGeometry<'_> {
    fn lines(&self) -> Option<CodeLines> {
        let range = self.range?;
        let last = self.editor.document().lines.len().saturating_sub(1);
        let number = |key: &str| (range[key].as_u64().unwrap_or(1) as usize).max(1) - 1;
        let (start, end) = (number("startLineNumber").min(last), number("endLineNumber").min(last));
        let (start_column, end_column) = (number("startColumn"), number("endColumn"));
        let empty = start == end && start_column == end_column;
        let end_line = if end > start && end_column == 0 { end - 1 } else { end };
        Some(CodeLines { start, end: end_line, start_column, end_column, empty })
    }

    /// A hidden line's top is the one of the line shown before it, or after it at the document's start.
    fn line_top(&self, line: usize) -> f32 {
        let Some(tops) = &self.host.tops else { return self.editor.line_top(self.editor.view_line(line), self.host.viewport) };
        tops[..=line].iter().rev().chain(&tops[line..]).find_map(|top| *top).unwrap_or_default()
    }

    /// `getBottomForLineNumber`: the line's top and all its wrapped rows.
    fn line_bottom(&self, line: usize) -> f32 {
        if self.host.tops.is_some() {
            return self.line_top(line) + self.host.viewport.line_height;
        }
        let first = self.editor.view_line(line);
        let next = if line + 1 < self.editor.document().lines.len() { self.editor.view_line(line + 1) } else { self.editor.view_line_count() };
        self.line_top(line) + next.saturating_sub(first).max(1) as f32 * self.host.viewport.line_height
    }

    fn is_hidden(&self, line: usize) -> bool {
        if let Some(tops) = &self.host.tops {
            return tops[line].is_none();
        }
        self.editor.model_line(self.editor.view_line(line)) != line
    }

    /// `getVerticalBounds`; file comments sit at the document's top.
    fn vertical_bounds(&self) -> Span {
        match self.lines() {
            Some(lines) => Span { top: self.line_top(lines.start), bottom: self.line_bottom(lines.end) },
            None => Span { top: 0., bottom: 0. },
        }
    }

    /// `getOffsetForColumn`: past the injected text before the column (inlay hints, color boxes); `usize::MAX` is the
    /// line's end with the injections after its last char.
    fn offset(&self, line: usize, column: usize) -> f32 {
        let layout = self.editor.line_layout(line);
        let x = if column == usize::MAX { layout.width() } else { layout.x(column) };
        x * self.host.viewport.char_width
    }

    /// `getLineRects`: the commented lines in view, in editor coordinates, top to bottom without gaps; code running out
    /// of view reaches past the editor's edge. With none in view, the code's estimated area as one line.
    fn line_rects(&self) -> Option<Vec<Rect>> {
        let code = self.lines()?;
        let (scroll, viewport) = (self.host.scroll, self.host.viewport);
        let min_width = viewport.char_width;
        let view_bottom = scroll.top + viewport.height;
        let mut lines = Vec::new();
        let (mut above, mut below) = (false, false);
        for line in code.start..=code.end {
            let (top, bottom) = (self.line_top(line), self.line_bottom(line));
            if self.is_hidden(line) {
                continue;
            }
            if bottom <= scroll.top {
                above = true;
                continue;
            }
            if top >= view_bottom {
                below = true;
                continue;
            }
            // An empty range comments on its whole line.
            let start_column = if !code.empty && line == code.start { code.start_column } else { 0 };
            let end_column = if !code.empty && line == code.end { code.end_column } else { usize::MAX };
            let start = self.offset(line, start_column);
            let mut end = self.offset(line, end_column);
            if bottom - top > viewport.line_height {
                // The line wraps, so its text reaches the viewport's right.
                end = end.max(viewport.width - viewport.vertical_scrollbar_width);
            }
            lines.push(Rect { top: top - scroll.top, left: start - scroll.left, width: (end - start).max(min_width), height: bottom - top });
        }
        if lines.is_empty() {
            let vertical = self.vertical_bounds();
            let width = self.offset(code.start, usize::MAX).max(min_width);
            return Some(vec![Rect { top: vertical.top - scroll.top, left: -scroll.left, width, height: vertical.bottom - vertical.top }]);
        }
        // Close the gaps that view zones leave between lines.
        for i in 0..lines.len() - 1 {
            lines[i].height = lines[i + 1].top - lines[i].top;
        }
        let first = lines[0];
        if first.top > -EDGE_MARGIN && above {
            lines[0] = Rect { top: -EDGE_MARGIN, height: first.top + first.height + EDGE_MARGIN, ..first };
        }
        let last_index = lines.len() - 1;
        let last = lines[last_index];
        let viewport_bottom = viewport.height + EDGE_MARGIN;
        if last.top + last.height < viewport_bottom && below {
            lines[last_index].height = viewport_bottom - last.top;
        }
        Some(lines)
    }

    /// `getBoundingRect` in editor coordinates.
    fn bounding_rect(&self) -> Option<Rect> {
        let lines = self.line_rects()?;
        let vertical = self.vertical_bounds();
        let left = lines.iter().map(|line| line.left).fold(f32::INFINITY, f32::min);
        let right = lines.iter().map(|line| line.left + line.width).fold(f32::NEG_INFINITY, f32::max);
        Some(Rect { top: vertical.top - self.host.scroll.top, left, width: right - left, height: vertical.bottom - vertical.top })
    }

    /// `estimateLineRects`: where the view lines between two document offsets end, from their columns; a wrapped row
    /// reaches the code area's right.
    fn estimate_line_rects(&self, top: f32, bottom: f32) -> Vec<Rect> {
        let viewport = self.host.viewport;
        let left = -self.host.scroll.left;
        let mut lines = Vec::new();
        if let Some(tops) = &self.host.tops {
            for (line, line_top) in tops.iter().enumerate() {
                let Some(line_top) = *line_top else { continue };
                if line_top + viewport.line_height <= top.max(0.) {
                    continue;
                }
                if line_top >= bottom {
                    break;
                }
                lines.push(Rect { top: line_top, left, width: self.estimated_columns(line) * viewport.char_width, height: viewport.line_height });
            }
            return lines;
        }
        let count = self.editor.view_line_count();
        let mut view_line = self.editor.view_line_at(top.max(0.), viewport);
        while view_line < count {
            let line_top = self.editor.line_top(view_line, viewport);
            if line_top >= bottom {
                break;
            }
            let model_line = self.editor.model_line(view_line);
            let wrapped = self.line_bottom(model_line) - self.line_top(model_line) > viewport.line_height;
            let width = if wrapped { viewport.width } else { self.estimated_columns(model_line) * viewport.char_width };
            lines.push(Rect { top: line_top, left, width, height: viewport.line_height });
            view_line += 1;
        }
        lines
    }

    /// `visibleColumnFromColumn` of the view line's content, which holds injected text as chars: a color box's
    /// injection is one no-break space (colorDetector.ts); the others are taken as wide as they draw.
    fn estimated_columns(&self, line: usize) -> f32 {
        let count = self.editor.document().lines[line].chars().count();
        let injected: f32 = self.editor.injected_text_on(line).iter().map(|injection| if injection.owner == InjectionOwner::Color { 1. } else { injection.columns }).sum();
        self.editor.column_x_of(line, count) + injected
    }
}

/// The editor's measures a placement pass needs, in content coordinates.
#[derive(Clone, Copy)]
struct EditorFrame {
    /// `_getHorizontalBounds().right`; the left is 0.
    right: f32,
    viewport: Viewport,
    scroll_top: f32,
    scrollable_height: f32,
    /// `_getViewport`: the part of the document in view.
    view: Span,
}

impl EditorFrame {
    /// `_measureEditorSize`.
    fn editor_size(&self) -> Size {
        Size { width: self.right.max(0.), height: self.view.bottom - self.view.top }
    }
}

/// A floating widget with what a placement pass knows of its thread.
struct Item<'a> {
    key: WidgetKey,
    floating: &'a mut Floating,
    geometry: CodeGeometry<'a>,
    content: Content,
}

impl Item<'_> {
    fn code_span(&self) -> Span {
        self.geometry.vertical_bounds()
    }

    /// `_getDocumentTop`: where the layout puts the widget, or below its code in its view zone when docked.
    fn document_top(&self, layout: &Layout, height: f32, frame: EditorFrame) -> f32 {
        if self.floating.docked {
            return self.dock_zone_top().unwrap_or(self.code_span().bottom) + EDGE_MARGIN;
        }
        self.floating.size.top(layout.offset_top, self.code_span(), height, frame.scrollable_height)
    }

    /// `FloatingWidgetDockZone.getTop`: the bottom of the line the zone is after, below the zones before it there.
    fn dock_zone_top(&self) -> Option<f32> {
        let editor = self.geometry.editor;
        let zones: Vec<(u32, usize, f32)> = editor.view_zones.iter().zip(editor.view_zones_after_lines()).map(|(zone, (after_line, height))| (zone.id, after_line, height)).collect();
        let (after_line, offset) = view_zone_offset(&zones, self.floating.dock_zone?)?;
        let line_end = if after_line == 0 { 0. } else { self.geometry.line_bottom(after_line - 1) };
        Some(line_end + offset)
    }

    /// `_shouldDock`: an editor without a size leaves the widget as it is.
    fn should_dock(&self, frame: EditorFrame) -> bool {
        if frame.right <= 0. {
            return self.floating.docked;
        }
        should_dock_floating_widgets(frame.right, frame.viewport.char_width)
    }

    /// `_setDockedState`.
    fn set_docked(&mut self, docked: bool, chosen_size: ChosenSize) {
        self.floating.docked = docked;
        if docked {
            self.floating.initial_docked_height = chosen_size.docked_height;
        }
    }

    /// `_getChosenHeight`: docked, the docked height the user chose for it or last for any widget.
    fn chosen_height(&self, layout: &Layout) -> Option<f32> {
        if self.floating.docked { layout.docked_height.or(self.floating.initial_docked_height) } else { layout.height }
    }

    /// The view zone a docked widget needs: after its code's last line, with room for the connector above and a margin
    /// below; None for a floating widget.
    fn wanted_dock_zone(&self) -> Option<(Option<Position>, f32)> {
        if !self.floating.docked || self.floating.layout.is_none() {
            return None;
        }
        let anchor = self.geometry.lines().map(|lines| Position::new(lines.end, 0));
        Some((anchor, self.floating.height.ceil() + 2. * EDGE_MARGIN))
    }

    /// `getDocumentRect`: None too while docked, below the code rather than over it.
    fn rect(&self, frame: EditorFrame) -> Option<Obstacle> {
        if self.floating.docked {
            return None;
        }
        let layout = self.floating.layout.as_ref()?;
        let (width, height) = (self.floating.width, self.floating.height);
        let rect = Rect { top: self.document_top(layout, height, frame), left: self.floating.left, width, height };
        Some(Obstacle { rect, code_top: self.code_span().top })
    }

    fn is_chosen_by_user(&self) -> bool {
        self.floating.layout.is_some_and(|layout| layout.is_chosen_by_user)
    }

    /// `_setWidth`: the content is laid out for the width at render.
    fn set_width(&mut self, width: f32, range: SizeRange) -> f32 {
        self.floating.width = clamp(width, range.min, range.max);
        self.floating.width
    }

    fn set_height(&mut self, height: f32, content: ContentHeights) -> f32 {
        let range = self.floating.size.height_range(content);
        self.floating.height = clamp(height, range.min, range.max);
        self.floating.comments_height = self.floating.size.comments_height(content, self.floating.height);
        self.floating.height
    }

    /// `_layOutAtWidth`: the size at `width` and the height the user chose, or the content's.
    fn lay_out_at_width(&mut self, width: f32, range: SizeRange, chosen_height: Option<f32>) -> Size {
        let width = self.set_width(width, range);
        Size { width, height: self.floating.size.height(self.content.heights(width), chosen_height) }
    }

    /// `_applySize`: a docked widget spans the code area. Returns how far a grown docked widget must scroll the editor
    /// to show its bottom.
    fn apply_size(&mut self, frame: EditorFrame) -> f32 {
        let Some(layout) = self.floating.layout else { return 0. };
        let range = self.floating.size.width_range(self.content.widths);
        let width = self.set_width(if self.floating.docked { frame.right - 2. * EDGE_MARGIN } else { layout.width }, range);
        let heights = self.content.heights(width);
        if self.floating.size.is_growing(heights) {
            self.floating.size.fit_editor_height(frame.editor_size().height);
        }
        let previous = self.floating.size.growth();
        let growth_changed = self.floating.size.update_growth(heights);
        let height = self.set_height(self.floating.size.height(heights, self.chosen_height(&layout)), heights);
        let grew = self.floating.size.growth() > previous;
        // A docked widget grows down, moving the code below it down. A floating one moves up instead.
        if growth_changed && !self.floating.docked {
            let code = self.code_span();
            self.floating.size.update_upward_shift(layout.offset_top, code, height, frame.view.top, frame.view.bottom - frame.view.top);
        }
        if !(grew && self.floating.docked) {
            return 0.;
        }
        let viewport_height = frame.view.bottom - frame.view.top;
        let top = self.document_top(&layout, height, frame) - frame.view.top;
        if top < viewport_height { rise_to_show_bottom(top, height, viewport_height) } else { 0. }
    }

    /// `_render` without drawing: where the widget is now.
    fn update_position(&mut self, frame: EditorFrame) {
        let Some(layout) = self.floating.layout else { return };
        let width = self.floating.width;
        let left = if self.floating.docked { EDGE_MARGIN } else { layout.left };
        self.floating.left = clamp(left, 0., (frame.right - width).max(0.));
        self.floating.top = self.document_top(&layout, self.floating.height, frame);
    }

    /// `_computeDefaultLayout`, no lower than `max_bottom` when given; `None` when the widget can't stay above it
    /// without covering its code.
    /// Once the user resized a widget, this one starts out at that size (`chosen`).
    fn default_layout(&mut self, obstacles: Vec<Obstacle>, frame: EditorFrame, max_bottom: Option<f32>, chosen: ChosenSize) -> Option<Layout> {
        self.floating.size.reset_growth();
        self.floating.size.capture_editor_size(frame.editor_size());
        let widths = self.content.widths;
        let width_range = self.floating.size.width_range(widths);
        let preferred_width = default_floating_widget_width(frame.viewport.width, frame.right - 2. * EDGE_MARGIN, self.content.is_new, chosen.width);
        let default_width = self.floating.size.default_width(widths, preferred_width, self.content.is_editing);
        // A width the user chose is kept where the widget is placed, rather than fit to the room or content there.
        let width_chosen = chosen.width.is_some();

        let code = self.geometry.bounding_rect().map(|code| Rect { top: code.top + frame.scroll_top, ..code });
        let area = PlacementRequest { min_left: EDGE_MARGIN, max_right: frame.right, width: 0., height: 0., code, obstacles, scrollable_height: max_bottom.unwrap_or(frame.scrollable_height), beside_code: false, lines_right: None };
        let mut default_size = None;
        // A new comment goes right after its code when it can, close to where it's written.
        let mut placement = match code {
            Some(code) if self.content.is_new => {
                let size = *default_size.get_or_insert_with(|| self.lay_out_at_width(default_width, width_range, chosen.height));
                let min_width = if width_chosen { default_width } else { width_range.min };
                self.place_beside_code(&PlacementRequest { width: size.width, height: size.height, ..area.clone() }, code, min_width, width_range, chosen.height)
            }
            _ => None,
        };
        if let (None, Some(code)) = (placement, code) {
            let natural_width = if width_chosen { default_width } else { widths.natural };
            placement = self.place_beside_lines(&area, code, default_width, &mut default_size, natural_width, width_range, chosen.height);
        }
        let placement = placement.unwrap_or_else(|| {
            let size = *default_size.get_or_insert_with(|| self.lay_out_at_width(default_width, width_range, chosen.height));
            let placed = floating_widget_placement(&PlacementRequest { width: size.width, height: size.height, ..area.clone() });
            Placed { top: placed.top, left: placed.left, centered: placed.centered, width: size.width, height: size.height }
        });
        if let (Some(_), Some(code)) = (max_bottom, code) {
            if rects_intersect(Rect { top: placement.top, left: placement.left, width: placement.width, height: placement.height }, code) {
                return None;
            }
        }
        let offset_top = (!placement.centered).then(|| placement.top - self.code_span().top);
        let docked_height = self.floating.layout.and_then(|layout| layout.docked_height);
        Some(Layout { offset_top, left: placement.left, width: placement.width, height: chosen.height, docked_height, is_chosen_by_user: false })
    }

    /// `_placeBesideCode`: a new comment right after its code, level with it, when there is room; `None` too when
    /// other widgets or the end of the area move it off its code's top.
    fn place_beside_code(&mut self, request: &PlacementRequest, code: Rect, min_width: f32, width_range: SizeRange, chosen_height: Option<f32>) -> Option<Placed> {
        let obstacles: Vec<Rect> = request.obstacles.iter().map(|obstacle| obstacle.rect).collect();
        let width = width_beside_code(code, request.height, request.width, min_width, request.max_right, &obstacles)?;
        let size = self.lay_out_at_width(width, width_range, chosen_height);
        let placed = floating_widget_placement(&PlacementRequest { width: size.width, height: size.height, beside_code: true, ..request.clone() });
        (placed.top == code.top).then_some(Placed { top: placed.top, left: placed.left, centered: placed.centered, width: size.width, height: size.height })
    }

    /// `_placeBesideLines`: a comment right after the lines next to its code, as wide as its content fills, when there
    /// is room; laid out once unless its height decides its width. Moved by other widgets next to lines that leave it
    /// less room, it's placed right after those instead, once.
    fn place_beside_lines(&mut self, area: &PlacementRequest, code: Rect, default_width: f32, default_size: &mut Option<Size>, natural_width: f32, width_range: SizeRange, chosen_height: Option<f32>) -> Option<Placed> {
        let max_height = self.floating.size.max_height(chosen_height);
        let centered = |height: f32| centered_top(code.top, code.top + code.height, height);
        let nearby_lines = self.geometry.estimate_line_rects(centered(max_height), centered(max_height) + max_height);
        let placement = |lines: &[Rect], top: f32, height: f32| placement_beside_lines(lines, top, top + height, code.left + code.width, area.max_right, default_width, natural_width);
        let centered_placement = |height: f32| placement(&nearby_lines, centered(height), height);

        let shortest = centered_placement(MIN_HEIGHT)?;
        let tallest = centered_placement(max_height);
        let fits_tallest = |tallest: BesideLines| {
            let request = PlacementRequest { width: tallest.width, height: max_height, lines_right: Some(tallest.lines_right), ..area.clone() };
            tallest.lines_right == shortest.lines_right && tallest.width == shortest.width && floating_widget_placement(&request).centered
        };
        let (beside, size) = match tallest.filter(|&tallest| fits_tallest(tallest)) {
            Some(tallest) => (Some(tallest), Some(self.lay_out_at_width(tallest.width, width_range, chosen_height))),
            None => {
                let measured = *default_size.get_or_insert_with(|| self.lay_out_at_width(default_width, width_range, chosen_height));
                let beside = (measured.height <= max_height).then(|| centered_placement(measured.height)).flatten();
                let size = beside.map(|beside| if beside.width == measured.width { measured } else { self.lay_out_at_width(beside.width, width_range, chosen_height) });
                (beside, size)
            }
        };
        // A widget whose title, reply and actions alone are taller than it sizes itself to is next to unchecked lines.
        let (beside, size) = (beside?, size?);
        if size.height > max_height {
            return None;
        }
        let mut lines_right = beside.lines_right;
        // Placed again only once, so the widgets that move it can't keep moving it.
        for _ in 0..2 {
            let placed = floating_widget_placement(&PlacementRequest { width: size.width, height: size.height, lines_right: Some(lines_right), ..area.clone() });
            let found = Placed { top: placed.top, left: placed.left, centered: placed.centered, width: size.width, height: size.height };
            if placed.centered {
                return Some(found);
            }
            // Moved away from its code, next to other lines.
            let lines = self.geometry.estimate_line_rects(placed.top, placed.top + size.height);
            let moved = placement(&lines, placed.top, size.height)?;
            if moved.width < size.width {
                return None;
            }
            if moved.lines_right <= lines_right {
                return Some(found);
            }
            lines_right = moved.lines_right;
        }
        None
    }
}

/// `_placeAutomatically` for `items[index]`, around the widgets the user put somewhere or for code not after its own.
/// False when it can't stay above `max_bottom` without covering its code: it stays where it was.
fn place_automatically(items: &mut [Item], index: usize, frame: EditorFrame, layouts: &mut Vec<(String, Layout)>, chosen_size: ChosenSize, resource: &str, max_bottom: Option<f32>) -> bool {
    let code_top = items[index].code_span().top;
    let mut obstacles = Vec::new();
    for (other, item) in items.iter().enumerate() {
        if other == index {
            continue;
        }
        if let Some(rect) = item.rect(frame).filter(|rect| item.is_chosen_by_user() || rect.code_top <= code_top) {
            obstacles.push(rect);
        }
    }
    let item = &mut items[index];
    let Some(layout) = item.default_layout(obstacles, frame, max_bottom, chosen_size) else {
        // Measuring laid it out at other sizes than its layout's.
        item.apply_size(frame);
        return false;
    };
    item.floating.layout = Some(layout);
    store_layout(layouts, layout_key(resource, item.key), layout);
    item.apply_size(frame);
    item.update_position(frame);
    true
}

/// `_placeAmongOtherWidgets`: places the widget, then again the automatically placed widgets it is now in the way of,
/// in the order of their code, so the widgets stay in that order. Only the widget itself stays above `max_bottom`; one
/// that can't without covering its code stays where it is, and so do the others.
fn place_among_other_widgets(items: &mut [Item], index: usize, chosen: Option<Layout>, frame: EditorFrame, layouts: &mut Vec<(String, Layout)>, chosen_size: ChosenSize, resource: &str, max_bottom: Option<f32>) {
    match chosen {
        Some(layout) => {
            items[index].floating.layout = Some(layout);
            items[index].apply_size(frame);
            items[index].update_position(frame);
        }
        None => {
            if !place_automatically(items, index, frame, layouts, chosen_size, resource, max_bottom) {
                return;
            }
        }
    }
    let Some(placed) = items[index].rect(frame) else { return };
    let mut to_move: Vec<(usize, Obstacle)> = Vec::new();
    for (other, item) in items.iter().enumerate() {
        if other == index || item.is_chosen_by_user() {
            continue;
        }
        if let Some(rect) = item.rect(frame).filter(|rect| chosen.is_some() || rect.code_top > placed.code_top) {
            to_move.push((other, rect));
        }
    }
    to_move.sort_by(|a, b| a.1.code_top.total_cmp(&b.1.code_top));
    let mut moved = vec![placed];
    for (other, rect) in to_move {
        if moved.iter().any(|&moved_rect| is_in_the_way_of(rect, moved_rect)) {
            place_automatically(items, other, frame, layouts, chosen_size, resource, None);
            moved.extend(items[other].rect(frame));
        }
    }
}

/// `FloatingWidgetDockZone.show` with `wanted`, else `hide`: the zone goes before the other zones after the code's last
/// line. With `whole_lines` the height is rounded up to whole lines, so a continuous resize changes the space less
/// often. Returns whether the editor's zones changed.
fn show_dock_zone(editor: &mut OpenEditor, zone_id: &mut Option<u32>, wanted: Option<(Option<Position>, f32)>, whole_lines: bool, line_height: f32) -> bool {
    let Some((anchor, height)) = wanted else {
        let Some(id) = zone_id.take() else { return false };
        editor.remove_view_zone(id);
        return true;
    };
    let height = if whole_lines { (height / line_height).ceil() * line_height } else { height };
    let after_line = |anchor: Option<Position>| anchor.map(|anchor| anchor.line);
    if let Some(zone) = zone_id.and_then(|id| editor.view_zones.iter_mut().find(|zone| zone.id == id)) {
        if after_line(zone.anchor) == after_line(anchor) && zone.height == height {
            return false;
        }
        zone.anchor = anchor;
        zone.height = height;
        return true;
    }
    *zone_id = Some(editor.add_view_zone_first(anchor, height));
    true
}

fn layout_key(resource: &str, (controller, thread, _): WidgetKey) -> String {
    format!("{resource}\n{controller}\n{thread}")
}

/// `LRUCache.set`: the newest entry last, the oldest dropped past the limit.
fn store_layout(layouts: &mut Vec<(String, Layout)>, key: String, layout: Layout) {
    layouts.retain(|(existing, _)| *existing != key);
    layouts.push((key, layout));
    if layouts.len() > LAYOUT_CACHE_SIZE {
        layouts.remove(0);
    }
}

impl Workbench {
    pub(super) fn floating_comment_threads(&self) -> bool {
        self.setting("comments.thread.experimental.style").as_str() == Some("floating")
    }

    /// `_render` and the pending `_show` placements of the floating widgets of the active editor, of a diff's side
    /// without the focus, and of a multi diff editor's file sides.
    pub(super) fn lay_out_floating_comment_widgets(&mut self, window: &Window) {
        // A focused reply's editor is the active one; the widgets stay with the pane's editor. A multi diff file side
        // is as tall as its content: its widgets are laid out in the list (`lay_out_multi_diff_floating_widgets`).
        let active = self.editors.pane_editor().filter(|active| self.editors.multi_diff_side(active.model_id).is_none()).map(|active| FloatingHost::of(active, self.pane_editor_viewport()));
        let unfocused = self.diff_unfocused_floating_host();
        for host in [active, unfocused].into_iter().flatten() {
            self.lay_out_floating_widgets_in(&host, window);
        }
        self.lay_out_multi_diff_floating_widgets(window);
    }

    /// The host's widgets in the order of their code (`_sortThreadsForDisplay`). Runs before every render: the content
    /// is measured with the window's text system. Returns how far down the widgets reach with their margin, 0 for none.
    pub(super) fn lay_out_floating_widgets_in(&mut self, host: &FloatingHost, window: &Window) -> f32 {
        let model_id = host.model_id;
        let mut contents = Vec::new();
        // Measure the text and actions once per widget. Only a reply editor can
        // change its height here, so adjust the fixed part by the height delta.
        for index in 0..self.comments.widgets.len() {
            let widget = &self.comments.widgets[index];
            if widget.model_id != model_id {
                continue;
            }
            let Place::Floating(floating) = &widget.place else { continue };
            let (controller, thread) = (widget.controller, widget.thread);
            let mut content = self.floating_content(controller, thread, window);
            if let Some(content) = content.as_mut()
                && self.comment_form(controller, thread, None).is_some()
                && self.comment_thread(controller, thread).is_some_and(|thread| thread.can_reply != false)
            {
                let heights = content.heights(floating.width.max(1.));
                let Place::Floating(floating) = &mut self.comments.widgets[index].place else { unreachable!() };
                if floating.size.is_growing(heights) {
                    floating.size.fit_editor_height(host.frame().editor_size().height);
                }
                let room = floating.size.room_below_comments(heights);
                content.fixed += self.limit_reply_growth(controller, thread, room);
            }
            contents.push(content);
        }
        if contents.is_empty() {
            return 0.;
        }
        let Some(editor) = self.editors.code_editors().find(|editor| editor.model_id == model_id) else { return 0. };
        let viewport = host.viewport;
        let frame = host.frame();
        let resource = editor.document().uri()["path"].as_str().unwrap_or_default().to_owned();
        // `_onContentSizeChanged` leaves a widget being resized alone, and a drag or resize finishes as it started.
        let resizing = self.comments.floating.gesture.as_ref().filter(|gesture| matches!(gesture.kind, GestureKind::Resize(_))).map(|gesture| gesture.key);
        let gesture_key = self.comments.floating.gesture.as_ref().map(|gesture| gesture.key);
        let controllers = &self.comments.controllers;
        let layouts = &mut self.comments.floating.layouts;
        let chosen_size = self.comments.floating.chosen_size;
        let mut items = Vec::new();
        for (widget, content) in self.comments.widgets.iter_mut().filter(|widget| widget.model_id == model_id).filter_map(|widget| match &mut widget.place {
            Place::Floating(floating) => Some((widget.controller, widget.thread, floating)),
            Place::Zone(_) => None,
        }).zip(contents) {
            let (controller, thread, floating) = widget;
            let Some(content) = content else { continue };
            let range = controllers.iter().find(|candidate| candidate.handle == controller).and_then(|owner| owner.threads.iter().find(|candidate| candidate.handle == thread)).and_then(|thread| thread.range.as_ref());
            items.push(Item { key: (controller, thread, model_id), floating, geometry: CodeGeometry { editor, host, range }, content });
        }
        items.sort_by(|a, b| a.code_span().top.total_cmp(&b.code_span().top));
        let mut undocked = Vec::new();
        let mut docked_rise: f32 = 0.;
        for (index, item) in items.iter_mut().enumerate() {
            // `_updateDocking`: the editor's width and font decide whether a shown widget is docked.
            let dock = item.should_dock(frame);
            if item.floating.layout.is_some() && item.floating.pending_placement.is_none() && dock != item.floating.docked && gesture_key != Some(item.key) {
                item.set_docked(dock, chosen_size);
                item.floating.size.capture_editor_size(frame.editor_size());
                if !dock {
                    undocked.push(index);
                    continue;
                }
                item.floating.size.clear_upward_shift();
            }
            // Resizing the editor leaves a floating widget's size alone, unless the editor had no size when it showed;
            // a docked widget is as wide as the editor.
            let editor_size = item.floating.size.editor_size();
            if editor_size.width <= 0. || editor_size.height <= 0. {
                item.floating.size.capture_editor_size(frame.editor_size());
            } else if item.floating.docked && editor_size.width != frame.editor_size().width {
                item.floating.size.capture_editor_size(Size { width: frame.editor_size().width, height: editor_size.height });
            }
            if item.floating.layout.is_some() && resizing != Some(item.key) {
                docked_rise = docked_rise.max(item.apply_size(frame));
            }
            item.update_position(frame);
        }
        // Floating again, where the user put it or among the other widgets.
        for index in undocked {
            let chosen = items[index].floating.layout.filter(|layout| layout.is_chosen_by_user);
            place_among_other_widgets(&mut items, index, chosen, frame, layouts, chosen_size, &resource, None);
        }
        let mut reveal = None;
        let mut room_scroll = None;
        for index in 0..items.len() {
            let Some(use_cache) = items[index].floating.pending_placement.take() else { continue };
            // `_show`: a widget the user moved or resized goes back there; the others are placed among the others.
            let cached = layouts.iter().find(|(key, _)| *key == layout_key(&resource, items[index].key)).map(|(_, layout)| *layout);
            let shown_layout = items[index].floating.layout.or(cached);
            let chosen = if use_cache { shown_layout.filter(|layout| layout.is_chosen_by_user) } else { None };
            items[index].floating.size.reset_growth();
            items[index].floating.size.capture_editor_size(frame.editor_size());
            // `_attach`: docked below its code in an editor too narrow to float in, keeping its floating placement.
            let dock = items[index].should_dock(frame);
            items[index].set_docked(dock, chosen_size);
            if dock {
                items[index].floating.layout = Some(shown_layout.unwrap_or(AUTOMATIC_DOCKED_LAYOUT));
                items[index].apply_size(frame);
                items[index].update_position(frame);
            } else {
                place_among_other_widgets(&mut items, index, chosen, frame, layouts, chosen_size, &resource, None);
            }
            let Some(place_within_view) = items[index].floating.pending_reveal.take() else { continue };
            // `_revealInEditor`: with its code in view, a widget reaching below the view is placed again within it when
            // asked (a new comment) or in an editor as tall as its content, which doesn't scroll.
            let view = frame.view;
            let code = items[index].code_span();
            let code_in_view = code.top >= view.top && code.bottom <= view.bottom;
            let reaches_below = |item: &Item| item.floating.top + item.floating.height > view.bottom - EDGE_MARGIN;
            if code_in_view && (place_within_view || host.room.is_some()) && !items[index].floating.docked && !items[index].is_chosen_by_user() && reaches_below(&items[index]) {
                place_among_other_widgets(&mut items, index, None, frame, layouts, chosen_size, &resource, Some(view.bottom));
            }
            if code_in_view && host.room.is_some() {
                // `FloatingWidgetRoom.scrollDownTo`: the list scrolls down to a docked widget below its code, never up.
                let item = &items[index];
                if item.floating.docked {
                    let widget = Span { top: item.floating.top, bottom: item.floating.top + item.floating.height };
                    room_scroll = reveal_scroll_top(code, widget, view.top, view.bottom - view.top).map(|top| top - view.top).filter(|delta| *delta > 0.);
                }
                continue;
            }
            let item = &items[index];
            reveal = reveal_scroll_top(code, Span { top: item.floating.top, bottom: item.floating.top + item.floating.height }, frame.scroll_top, viewport.height);
        }
        // A docked widget is in the space below its code instead of the room.
        let bottom = items.iter().filter(|item| item.floating.layout.is_some() && !item.floating.docked).map(|item| item.floating.top + item.floating.height + EDGE_MARGIN).fold(0., f32::max);
        let zones: Vec<(WidgetKey, Option<(Option<Position>, f32)>)> = items.iter().map(|item| (item.key, item.wanted_dock_zone())).collect();
        // `updateBodyToggle`: a collapsed comment that is short now is expanded.
        let mut short = Vec::new();
        for item in &mut items {
            item.floating.long_bodies = item.content.long_bodies(item.floating.width);
            for (comment, long) in item.content.comments.iter().zip(&item.floating.long_bodies) {
                if !long && comment.collapsed {
                    short.push((item.key.0, item.key.1, comment.id));
                }
            }
        }
        drop(items);
        for key in short {
            self.comments.floating.collapsed_bodies.remove(&key);
        }
        // `FloatingWidgetDockZone.show` and `hide`; a resize changes the space a whole line at a time.
        for (key, wanted) in zones {
            let line_height = viewport.line_height;
            let Some(floating) = self.comments.widgets.iter_mut().find(|widget| (widget.controller, widget.thread, widget.model_id) == key).and_then(|widget| match &mut widget.place {
                Place::Floating(floating) => Some(floating),
                Place::Zone(_) => None,
            }) else {
                continue;
            };
            let Some(editor) = self.editors.code_editor_mut(model_id) else { continue };
            let whole_lines = resizing == Some(key);
            self.comments.floating.dock_zones_changed |= show_dock_zone(editor, &mut floating.dock_zone, wanted, whole_lines, line_height);
        }
        if docked_rise > 0.
            && let Some(editor) = self.editors.code_editor_mut(model_id)
        {
            editor.set_scroll(editor.scroll.top + docked_rise, editor.scroll.left, viewport);
        }
        if let Some(delta) = room_scroll {
            if let Some(input) = self.active_multi_diff_mut() {
                input.scroll_top += delta;
            }
        }
        if let Some(top) = reveal {
            // `_revealInEditor`; a diff's original side scrolls with the active editor.
            let viewport = self.pane_editor_viewport();
            let editor = self.editors.pane_editor_mut().expect("laid out with a pane editor");
            let left = editor.scroll.left;
            editor.set_scroll(top, left, viewport);
        }
        bottom
    }

    /// `measureWidths` and `measureHeights` of the thread's content, from the text widths of its parts.
    fn floating_content(&self, controller: u64, thread_handle: u64, window: &Window) -> Option<Content> {
        let thread = self.comment_thread(controller, thread_handle)?;
        let reply = self.comment_form(controller, thread_handle, None);
        let replying = reply.is_some();
        let mut edited = false;
        let can_reply = thread.can_reply != false;
        let context = self.comment_thread_context(controller, thread, window);
        let ui = |text: &str, weight: gpui::FontWeight| ui_text_width(text, UI_FONT, weight, window);

        let title_actions = menu_actions(&self.menus, MenuId::CommentThreadTitle, &context).into_iter().filter(|action| matches!(action, MenuAction::Command { enabled: true, .. })).count();
        let head_minimum = HEAD_CHROME + (title_actions + 1) as f32 * HEAD_ACTION;
        let head_natural = head_minimum + ui(&comment_thread_label(thread, true), gpui::FontWeight::SEMIBOLD);
        let reply_minimum = match (can_reply, replying) {
            (false, _) => 0.,
            (true, false) => {
                let prompt = super::comment_thread_widget::comment_prompt(thread);
                FORM_MARGINS + ui(&prompt, gpui::FontWeight::NORMAL) + REPLY_BUTTON_CHROME
            }
            (true, true) => {
                let buttons = menu_actions(&self.menus, MenuId::CommentThreadActions, &context).into_iter().filter_map(|action| match action {
                    MenuAction::Command { title, .. } => Some(ui(&title, gpui::FontWeight::NORMAL) + 16. + 5.),
                    _ => None,
                });
                FORM_MARGINS + buttons.fold(0., f32::max)
            }
        };

        // commentThreadAdditionalActions.ts `measureWidth`: the 20px margins and each button with its 10px right margin.
        let additional = additional_actions(menu_actions(&self.menus, MenuId::CommentThreadAdditionalActions, &context));
        let mut additional_width = 0.;
        for action in &additional {
            additional_width += match action {
                MenuAction::Command { title, .. } => ui(title, gpui::FontWeight::NORMAL) + 12. + 10.,
                MenuAction::Submenu { actions, .. } => match actions.first() {
                    Some(MenuAction::Command { title, .. }) => ui(title, gpui::FontWeight::NORMAL) + 12. + 1. + 24. + 10.,
                    _ => 0.,
                },
                MenuAction::Separator => 0.,
            };
        }
        let additional_minimum = if additional.is_empty() { 0. } else { FORM_MARGINS + additional_width };
        let additional_height = if additional.is_empty() { 0. } else { floating_additional_actions_height(thread) };

        let mut body_natural: f32 = 0.;
        let mut comments = Vec::new();
        for comment in &thread.comments {
            let author = ui(comment["userName"].as_str().unwrap_or_default(), gpui::FontWeight::BOLD);
            let label = comment["label"].as_str().map_or(0., |label| ui(label, gpui::FontWeight::NORMAL) + 14.);
            let text = comment_text(comment);
            let lines: Vec<f32> = text.lines().filter(|line| !line.trim().is_empty()).map(|line| ui(line, gpui::FontWeight::NORMAL)).collect();
            let lines = if lines.is_empty() { vec![0.] } else { lines };
            body_natural = body_natural.max(COMMENT_CHROME_WIDTH + lines.iter().copied().fold(author + label, f32::max));
            let edit = comment["uniqueIdInThread"].as_u64().and_then(|id| self.comment_form(controller, thread_handle, Some(id)));
            edited |= edit.is_some();
            // A picker without reactions sits among the comment's actions (`.picker-only`).
            let reactions = comment["commentReactions"].as_array().into_iter().flatten().any(|reaction| reaction["count"].as_u64().unwrap_or_default() > 0);
            let chrome = COMMENT_CHROME + if reactions { REACTIONS_ROW } else { 0. };
            let id = comment["uniqueIdInThread"].as_u64().unwrap_or_default();
            match edit {
                Some(form) => comments.push(CommentSize { id, chrome: chrome + EDIT_FORM + self.comment_editor_height(form), lines: Vec::new(), collapsed: false }),
                None => {
                    let collapsed = self.comments.floating.collapsed_bodies.contains(&(controller, thread_handle, id));
                    comments.push(CommentSize { id, chrome, lines, collapsed });
                }
            }
        }
        let frame = 2. * STROKE;
        let head = floating_head_height(self.editors.viewport.line_height);
        let form = match (can_reply, reply) {
            (false, _) => 0.,
            (true, None) => REPLY_BUTTON_FORM,
            (true, Some(reply)) => REPLY_EDITOR_FORM + self.comment_editor_height(reply),
        };
        let reply_minimum = reply_minimum.max(additional_minimum);
        let widths = ContentWidths { minimum: frame + head_minimum.max(reply_minimum), natural: frame + head_natural.max(reply_minimum).max(body_natural) };
        let is_new = thread.comments.is_empty();
        let is_editing = replying || edited || (can_reply && is_new);
        Some(Content { widths, fixed: frame + head + form + additional_height, comments, is_editing, is_new })
    }

    /// `reveal` of a floating widget: scrolled into view with its code at the next layout.
    pub(super) fn reveal_floating_comment_widget(&mut self, controller: u64, thread: u64) {
        for widget in self.comments.widgets.iter_mut().filter(|widget| widget.controller == controller && widget.thread == thread) {
            if let Place::Floating(floating) = &mut widget.place {
                floating.pending_reveal.get_or_insert(false);
            }
        }
    }

    /// The scroll state of a floating widget's comments; a fresh one once the widget is gone.
    pub(super) fn floating_comments_scroll(&self, controller: u64, thread: u64) -> ScrollHandle {
        let mut widgets = self.comments.widgets.iter().filter(|widget| widget.controller == controller && widget.thread == thread);
        widgets.find_map(|widget| match &widget.place {
            Place::Floating(floating) => Some(floating.comments_scroll.clone()),
            Place::Zone(_) => None,
        }).unwrap_or_default()
    }

    fn floating_widget_mut(&mut self, key: WidgetKey) -> Option<&mut Floating> {
        let widget = self.comments.widgets.iter_mut().find(|widget| (widget.controller, widget.thread, widget.model_id) == key)?;
        match &mut widget.place {
            Place::Floating(floating) => Some(floating),
            Place::Zone(_) => None,
        }
    }

    /// `_storeLayout`: the controller keeps the widget's layout for when its thread shows again.
    fn store_floating_layout(&mut self, key: WidgetKey, layout: Option<Layout>) {
        let Some(layout) = layout else { return };
        let Some(editor) = self.editors.code_editors().find(|editor| editor.model_id == key.2) else { return };
        let resource = editor.document().uri()["path"].as_str().unwrap_or_default().to_owned();
        store_layout(&mut self.comments.floating.layouts, layout_key(&resource, key), layout);
    }

    /// Where the widgets of editor `model_id` show: the active editor, a diff's original side or a multi diff file side.
    fn floating_host(&self, model_id: u32, window: &Window) -> Option<FloatingHost> {
        if let Some(active) = self.editors.pane_editor().filter(|active| active.model_id == model_id && self.editors.multi_diff_side(model_id).is_none()) {
            return Some(FloatingHost::of(active, self.pane_editor_viewport()));
        }
        if let Some(unfocused) = self.diff_unfocused_floating_host().filter(|host| host.model_id == model_id) {
            return Some(unfocused);
        }
        self.multi_diff_floating_hosts(window).into_iter().map(|side| side.host).find(|host| host.model_id == model_id)
    }

    fn floating_code_span(&self, key: WidgetKey, host: &FloatingHost) -> Option<Span> {
        let editor = self.editors.code_editors().find(|editor| editor.model_id == host.model_id)?;
        let range = self.comment_thread(key.0, key.1).and_then(|thread| thread.range.as_ref());
        Some(CodeGeometry { editor, host, range }.vertical_bounds())
    }

    /// `_onHeaderPointerDown`: dragging the title moves the widget; a double click puts it back (`_onHeaderDoubleClick`).
    fn start_floating_drag(&mut self, key: WidgetKey, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 1.150.0 (#350534): grabbing the title of a widget without the focus focuses its comments.
        if let Some(widget) = self.comments.widgets.iter().find(|widget| (widget.controller, widget.thread, widget.model_id) == key)
            && !self.focus_in_floating_widget(widget, window)
        {
            self.focus_comment_thread(key.0, key.1, window, cx);
        }
        let line_height = self.editors.viewport.line_height;
        let docked = self.floating_widget_mut(key).is_some_and(|floating| floating.docked);
        if event.click_count == 2 {
            // The initial placement and size come back, also for the widgets placed or docked after this one; docked,
            // only the height below the code, and the floating placement and size stay.
            let chosen_size = &mut self.comments.floating.chosen_size;
            *chosen_size = if docked { ChosenSize { docked_height: None, ..*chosen_size } } else { ChosenSize { docked_height: chosen_size.docked_height, ..ChosenSize::default() } };
        }
        let Some(floating) = self.floating_widget_mut(key) else { return };
        if event.click_count == 2 && docked {
            floating.initial_docked_height = None;
            floating.layout = Some(Layout { docked_height: None, ..floating.layout.unwrap_or(AUTOMATIC_DOCKED_LAYOUT) });
            floating.size.reset_growth();
            let layout = floating.layout;
            self.store_floating_layout(key, layout);
            cx.notify();
            return;
        }
        if event.click_count == 2 {
            floating.pending_placement = Some(false);
            cx.notify();
            return;
        }
        // A docked widget stays below its code.
        if docked {
            return;
        }
        let Some(layout) = floating.layout else { return };
        let (top, left) = (floating.top, floating.left);
        let head_height = floating_head_height(line_height);
        let start = (f32::from(event.position.x), f32::from(event.position.y));
        self.comments.floating.gesture = Some(Gesture { key, start, kind: GestureKind::Drag { layout, top, left, head_height } });
        cx.notify();
    }

    /// `_onWillResize`.
    fn start_floating_resize(&mut self, key: WidgetKey, edges: [bool; 4], event: &MouseDownEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(content) = self.floating_content(key.0, key.1, window) else { return };
        let Some(host) = self.floating_host(key.2, window) else { return };
        let editor_size = host.frame().editor_size();
        let Some(floating) = self.floating_widget_mut(key) else { return };
        let Some(layout) = floating.layout else { return };
        floating.size.grow_editor_size(editor_size);
        let width_range = floating.size.width_range(content.widths);
        let session = ResizeSession { layout, top: floating.top, left: floating.left, width: floating.width, height: floating.height, width_range, edges, horizontal: false, vertical: false };
        let start = (f32::from(event.position.x), f32::from(event.position.y));
        self.comments.floating.gesture = Some(Gesture { key, start, kind: GestureKind::Resize(session) });
        cx.notify();
    }

    fn move_floating_gesture(&mut self, position: gpui::Point<gpui::Pixels>, done: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(mut gesture) = self.comments.floating.gesture.take() else { return };
        let (dx, dy) = (f32::from(position.x) - gesture.start.0, f32::from(position.y) - gesture.start.1);
        if let GestureKind::Resize(session) = &mut gesture.kind {
            let [north, east, south, west] = session.edges;
            session.horizontal |= (east || west) && dx != 0.;
            session.vertical |= (north || south) && dy != 0.;
        }
        let key = gesture.key;
        let Some(host) = self.floating_host(key.2, window) else { return };
        let Some(code) = self.floating_code_span(key, &host) else { return };
        let EditorFrame { right, viewport, scroll_top, scrollable_height, .. } = host.frame();
        let content = self.floating_content(key.0, key.1, window);
        let Some(editor) = self.editors.code_editors().find(|editor| editor.model_id == key.2) else { return };
        let resource = editor.document().uri()["path"].as_str().unwrap_or_default().to_owned();
        let Some(floating) = self.floating_widget_mut(key) else { return };
        let mut chosen_size = None;
        match &gesture.kind {
            GestureKind::Drag { layout, top, left, head_height } => {
                // The title stays in the editor, so the widget can always be dragged back.
                let max_top = (viewport.height - head_height).max(0.);
                let new_top = clamp(top - scroll_top + dy, 0., max_top) + scroll_top;
                let new_left = clamp(left + dx, 0., (right - floating.width).max(0.));
                floating.size.clear_upward_shift();
                floating.layout = Some(Layout { left: new_left, offset_top: Some(new_top - code.top), is_chosen_by_user: true, ..*layout });
            }
            GestureKind::Resize(session) if done && !session.horizontal && !session.vertical => {
                // Clicking an edge without dragging it doesn't resize the widget, so it isn't a size the user chose.
                floating.layout = Some(session.layout);
                cx.notify();
                return;
            }
            GestureKind::Resize(session) => {
                let Some(content) = content else { return };
                let [north, east, south, west] = session.edges;
                let vertical = north || south;
                // Kept within the editor horizontally.
                let max_width_on_side = if west { session.left + session.width } else { right - session.left };
                let range = SizeRange { min: session.width_range.min, max: session.width_range.min.max(session.width_range.max.min(max_width_on_side)) };
                let requested_width = session.width + if east { dx } else if west { -dx } else { 0. };
                let width = clamp(requested_width, range.min, range.max);
                floating.width = width;
                let heights = content.heights(width);
                floating.size.update_growth(heights);
                let docked = floating.docked;
                let session_chosen_height = if docked { session.layout.docked_height.or(floating.initial_docked_height) } else { session.layout.height };
                let mut requested_height = if vertical { session.height + if south { dy } else { -dy } } else { floating.size.height(heights, session_chosen_height) };
                if north {
                    // The top edge doesn't go above the document's start.
                    requested_height = requested_height.min(session.top + session.height);
                } else if vertical && !docked {
                    // A docked widget makes the space below its code taller instead.
                    requested_height = requested_height.min(scrollable_height - EDGE_MARGIN - session.top);
                }
                let height_range = floating.size.height_range(heights);
                floating.height = clamp(requested_height, height_range.min, height_range.max);
                floating.comments_height = floating.size.comments_height(heights, floating.height);
                // Resizing vertically pins the other edge: the widget stops being centered on its code.
                let mut offset_top = session.layout.offset_top;
                if vertical {
                    let top = if north { (session.top + session.height - floating.height).max(0.) } else { session.top };
                    offset_top = Some(top - code.top);
                    floating.size.clear_upward_shift();
                }
                let left = if west { session.left + session.width - width } else { session.left };
                let height = if vertical { Some(floating.height) } else { session.layout.height };
                floating.layout = Some(match docked {
                    // Below its code and as wide as the editor, keeping its docked height apart from its floating size.
                    true => Layout { docked_height: if vertical { Some(floating.height) } else { session.layout.docked_height }, ..session.layout },
                    false => Layout { offset_top, left, width, height, is_chosen_by_user: true, ..session.layout },
                });
                if done && vertical {
                    // The chosen height includes the reply as it is now.
                    floating.size.reset_growth();
                }
                if done {
                    // The widgets placed or docked after this one start out at the size the user chose, in the
                    // dimensions changed.
                    chosen_size = Some((docked, session.horizontal.then_some(width), session.vertical.then_some(floating.height)));
                }
            }
        }
        let layout = floating.layout;
        if let Some((docked, width, height)) = chosen_size {
            let last = &mut self.comments.floating.chosen_size;
            *last = match docked {
                true => ChosenSize { docked_height: height.or(last.docked_height), ..*last },
                false => ChosenSize { width: width.or(last.width), height: height.or(last.height), ..*last },
            };
        }
        if done {
            if let Some(layout) = layout {
                store_layout(&mut self.comments.floating.layouts, layout_key(&resource, key), layout);
            }
        } else {
            self.comments.floating.gesture = Some(gesture);
        }
        cx.notify();
    }

    /// The floating widgets of the host's editor and their connectors, the one in front last.
    pub(super) fn floating_comment_widgets(&self, host: &FloatingHost, content_left: f32, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(editor) = self.editors.code_editors().find(|editor| editor.model_id == host.model_id) else { return Vec::new() };
        let mut widgets: Vec<&ThreadWidget> = self.comments.widgets.iter().filter(|widget| widget.model_id == editor.model_id && matches!(&widget.place, Place::Floating(floating) if floating.layout.is_some())).collect();
        let front = self.comments.floating.front;
        widgets.sort_by_key(|widget| front == Some((widget.controller, widget.thread, widget.model_id)));
        let mut elements: Vec<AnyElement> = widgets.iter().filter_map(|widget| self.floating_connector(widget, editor, host, content_left, window)).collect();
        elements.extend(widgets.iter().filter_map(|widget| self.floating_comment_widget(widget, host, content_left, window, cx)));
        if self.comments.floating.gesture.is_some() {
            elements.push(self.floating_gesture_listener(cx).into_any_element());
        }
        elements
    }

    /// `CommentThreadConnector.render`: the outline around the code and the line from it to the widget's top left
    /// corner, halfway around its curve; subtle until focus is in the widget, full in high contrast.
    fn floating_connector(&self, widget: &ThreadWidget, editor: &OpenEditor, host: &FloatingHost, content_left: f32, window: &Window) -> Option<AnyElement> {
        let Place::Floating(floating) = &widget.place else { return None };
        let thread = self.comment_thread(widget.controller, widget.thread)?;
        let viewport = host.viewport;
        let geometry = CodeGeometry { editor, host, range: thread.range.as_ref() };
        let code_lines = geometry.line_rects()?;
        let origin_x = -CONNECTOR_GUTTER_BLEED;
        let width = viewport.width - viewport.vertical_scrollbar_width - origin_x;
        let rows: Vec<Rect> = code_lines.iter().map(|line| Rect { top: line.top, left: line.left - OUTLINE_PADDING - origin_x, width: line.width + 2. * OUTLINE_PADDING, height: line.height }).collect();
        let outline = rows_outline(&rows, OUTLINE_CORNER_RADIUS);
        let top = floating.top - host.scroll.top;
        let (anchor, direction) = connector_anchor(&code_lines, floating, top, floating_head_height(viewport.line_height) / 2. + STROKE);
        let line = connector_path(&rows, Point { x: anchor.x - origin_x, ..anchor }, direction, OUTLINE_CORNER_RADIUS);
        // review.css 1.150.0 (#350534): focusBorder while focus is in the widget, the state color at half opacity at rest,
        // at full opacity in a high contrast theme.
        let stroke = match self.focus_in_floating_widget(widget, window) {
            true => self.color("focusBorder"),
            false if self.theme.kind.is_high_contrast() => self.comment_thread_state_color(thread),
            false => {
                let color = self.comment_thread_state_color(thread);
                Rgba { a: color.a * 0.5, ..color }
            }
        };
        let element = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |p: Point| point(bounds.origin.x + px(p.x), bounds.origin.y + px(p.y));
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let mut path = PathBuilder::stroke(px(STROKE));
                    trace_corners(&mut path, &outline, at);
                    path.close();
                    if let Ok(path) = path.build() {
                        window.paint_path(path, stroke);
                    }
                    let Some(line) = &line else { return };
                    // review.css `stroke-dasharray: 4 3`.
                    let mut connector = PathBuilder::stroke(px(STROKE)).dash_array(&[px(4.), px(3.)]);
                    trace_corners(&mut connector, line, at);
                    if let Ok(connector) = connector.build() {
                        window.paint_path(connector, stroke);
                    }
                });
            },
        )
        .absolute()
        .left(px(content_left + origin_x))
        .top_0()
        .w(px(width))
        .h(px(viewport.height));
        Some(element.into_any_element())
    }

    /// Whether the keyboard is in the widget's reply or edit input or on its comments (the connector's and the frame's
    /// `:focus-within`).
    fn focus_in_floating_widget(&self, widget: &ThreadWidget, window: &Window) -> bool {
        let on_comments = self.comments.focused_thread.is_some_and(|(controller, thread, _)| (controller, thread) == (widget.controller, widget.thread)) && self.comments.thread_focus.is_focused(window);
        on_comments || self.focused_comment_form().is_some_and(|form| form.controller == widget.controller && form.thread == widget.thread) && self.comment_editor_focused(window)
    }

    fn floating_comment_widget(&self, widget: &ThreadWidget, host: &FloatingHost, content_left: f32, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Place::Floating(floating) = &widget.place else { return None };
        let thread = self.comment_thread(widget.controller, widget.thread)?;
        let key = (widget.controller, widget.thread, widget.model_id);
        let state_color = self.comment_thread_state_color(thread);
        let head_row = (self.editors.viewport.line_height * 1.2).ceil();
        let dragging = self.comments.floating.gesture.as_ref().is_some_and(|gesture| gesture.key == key && matches!(gesture.kind, GestureKind::Drag { .. }));
        let head = div()
            .id("comment-thread-floating-head")
            .debug_selector(|| "comment-thread-floating-head".into())
            .flex_none()
            .rounded_t(px(CORNER_RADIUS - STROKE))
            .overflow_hidden()
            // review.css: a docked widget's title bar isn't dragged.
            .cursor(if floating.docked { CursorStyle::Arrow } else if dragging { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.start_floating_drag(key, event, window, cx)))
            // review.css 1.148.0: the title bar sits on the widget's background.
            .py(px(HEAD_PADDING))
            .child(self.comment_thread_head(widget, thread, head_row, None, true, window, cx));
        let comments = div()
            .id("comment-thread-floating-comments")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&floating.comments_scroll)
            .children((0..thread.comments.len()).map(|index| self.comment_node(widget, thread, index, window, cx)));
        let list = ListId::CommentThread { controller: widget.controller, thread: widget.thread };
        let comments = div().relative().h(px(floating.comments_height)).flex_none().child(comments).child(self.list_scroll_layer(list, cx));
        let comments = self.focusable_comments(widget, thread.comments.len(), comments, window, cx);
        let body = div()
            .id("comment-thread-floating-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(comments)
            .when(thread.can_reply != false, |body| body.child(self.comment_reply_form(widget, thread, window, cx)))
            .children(self.comment_thread_additional_actions(widget, thread, window, cx));
        let element = div()
            .id(gpui::SharedString::from(format!("comment-thread-floating-{}-{}", widget.controller, widget.thread)))
            .absolute()
            .left(px(content_left + floating.left))
            .top(px(floating.top - host.scroll.top))
            .w(px(floating.width))
            .h(px(floating.height))
            .flex()
            .flex_col()
            .border(px(STROKE))
            // review.css 1.150.0: quiet at rest, focusBorder while focus is in the widget.
            .border_color(if self.focus_in_floating_widget(widget, window) { self.color("focusBorder") } else { self.theme.color("editorWidget.border").unwrap_or(state_color) })
            .rounded(px(CORNER_RADIUS))
            // frostedGlass.css 1.150.0 (#350534): the glass under the frame, which stays sharp above it.
            .child(self.frosted_glass("peekViewResult.background", CORNER_RADIUS))
            // style.css `--vscode-shadow-lg`.
            .shadow(vec![BoxShadow { color: rgba(0x00000024).into(), offset: point(px(0.), px(0.)), blur_radius: px(12.), spread_radius: px(0.), inset: false }])
            .cursor(if dragging { CursorStyle::ClosedHand } else { CursorStyle::Arrow })
            .occlude()
            .font_family(UI_FONT)
            .text_size(px(13.))
            .text_color(self.foreground_or("foreground"))
            .on_hover(self.comment_thread_hover(widget.controller, widget.thread, cx))
            .capture_any_mouse_down(cx.listener(move |workbench, _, _, cx| {
                workbench.comments.floating.front = Some(key);
                cx.notify();
            }))
            // `_onMouseWheel`: a wheel the comments don't take scrolls the editor; the widget moves with the code.
            .on_scroll(cx.listener(|workbench, event: &ScrollEvent, window, cx| workbench.editor_wheel(event, window, cx)))
            .on_pinch(self.editor_pinch(widget.model_id, cx))
            .child(head)
            .child(body)
            .children(self.floating_sashes(key, floating, cx));
        Some(element.into_any_element())
    }

    /// The ResizableHTMLElement's sashes on the four edges, the corners resizing both ways.
    fn floating_sashes(&self, key: WidgetKey, floating: &Floating, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Absolute children sit inside the frame.
        let (width, height) = (floating.width - 2. * STROKE, floating.height - 2. * STROKE);
        let half = SASH_SIZE / 2.;
        let (right, bottom) = (width - half, height - half);
        // [north, east, south, west] and [top, left, width, height]; the corners resize both ways.
        let sashes: [([bool; 4], [f32; 4], CursorStyle); 8] = [
            ([true, false, false, false], [-half, half, width - SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpDown),
            ([false, true, false, false], [half, right, SASH_SIZE, height - SASH_SIZE], CursorStyle::ResizeLeftRight),
            ([false, false, true, false], [bottom, half, width - SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpDown),
            ([false, false, false, true], [half, -half, SASH_SIZE, height - SASH_SIZE], CursorStyle::ResizeLeftRight),
            ([true, false, false, true], [-half, -half, SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpLeftDownRight),
            ([true, true, false, false], [-half, right, SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpRightDownLeft),
            ([false, true, true, false], [bottom, right, SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpLeftDownRight),
            ([false, false, true, true], [bottom, -half, SASH_SIZE, SASH_SIZE], CursorStyle::ResizeUpRightDownLeft),
        ];
        let mut elements = Vec::new();
        for (index, (edges, [top, left, w, h], cursor)) in sashes.into_iter().enumerate() {
            // A docked widget is as wide as the editor: only its height changes, from the south edge.
            if floating.docked && edges != [false, false, true, false] {
                continue;
            }
            let sash = div()
                .id(("comment-thread-floating-sash", index))
                .debug_selector(move || format!("comment-thread-floating-sash-{index}"))
                .absolute()
                .top(px(top))
                .left(px(left))
                .w(px(w))
                .h(px(h))
                .cursor(cursor)
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.start_floating_resize(key, edges, event, window, cx);
                }));
            elements.push(sash.into_any_element());
        }
        elements
    }

    /// Follows the pointer anywhere in the window while a floating widget drags or resizes.
    fn floating_gesture_listener(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, _, window, cx| {
                    moved.update(cx, |workbench, cx| workbench.move_floating_gesture(event.position, false, window, cx));
                });
                let released = workbench.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, _, window, cx| {
                    released.update(cx, |workbench, cx| workbench.move_floating_gesture(event.position, true, window, cx));
                });
            },
        )
        .size_0()
    }
}

fn ui_text_width(text: &str, family: &'static str, weight: gpui::FontWeight, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let font = gpui::Font { weight, ..gpui::font(family) };
    let run = gpui::TextRun { len: text.len(), font, color: gpui::black(), background_color: None, underline: None, strikethrough: None };
    f32::from(window.text_system().shape_line(text.to_string().into(), px(13.), &[run], None).width)
}
