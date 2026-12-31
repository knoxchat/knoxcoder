//! peekView.ts and zoneWidget.ts: the frame every peek draws over its view zone (the arrow, the head, the body
//! split into a preview and a tree), its two sashes, and the drawn preview of a file.

use gpui::{AnyElement, Context, Div, MouseButton, MouseDownEvent, PathBuilder, Stateful, Task, Window, canvas, div, point, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::model_events::Cursor;
use crate::editor::Reveal;
use crate::editor::{OpenEditor, PeekOwner, Position, Selection, TextDocument, VerticalReveal};

/// zoneWidget.ts: the arrow is a third of a line high.
pub(super) const ARROW_HEIGHT: f32 = 6.;
pub(super) const UI_FONT: &str = ".SystemUIFont";

/// The peeks that can be open: the references peek, the call or type hierarchy peek and the test results peek.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum PeekKind {
    References,
    Hierarchy,
    Testing,
}

/// zoneWidget.ts `_resizeSash` below the zone and the split view sash between preview and tree.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum PeekSash {
    Zone,
    Split,
}

/// A peek's zone and layout: where it is, its height and split ratio, and its sashes' state.
pub(super) struct PeekLayout {
    pub(super) model_id: u32,
    pub(super) zone_id: u32,
    pub(super) height_in_lines: f32,
    pub(super) ratio: f32,
    /// The sash being dragged: which one, the pointer where the drag started, the size then and the widget's width.
    pub(super) sash_drag: Option<(PeekSash, f32, f32, f32)>,
    /// sash.ts: the hover border shows 300ms after the pointer enters a sash.
    hovered_sash: Option<PeekSash>,
    sash_hover: Option<Task<()>>,
}

/// The stored layout of a peek: its profile storage key, the height's key and its default.
pub(super) struct LayoutStorage {
    pub(super) key: &'static str,
    pub(super) height_key: &'static str,
    pub(super) default_height: f32,
}

impl Workbench {
    pub(super) fn peek_layout(&self, kind: PeekKind) -> Option<&PeekLayout> {
        match kind {
            PeekKind::References => self.references_peek_layout(),
            PeekKind::Hierarchy => self.hierarchy_peek_layout(),
            PeekKind::Testing => self.testing_peek.as_ref().map(|peek| &peek.layout),
        }
    }

    fn peek_layout_mut(&mut self, kind: PeekKind) -> Option<&mut PeekLayout> {
        match kind {
            PeekKind::References => self.references_peek_layout_mut(),
            PeekKind::Hierarchy => self.hierarchy_peek_layout_mut(),
            PeekKind::Testing => self.testing_peek.as_mut().map(|peek| &mut peek.layout),
        }
    }

    /// zoneWidget.ts `show`: a zone below `at` in the active editor, its stored height capped by
    /// `_getMaximumHeightInLines`, and the stored split ratio (0.7 without one).
    pub(super) fn open_peek_zone(&mut self, storage: &LayoutStorage, at: Position) -> PeekLayout {
        let layout: Value = self.profile_storage.lock().unwrap().get(storage.key).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        let ratio = layout["ratio"].as_f64().filter(|ratio| *ratio != 0.).unwrap_or(0.7) as f32;
        let stored_height = layout[storage.height_key].as_f64().filter(|height| *height != 0.).unwrap_or(storage.default_height as f64) as f32;
        self.open_peek_zone_lines(at, stored_height, ratio)
    }

    /// A zone of `height_in_lines` below `at`, capped by `_getMaximumHeightInLines`.
    pub(super) fn open_peek_zone_lines(&mut self, at: Position, height_in_lines: f32, ratio: f32) -> PeekLayout {
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("a peek opens in the active editor");
        let height_in_lines = height_in_lines.min(12f32.max(viewport.height / viewport.line_height * 0.8));
        let zone_id = editor.add_view_zone(Some(at), height_in_lines * viewport.line_height);
        PeekLayout { model_id: editor.model_id, zone_id, height_in_lines, ratio, sash_drag: None, hovered_sash: None, sash_hover: None }
    }

    /// The zone removed and, when `storage` is given, the layout stored.
    pub(super) fn close_peek_zone(&mut self, layout: &PeekLayout, storage: Option<&LayoutStorage>) {
        if let Some(storage) = storage {
            let stored = json!({ "ratio": layout.ratio, storage.height_key: layout.height_in_lines });
            self.profile_storage.lock().unwrap().set(storage.key, stored.to_string());
        }
        if let Some(editor) = self.editors.all_editors_mut().find(|editor| editor.model_id == layout.model_id) {
            editor.remove_view_zone(layout.zone_id);
        }
    }

    /// `_showImpl`: the range selected and its lines and the zone revealed.
    pub(super) fn reveal_peek_range(&mut self, start: Position, end: Position, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("a peek opens in the active editor");
        editor.set_selections(vec![Selection { anchor: start, head: end }]);
        let last = editor.document().lines.len() - 1;
        match end.line == last {
            true => editor.reveal_range(Position::new(last, 0), Position::new(last, 0), VerticalReveal::NearTop, viewport),
            false => editor.reveal_range(Position::new(start.line, 0), Position::new(end.line + 1, 0), VerticalReveal::Simple, viewport),
        }
        self.cursor_position_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
    }

    /// The zone's position (`ZoneWidget.position`).
    pub(super) fn peek_zone_position(&self, layout: &PeekLayout) -> Option<Position> {
        let editor = self.editors.editors.iter().find(|editor| editor.model_id == layout.model_id)?;
        editor.view_zone(layout.zone_id)?.anchor
    }

    /// peekView.ts `_doLayout`: the container less the head and the body's 1px top border.
    pub(super) fn peek_body_height(&self, kind: PeekKind) -> f32 {
        let Some(layout) = self.peek_layout(kind) else { return 0. };
        layout.height_in_lines * self.editors.viewport.line_height - 2. * ARROW_HEIGHT - (self.peek_head_height() + 1.)
    }

    /// The peek over its zone: the arrow, then the frame with `head` and the body `body` draws at the preview's width
    /// and the body height, with the split sash when it answers `true` (a preview and a tree, not a message).
    pub(super) fn peek_zone(&self, kind: PeekKind, editor: &OpenEditor, content_left: f32, char_width: f32, head: Div, body: impl FnOnce(f32, f32, &mut Context<Self>) -> (AnyElement, bool), cx: &mut Context<Self>) -> Option<AnyElement> {
        let layout = self.peek_layout(kind).filter(|layout| layout.model_id == editor.model_id)?;
        let viewport = self.editors.viewport;
        let zone = editor.view_zone(layout.zone_id)?;
        let top = editor.view_zone_top(layout.zone_id, viewport)? - editor.scroll.top;
        let width = content_left + viewport.width - viewport.vertical_scrollbar_width;
        let frame = match kind {
            PeekKind::Testing => self.color("testing.peekBorder"),
            _ => self.color("peekView.border"),
        };
        // zoneWidget.ts `show`: the arrow is not pretty at column 1 and moves to column 2.
        let anchor = zone.anchor?;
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
        let container_height = zone.height - 2. * ARROW_HEIGHT;
        let body_height = container_height - self.peek_head_height() - 1.;
        let preview_width = ((width * layout.ratio).max(200.)).min(width - 100.);
        let (body, split) = body(preview_width, body_height, cx);
        let split_sash = split.then(|| self.peek_sash(kind, layout, PeekSash::Split, [preview_width - 2., 0., 4., body_height], (preview_width, width), cx));
        let container = div()
            .absolute()
            .top(px(ARROW_HEIGHT))
            .left_0()
            .right_0()
            .h(px(container_height + 2.))
            .overflow_hidden()
            .border_t_1()
            .border_b_1()
            .border_color(frame)
            .child(head)
            .child(
                div()
                    .h(px(body_height + 1.))
                    .border_t_1()
                    .border_color(frame)
                    .child(div().size_full().relative().flex().child(body).children(split_sash)),
            );
        let widget = div()
            .id(match kind {
                PeekKind::References => "references-peek",
                PeekKind::Hierarchy => "hierarchy-peek",
                PeekKind::Testing => "testing-peek",
            })
            .absolute()
            .left_0()
            .top(px(top))
            .w(px(width))
            .h(px(zone.height))
            .cursor_default()
            .occlude()
            .child(container)
            .child(arrow)
            // zoneWidget.ts `getHorizontalSashTop`: half the arrows' height above the zone's end.
            .child(self.peek_sash(kind, layout, PeekSash::Zone, [0., zone.height - ARROW_HEIGHT - 2., width, 4.], (layout.height_in_lines, width), cx))
            .children(layout.sash_drag.is_some().then(|| self.peek_sash_drag(kind, cx)));
        Some(widget.into_any_element())
    }

    /// The body's message (`.peekview-message`, "No results").
    pub(super) fn peek_message(&self, message: String) -> AnyElement {
        div().size_full().pt(px(39.)).flex().justify_center().text_size(px(13.)).font_family(UI_FONT).child(message).into_any_element()
    }

    /// peekView.ts `_doLayout`: the head is `ceil(lineHeight * 1.2)` of the editor the peek is in.
    pub(super) fn peek_head_height(&self) -> f32 {
        (self.editors.viewport.line_height * 1.2).ceil()
    }

    /// The head: the title, its description and meta, and the actions on the right.
    pub(super) fn peek_head(&self, title: Stateful<Div>, actions: Vec<AnyElement>) -> Div {
        let head_height = self.peek_head_height();
        div()
            .h(px(head_height))
            .line_height(px(head_height))
            .flex()
            .justify_between()
            .flex_nowrap()
            .font_family(UI_FONT)
            .bg(self.color("peekViewTitle.background"))
            .child(title.ml(px(20.)).min_w_0().overflow_hidden().flex().items_baseline().text_size(px(13.)))
            .child(div().flex_1().flex().justify_end().items_center().pr(px(2.)).children(actions))
    }

    /// `setTitle(label, description)` and `setMetaTitle`.
    pub(super) fn peek_title_parts(&self, title: Stateful<Div>, label: String, description: String, meta: String) -> Stateful<Div> {
        let description_color = self.color("peekViewTitleDescription.foreground");
        title
            .child(div().whitespace_nowrap().text_color(self.color("peekViewTitleLabel.foreground")).child(label))
            .when(!description.is_empty(), |title| title.child(div().whitespace_nowrap().ml(px(0.5 * 0.9 * 13.)).text_size(px(0.9 * 13.)).text_color(description_color).child(description)))
            .when(!meta.is_empty(), |title| title.child(div().whitespace_nowrap().text_color(description_color).child(format!("\u{2009}-\u{2009}{meta}"))))
    }

    /// A `.monaco-sash` (sash.css): 4px, the mac resize cursor, `sash.hoverBorder` after the hover delay and while dragged.
    fn peek_sash(&self, kind: PeekKind, layout: &PeekLayout, sash: PeekSash, [x, y, w, h]: [f32; 4], (size, width): (f32, f32), cx: &mut Context<Self>) -> AnyElement {
        let active = layout.hovered_sash == Some(sash) || layout.sash_drag.is_some_and(|(dragged, ..)| dragged == sash);
        let cursor = match sash {
            PeekSash::Zone => gpui::CursorStyle::ResizeRow,
            PeekSash::Split => gpui::CursorStyle::ResizeColumn,
        };
        let id = match sash {
            PeekSash::Zone => "peek-zone-sash",
            PeekSash::Split => "peek-split-sash",
        };
        div()
            .id(id)
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .cursor(cursor)
            .children(self.sash_highlight(id, active, div().absolute().inset_0()))
            .on_hover(cx.listener(move |workbench, hovered: &bool, window, cx| {
                let Some(layout) = workbench.peek_layout_mut(kind) else { return };
                layout.hovered_sash = None;
                let delay = workbench.sash_hover_delay();
                let Some(layout) = workbench.peek_layout_mut(kind) else { return };
                layout.sash_hover = hovered.then(|| {
                    cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, |workbench, cx| {
                            if let Some(layout) = workbench.peek_layout_mut(kind) {
                                layout.hovered_sash = Some(sash);
                                cx.notify();
                            }
                        });
                    })
                });
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let Some(layout) = workbench.peek_layout_mut(kind) else { return };
                    let pointer = match sash {
                        PeekSash::Zone => f32::from(event.position.y),
                        PeekSash::Split => f32::from(event.position.x),
                    };
                    layout.sash_drag = Some((sash, pointer, size, width));
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Follows the pointer anywhere in the window while a peek sash drags.
    fn peek_sash_drag(&self, kind: PeekKind, cx: &mut Context<Self>) -> AnyElement {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, _, _, cx| {
                    moved.update(cx, |workbench, cx| workbench.drag_peek_sash(kind, f32::from(event.position.x), f32::from(event.position.y), cx));
                });
                let released = workbench.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, _, _, cx| {
                    released.update(cx, |workbench, cx| {
                        if let Some(layout) = workbench.peek_layout_mut(kind) {
                            layout.sash_drag = None;
                            cx.notify();
                        }
                    });
                });
            },
        )
        .size_0()
        .into_any_element()
    }

    /// zoneWidget.ts `_initSash` `onDidChange`: whole lines between 5 and 35 exclusive; the split view keeps the
    /// preview at least 200px and the tree at least 100px wide, and the ratio follows (`onDidSashChange`).
    pub(super) fn drag_peek_sash(&mut self, kind: PeekKind, x: f32, y: f32, cx: &mut Context<Self>) {
        let line_height = self.editors.viewport.line_height;
        let Some(layout) = self.peek_layout_mut(kind) else { return };
        let Some((sash, start, size, width)) = layout.sash_drag else { return };
        match sash {
            PeekSash::Zone => {
                let delta = ((y - start) / line_height).trunc();
                let height_in_lines = size + delta;
                if height_in_lines <= 5. || height_in_lines >= 35. || height_in_lines == layout.height_in_lines {
                    return;
                }
                layout.height_in_lines = height_in_lines;
                let (model_id, zone_id) = (layout.model_id, layout.zone_id);
                let editor = self.editors.editors.iter_mut().find(|editor| editor.model_id == model_id).expect("the peek's editor is open");
                editor.view_zones.iter_mut().find(|zone| zone.id == zone_id).expect("the peek's zone").height = height_in_lines * line_height;
            }
            PeekSash::Split => {
                let preview_width = (size + x - start).max(200.).min(width - 100.);
                layout.ratio = preview_width / width;
            }
        }
        cx.notify();
    }

    /// The file a peek previews: an open model's, else one the peek read.
    pub(super) fn peek_document<'a>(&'a self, uri: &str, read: &'a [TextDocument]) -> Option<PeekDocument<'a>> {
        if let Some(editor) = self.editors.all_editors().find(|editor| editor.document().uri_string() == uri) {
            return Some(PeekDocument::Open(editor.document()));
        }
        read.iter().find(|document| document.uri_string() == uri).map(PeekDocument::Read)
    }

    /// `createModelReference`: a file no editor has open read for the preview into `read`.
    pub(super) fn read_peek_document(&self, uri: &str, resource: &Value, read: &mut Vec<TextDocument>) {
        if self.peek_document(uri, read).is_some() {
            return;
        }
        if let Ok((_, path)) = super::host_requests::uri_parts(resource)
            && let Ok(document) = TextDocument::read(&path, &self.languages, &self.settings.lock().unwrap())
        {
            read.push(document);
        }
    }

    /// `owner`'s embedded editor in the peek's `peekViewEditor` colors.
    pub(super) fn peek_editor_view(&self, owner: PeekOwner, id: &'static str, width: f32, height: f32, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let view = div().id(id).w(px(width)).h(px(height)).flex_none().flex().overflow_hidden().relative().bg(self.color("peekViewEditor.background"));
        let Some(editor) = self.editors.peek_editor(owner) else { return view };
        let gutter_width = self.editor_metrics(editor, window).content_left();
        let gutter = div().absolute().top_0().left_0().h_full().w(px(gutter_width)).bg(self.color("peekViewEditorGutter.background"));
        view.child(gutter).child(self.embedded_code_editor(editor, window, cx))
    }

    /// The embedded editor's `hasTextFocus`.
    pub(super) fn peek_editor_focused(&self, owner: PeekOwner, window: &Window) -> bool {
        let Some(peek) = self.editors.peek_editor(owner) else { return false };
        self.editor_focus.is_focused(window) && self.editors.active().is_some_and(|editor| editor.model_id == peek.model_id)
    }

    /// The embedded editor goes with its widget (`dispose`).
    pub(super) fn drop_peek_editor(&mut self, owner: PeekOwner) {
        let Some(editor) = self.editors.remove_peek_editor(owner) else { return };
        if self.editors.zone_editor.is_some_and(|(_, id)| id == editor.model_id) {
            self.editors.zone_editor = None;
        }
        self.drop_code_editor(editor.model_id);
        self.find_editor_changed();
        self.send_host_changes();
    }
}

/// A previewed file: an open model's document, borrowed from its shared model, or one the peek read.
pub(super) enum PeekDocument<'a> {
    Open(std::cell::Ref<'a, TextDocument>),
    Read(&'a TextDocument),
}

impl std::ops::Deref for PeekDocument<'_> {
    type Target = TextDocument;

    fn deref(&self) -> &TextDocument {
        match self {
            PeekDocument::Open(document) => document,
            PeekDocument::Read(document) => document,
        }
    }
}
