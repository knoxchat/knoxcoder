// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The list that `@`, `/` and `#` open beside the caret.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, AppContext, Bounds, Context, Div, Entity, Focusable, HighlightStyle, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Role, SharedString, StatefulInteractiveElement, Styled, StyledText, UnderlineStyle, Window, accesskit::Toggled, anchored, deferred, div, point, px,
};
use knox_types::ContextProviderType;
use knox_util::clock;
use knox_view::input::doc::bare_command;
use knox_view::input::floating::{Side, panel_position};
use knox_view::input::keys::IME_SUBMIT_GUARD_MS;
use knox_view::input::mentions::{Section, SectionId, group_mentions, matched_range, shows_mention_headers, truncated_count};
use knox_view::input::slash::{group_commands, is_bookmarked, shows_command_headers};
use knox_view::input::{ItemKind, SuggestItem};
use knox_view::state::{Picker, PickerKind, Target};

use super::chips::{named_icon, path_icon};
use crate::field::{FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Said, Scroll, input_box, label, row, spinner};

const ROW: f32 = 26.;
const HEADER: f32 = 28.;
const SECTION: f32 = 20.;
/// The border and the space inside it, above and below.
const FRAME: f32 = 10.;

/// What the list keeps while it is open.
#[derive(Default)]
pub struct PickerView {
    scroll: Scroll,
    /// The keyboard went to another row, which may be out of view.
    pub reveals_choice: bool,
    /// The text box of a provider that asks for a query, with the id of the provider.
    query: Option<(String, Entity<TextField>)>,
}

fn sections(picker: &Picker) -> Vec<Section<'_>> {
    match picker.kind {
        PickerKind::Slash => group_commands(&picker.items, &picker.query),
        PickerKind::Mention | PickerKind::CodeToEdit => group_mentions(&picker.items, &picker.query, picker.submenu.is_some()),
    }
}

/// The rows in the order in which they show, which is what `selected` counts.
pub fn rows(picker: &Picker) -> Vec<&SuggestItem> {
    sections(picker).into_iter().flat_map(|section| section.items).collect()
}

/// The `@…` before the caret that is being typed.
pub fn typed_mention(text: &str, caret: usize) -> Option<Range<usize>> {
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
    (!before[at..].contains(char::is_whitespace)).then_some(at..caret)
}

fn marked(text: &str, query: &str, ui: &Ui) -> StyledText {
    let style = HighlightStyle {
        background_color: Some(fade(ui.primary(), 0.25).into()),
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(ui.primary().into()), wavy: false }),
        ..HighlightStyle::default()
    };
    StyledText::new(text.to_owned()).with_highlights(matched_range(text, query).map(|range| (range, style)))
}

impl PickerView {
    pub fn draw(&mut self, ui: &Ui, target: Target, caret: Bounds<Pixels>, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let Some(picker) = ui.state.composer.picker.as_ref() else {
            self.query = None;
            return None;
        };
        if picker.target != target {
            return None;
        }
        let is_slash = picker.kind == PickerKind::Slash;
        let sections = sections(picker);
        let has_rows = sections.iter().any(|section| !section.items.is_empty());
        let shows_headers = if is_slash { shows_command_headers(&sections) } else { shows_mention_headers(&sections, picker.submenu.is_some()) };
        let query = match &picker.query_item {
            Some(item) => Some(self.query_box(ui, item, target, window, cx)),
            None => {
                self.query = None;
                None
            }
        };
        let is_query = picker.query_item.is_some();
        let back = ui.change(move |view, window, cx| {
            if !is_query {
                return view.controller().close_submenu();
            }
            view.controller().cancel_query();
            if target == Target::EditedMessage {
                view.focus_editor_of(target, window, cx);
            }
        });
        let title = picker.query_item.as_ref().map(|item| &item.label).or(picker.submenu.as_ref().map(|submenu| &submenu.title));
        let header = title.map(|title| {
            row(8.)
                .flex_none()
                .h(px(HEADER))
                .px(px(6.))
                .border_b_1()
                .border_color(ui.border())
                .child(Button::new(ui, "back").icon(Icon::ArrowLeft, 14.).label(ui.text("mentionBack")).on_click(back))
                .child(label(title.clone()).opacity(0.8).said("title", title.clone()))
        });
        let mut height = FRAME + if header.is_some() { HEADER } else { 0. };
        let body = if let Some(query) = query {
            height += 36.;
            query
        } else if picker.loading && !has_rows {
            height += 36.;
            row(8.).p(px(8.)).child(spinner(ui, "loading", 12.)).child(ui.text("loading")).into_any_element()
        } else if !has_rows {
            height += 60.;
            let [empty, hint] = if is_slash { ["slashEmpty", "slashEmptyHint"] } else { ["mentionEmpty", "mentionEmptyHint"] };
            div().p(px(8.)).child(ui.text(empty)).child(div().pt(px(6.)).text_color(ui.muted()).child(ui.text(hint))).into_any_element()
        } else {
            let mut children = Vec::new();
            let mut index = 0;
            for section in &sections {
                if shows_headers && section.id != SectionId::Other {
                    height += SECTION;
                    let title = ui.text(section.id.label_key()).to_uppercase();
                    children.push(
                        div()
                            .flex_none()
                            .h(px(SECTION))
                            .px(px(8.))
                            .pt(px(4.))
                            .text_size(px(10.))
                            .text_color(fade(ui.muted(), 0.7))
                            .child(title)
                            .into_any_element(),
                    );
                }
                for item in &section.items {
                    height += ROW;
                    if index == picker.selected && std::mem::take(&mut self.reveals_choice) {
                        self.scroll.scroll_to_item(children.len());
                    }
                    children.push(draw_row(ui, picker, item, index, cx));
                    index += 1;
                }
            }
            if let Some(count) = truncated_count(&picker.items) {
                height += ROW;
                let note = ui.text_with("mentionTruncated", &[("count", &count)]);
                children.push(
                    div().flex_none().px(px(8.)).pt(px(4.)).pb(px(6.)).text_size(px(11.)).text_color(fade(ui.foreground(), 0.7)).child(note).into_any_element(),
                );
            }
            self.scroll
                .area(ui, "rows")
                .role(Role::ListBox)
                .aria_label(ui.text(if is_slash { "slashListbox" } else { "mentionListbox" }))
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(children)
                .into_any_element()
        };
        let viewport = window.viewport_size();
        let place = panel_position(
            (caret.left().into(), caret.top().into(), caret.bottom().into()),
            (viewport.width.into(), viewport.height.into()),
            f64::from(height),
        );
        let (corner, edge) = match place.side {
            // From the caret, because the height is only an estimate.
            Side::Above => (Anchor::BottomLeft, caret.top() - px(6.)),
            Side::Below => (Anchor::TopLeft, px(place.top as f32)),
        };
        let list = div()
            .id("picker")
            .occlude()
            .flex()
            .flex_col()
            .w(px(place.width as f32))
            .max_h(px(place.max_height as f32))
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(ui.border())
            .bg(ui.first(&["quickInput.background", "editorSuggestWidget.background"], if ui.kind.is_light() { 0xffffff } else { 0x222222 }))
            .text_color(ui.first(&["editor.foreground"], 0xcccccc))
            .text_size(px(12.))
            .shadow_lg()
            // The text keeps the focus.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(header)
            .child(body);
        let place = anchored().anchor(corner).position(point(px(place.left as f32), edge)).snap_to_window_with_margin(px(8.));
        Some(deferred(place.child(list)).with_priority(2).into_any_element())
    }

    fn query_box(&mut self, ui: &Ui, item: &SuggestItem, target: Target, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        if self.query.as_ref().is_none_or(|(id, _)| *id != item.id) {
            let hint = SharedString::from(item.description.clone().unwrap_or_default());
            let field = cx.new(|cx| {
                TextField::new(
                    FieldOptions::lines(if hint.is_empty() { item.label.clone().into() } else { hint.clone() }, (1, 6)),
                    FieldStyle::of(ui, 12.),
                    window,
                    cx,
                )
            });
            let (own, view, controller) = (field.downgrade(), ui.view.clone(), ui.controller.clone());
            field.update(cx, |field, cx| {
                field.set_placeholder(hint, cx);
                field.on_key = Some(std::rc::Rc::new(move |event, window, cx| {
                    let is_enter = event.keystroke.key == "enter";
                    let Some((text, composed_at)) = own.upgrade().map(|field| (field.read(cx).text().to_owned(), field.read(cx).composed_at)) else {
                        return false;
                    };
                    if is_enter && composed_at.is_some_and(|at| clock::now_ms() < at + IME_SUBMIT_GUARD_MS) {
                        return true;
                    }
                    match event.keystroke.key.as_str() {
                        "enter" if !event.keystroke.modifiers.shift => controller.submit_query(&text),
                        "escape" => controller.cancel_query(),
                        _ => return false,
                    }
                    if target == Target::EditedMessage {
                        // An error means that the view has closed.
                        _ = view.update(cx, |view, cx| view.focus_editor_of(target, window, cx));
                    }
                    true
                }));
            });
            let focus = field.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
            self.query = Some((item.id.clone(), field));
        }
        let field = self.query.as_ref().map(|(_, field)| input_box(ui, field, window, cx));
        // A click into it is for the field, not for the list around it.
        div().p(px(2.)).children(field).into_any_element()
    }
}

/// A small button at the end of a row, which shows on the row under the mouse and on the chosen one.
fn row_button(ui: &Ui, id: &'static str, icon: Icon, size: f32, title: SharedString, shows: bool) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(title.clone())
        .flex_none()
        .px(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .when(!shows, |button| button.hidden())
        .hover(|style| style.bg(fade(ui.primary(), 0.2)))
        .tooltip(tooltip(title))
        .child(icon.draw(size, ui.accent()))
}

fn draw_row(ui: &Ui, picker: &Picker, item: &SuggestItem, index: usize, cx: &App) -> AnyElement {
    let is_selected = index == picker.selected;
    let is_command = item.kind == Some(ItemKind::SlashCommand);
    let path = [item.query.as_deref(), Some(&item.id), Some(&item.label)].into_iter().flatten().find(|text| !text.is_empty()).unwrap_or_default();
    let icon = if item.is_path() {
        path_icon(ui, path, item.is_folder(), 16., cx)
    } else {
        let icon = match item.kind {
            Some(ItemKind::Action) => Icon::Plus,
            _ => named_icon(
                &[item.icon.as_deref(), Some(&item.id), item.provider_title.as_deref()],
                if is_command { Icon::ScrollText } else { Icon::AddContext },
            ),
        };
        icon.draw(16., ui.accent()).into_any_element()
    };
    let detail = item.description.as_deref().filter(|text| !text.is_empty() && !(item.is_path() && text.to_lowercase() == item.label.to_lowercase()));
    let detail =
        detail.map(|text| div().flex_none().max_w(gpui::relative(0.55)).truncate().text_size(px(11.)).opacity(0.65).child(marked(text, &picker.query, ui)));
    let star = is_command.then(|| {
        let name = bare_command(if item.id.is_empty() { &item.label } else { &item.id }).to_owned();
        let is_marked = is_bookmarked(&ui.state.settings.bookmarked_commands, &name);
        let title = ui.text(if is_marked { "slashUnbookmark" } else { "slashBookmark" });
        row_button(ui, "bookmark", Icon::Bookmark, 12., title, is_selected || is_marked)
            .aria_toggled(Toggled::from(is_marked))
            .when(!is_marked, |star| star.opacity(0.6))
            .on_click(ui.act(move |controller| controller.toggle_bookmark(&name)))
    });
    let opens = item.is_openable().then(|| {
        let path = path.to_owned();
        row_button(ui, "open", Icon::SquarePen, 14., ui.text("mentionOpenFile"), is_selected)
            .on_click(ui.act(move |controller| controller.show_file(&path, None)))
    });
    let has_submenu = item.kind == Some(ItemKind::ContextProvider) && item.provider_type == Some(ContextProviderType::Submenu);
    let title =
        [item.description.as_deref(), Some(&item.id), Some(&item.label)].into_iter().flatten().find(|text| !text.is_empty()).unwrap_or_default().to_owned();
    let (hovered, chosen) = (ui.controller.clone(), item.clone());
    row(6.)
        .id(("row", index))
        .role(Role::ListBoxOption)
        .aria_label(item.label.clone())
        .aria_selected(is_selected)
        .flex_none()
        .w_full()
        .h(px(ROW))
        .px(px(8.))
        .rounded(px(4.))
        .cursor_pointer()
        .when(is_selected, |row| row.bg(fade(ui.primary(), 0.15)))
        .when_some(ui.contrast_border().filter(|_| is_selected), |row, color| row.border_1().border_color(color))
        .tooltip(tooltip(title))
        .on_hover(move |is_over, _, _| {
            if *is_over {
                hovered.store.update_if(|state| {
                    let selected = state.composer.picker.as_mut().map(|picker| std::mem::replace(&mut picker.selected, index));
                    selected.is_some_and(|before| before != index)
                });
            }
        })
        .on_click(ui.act(move |controller| controller.choose(&chosen)))
        .child(div().flex_none().size(px(16.)).child(icon))
        .child(div().flex_1().min_w_0().truncate().when(is_selected, |label| label.text_color(ui.accent())).child(marked(&item.label, &picker.query, ui)))
        .children(detail)
        .children(star)
        .children(has_submenu.then(|| Icon::ChevronRight.draw(12., fade(ui.foreground(), 0.6))))
        .children(opens)
        .into_any_element()
}
