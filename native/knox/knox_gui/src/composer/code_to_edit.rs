// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files and parts of files that Edit mode changes, and the list that adds more.

use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px, rgb,
};
use knox_util::js;
use knox_util::uri;
use knox_view::input::SuggestItem;
use knox_view::input::mentions::last_path_parts;
use knox_view::language;
use knox_view::state::{ChatMode, CodeToEdit as Entry};

use super::chips::path_icon;
use crate::code::{Code, draw_code};
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::fade;
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Choice, column, input_box, label, menu, row, spacer};

/// The text box of the list, while it is open.
struct Search {
    field: Entity<TextField>,
    selected: usize,
    _events: Subscription,
}

#[derive(Default)]
pub struct CodeToEdit {
    /// The entries whose code shows.
    open: HashSet<usize>,
    search: Option<Search>,
}

fn uri_of(hit: &SuggestItem) -> &str {
    hit.query.as_deref().filter(|query| !query.is_empty()).unwrap_or(&hit.id)
}

/// `main.rs (3 - 9)`. The second is whether its code can show; at a place where something is inserted there is none.
fn title(ui: &Ui, entry: &Entry) -> (SharedString, bool) {
    let name = uri::basename(&entry.filepath);
    match entry.range.map(|range| (range.start.line + 1, range.end.line + 1)) {
        None => (name.into(), true),
        Some((start, end)) if start == end => (format!("{name} - {}", ui.text_with("insertingAtLine", &[("line", &start)])).into(), false),
        Some((start, end)) => (format!("{name} ({start} - {end})").into(), true),
    }
}

/// Files that stay from Edit mode while the chat is in another one.
pub fn chips(ui: &Ui) -> Option<AnyElement> {
    let state = &ui.state;
    if state.chat.mode == ChatMode::Edit || state.edit.code.is_empty() {
        return None;
    }
    let chip = |(index, entry): (usize, &Entry)| {
        let name = SharedString::from(uri::basename(&entry.filepath));
        row(2.)
            .id(("code-chip", index))
            .role(Role::Label)
            .aria_label(name.clone())
            .px(px(6.))
            .py(px(2.))
            .rounded_full()
            .text_size(px(12.))
            .text_color(ui.accent())
            .child(label(name))
            .child(Button::new(ui, "remove").icon(Icon::X, 12.).title(ui.text("delete")).on_click(ui.act(move |controller| remove(controller, index))))
    };
    Some(row(4.).flex_wrap().px(px(8.)).children(state.edit.code.iter().enumerate().map(chip).collect::<Vec<_>>()).into_any_element())
}

fn remove(controller: &knox_view::controller::Controller, index: usize) {
    controller.store.update_if(|state| {
        let is_there = index < state.edit.code.len();
        if is_there {
            state.edit.code.remove(index);
        }
        is_there
    });
}

impl CodeToEdit {
    pub fn draw(&mut self, ui: &Ui, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let code = &ui.state.edit.code;
        let is_adding = ui.state.composer.add_file_open;
        let name = if code.is_empty() { ui.text("editCode") } else { ui.text_with("editCodeItems", &[("count", &code.len())]) };
        let controller = ui.controller.clone();
        let all = ui.text("addAllOpenFiles");
        let split = row(0.)
            .flex_none()
            .child(
                Button::new(ui, "add-file")
                    .icon(Icon::Plus, 12.)
                    .label(ui.text("addFile"))
                    .title(ui.text("addFileToEdit"))
                    .text_size(10.)
                    .on_click(ui.act(|controller| controller.find_files_to_edit(""))),
            )
            .child(div().w(px(1.)).h(px(12.)).bg(fade(ui.primary(), 0.5)))
            .child(
                menu(ui, "add-file-menu", Button::new(ui, "more").icon(Icon::ArrowDown, 12.).title(all.clone()), move || {
                    let add = move |_: &mut Window, _: &mut gpui::App| _ = controller.run(|this| async move { this.add_open_files_to_edit().await });
                    vec![Choice::new(all, add).into()]
                })
                .above()
                .at_end(),
            );
        let head = row(6.)
            .px(px(8.))
            .py(px(4.))
            .text_size(px(12.))
            .text_color(ui.accent())
            .child(label(name.clone()).id("title").role(Role::Heading).aria_label(name))
            .child(spacer())
            .child(split);
        let rows: Vec<_> = code.iter().enumerate().map(|(index, entry)| self.entry(ui, index, entry, keys, cx)).collect();
        let list = (!rows.is_empty()).then(|| {
            column(0.)
                .id("code-to-edit-list")
                .role(Role::List)
                .aria_label(ui.text("editCode"))
                .mb(px(6.))
                .max_h(window.viewport_size().height * 0.4)
                .overflow_y_scroll()
                .children(rows)
        });
        let first = (code.is_empty() && !is_adding).then(|| {
            row(0.).justify_center().py(px(4.)).child(
                Button::new(ui, "add-first")
                    .icon(Icon::Plus, 14.)
                    .label(ui.text("addFileToEdit"))
                    .on_click(ui.act(|controller| controller.find_files_to_edit(""))),
            )
        });
        if !is_adding {
            self.search = None;
        }
        let search = is_adding.then(|| self.search(ui, window, cx));
        column(0.)
            .id("code-to-edit")
            .mx(px(8.))
            .mt(px(4.))
            .p(px(4.))
            .rounded_t(px(6.))
            .bg(ui.color("editor.background"))
            .child(head)
            .children(list)
            .children(first)
            .children(search)
            .into_any_element()
    }

    fn entry(&self, ui: &Ui, index: usize, entry: &Entry, keys: &mut Keys, cx: &Context<KnoxView>) -> AnyElement {
        let (name, can_open) = title(ui, entry);
        let is_open = can_open && self.open.contains(&index);
        let toggle = move |view: &mut KnoxView| {
            let open = &mut view.composer.code_to_edit.open;
            if !open.remove(&index) {
                open.insert(index);
            }
        };
        let workspace = ui.controller.workspace();
        let dirs = if workspace.is_empty() { Vec::new() } else { vec![workspace] };
        let controller = ui.controller.clone();
        let opened = entry.clone();
        let red = if ui.kind.is_light() { rgb(0xb91c1c) } else { rgb(0xf87171) };
        let hides = |element: gpui::Div| element.invisible().group_hover("entry", |style| style.visible());
        let main = row(4.)
            .flex_1()
            .child(path_icon(ui, &entry.filepath, false, 18., cx))
            .child(
                div()
                    .id("name")
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .tab_index(0)
                    .min_w_0()
                    .truncate()
                    .hover(|style| style.underline())
                    .focus_visible(|style| style.underline())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        controller.open_code_to_edit(&opened);
                    })
                    .child(name),
            )
            .child(hides(label(last_path_parts(&entry.filepath, &dirs, 2)).flex_1().opacity(0.6)));
        let chevron = can_open.then(|| {
            let icon = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
            Button::new(ui, "show")
                .icon(icon, 16.)
                .title(ui.text(if is_open { "hide" } else { "show" }))
                .expanded(is_open)
                .on_click(ui.change(move |view, _, _| toggle(view)))
        });
        let cross = Button::new(ui, "remove").color(red).icon(Icon::X, 16.).title(ui.text("delete")).on_click(ui.change(move |view, _, _| {
            // The others move up, so their numbers say nothing any more.
            view.composer.code_to_edit.open.clear();
            remove(view.controller(), index);
        }));
        let line = row(6.)
            .id("line")
            .px(px(8.))
            .py(px(2.))
            .rounded(px(4.))
            .text_size(px(12.))
            .hover(|style| style.bg(fade(ui.primary(), 0.2)))
            .when(is_open, |line| line.bg(fade(ui.primary(), 0.2)))
            .when(can_open, |line| line.cursor_pointer().on_click(ui.change(move |view, _, _| toggle(view))))
            .child(main)
            .child(row(0.).flex_none().children(chevron).child(cross));
        let code = entry.contents.as_deref().filter(|_| is_open).map(|contents| {
            let code = Code {
                key: &format!("code-to-edit:{index}"),
                language: language::of_file(&entry.filepath).unwrap_or_default(),
                path: Some(&entry.filepath),
                code: contents,
                ..Code::default()
            };
            div().mx(px(4.)).mt(px(4.)).child(draw_code(ui, keys, &code, cx))
        });
        column(0.).id(("code", index)).group("entry").role(Role::ListItem).flex_none().child(line).children(code).into_any_element()
    }

    fn search(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let search = self.search.get_or_insert_with(|| {
            let hint = ui.text("enterSearchFile");
            let field = cx.new(|cx| TextField::new(FieldOptions::line(hint.clone()), FieldStyle::of(ui, 12.), window, cx));
            let view = cx.weak_entity();
            field.update(cx, |field, cx| {
                field.set_placeholder(hint, cx);
                field.on_key = Some(std::rc::Rc::new(move |event, _, cx| {
                    let key = event.keystroke.key.as_str();
                    // An error means that the view has closed.
                    matches!(key, "up" | "down") && view.update(cx, |view, cx| view.move_in_files(key == "down", cx)).unwrap_or(false)
                }));
            });
            let events = cx.subscribe_in(&field, window, |view, field, event, _, cx| match event {
                FieldEvent::Changed if !field.read(cx).is_composing() => view.controller().find_files_to_edit(field.read(cx).text()),
                FieldEvent::Enter => {
                    let typed = js::trim(field.read(cx).text()).to_owned();
                    let selected = view.composer.code_to_edit.search.as_ref().map_or(0, |search| search.selected);
                    let hit = view.controller().store.read(|state| state.composer.add_file_hits.get(selected).map(|hit| uri_of(hit).to_owned()));
                    view.add_file(hit.unwrap_or(typed), cx);
                }
                FieldEvent::Escape => _ = view.controller().close_add_file(),
                _ => {}
            });
            let focus = field.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
            Search { field, selected: 0, _events: events }
        });
        let hits = &ui.state.composer.add_file_hits;
        search.selected = search.selected.min(hits.len().saturating_sub(1));
        let selected = search.selected;
        let rows = hits.iter().enumerate().map(|(index, hit)| {
            let uri = uri_of(hit).to_owned();
            let chosen = ui.first(&["list.activeSelectionBackground", "list.hoverBackground"], 0x04395e);
            row(6.)
                .id(("hit", index))
                .role(Role::ListBoxOption)
                .aria_label(hit.label.clone())
                .aria_selected(index == selected)
                .flex_none()
                .px(px(8.))
                .py(px(4.))
                .cursor_pointer()
                .when(index == selected, |row| row.bg(chosen))
                .hover(move |style| style.bg(chosen))
                .on_click(ui.change(move |view, _, cx| view.add_file(uri.clone(), cx)))
                .child(path_icon(ui, uri_of(hit), false, 16., cx))
                .child(label(hit.label.clone()).flex_none().max_w(gpui::relative(0.6)))
                .children(hit.description.clone().map(|text| label(text).flex_1().text_color(ui.muted())))
        });
        let rows: Vec<_> = rows.collect();
        let is_empty = rows.is_empty() && !ui.state.composer.add_file_query.is_empty();
        let list = (!rows.is_empty()).then(|| {
            column(0.)
                .id("files")
                .role(Role::ListBox)
                .aria_label(ui.text("addFileToEdit"))
                .max_h(px(240.))
                .overflow_y_scroll()
                .mt(px(4.))
                .border_1()
                .border_color(ui.border())
                .rounded(px(4.))
                .text_size(px(12.))
                .children(rows)
        });
        let close = Button::new(ui, "close").icon(Icon::X, 14.).title(ui.text("close")).on_click(ui.act(|controller| _ = controller.close_add_file()));
        let none = is_empty
            .then(|| div().id("no-files").role(Role::Status).aria_label(ui.text("noResults")).py(px(4.)).text_size(px(12.)).child(ui.text("noResults")));
        column(0.)
            .id("add-file-list")
            .px(px(8.))
            .pt(px(4.))
            .pb(px(8.))
            .child(row(4.).child(div().flex_1().min_w_0().child(input_box(ui, &search.field, window, cx))).child(close))
            .children(list)
            .children(none)
            .into_any_element()
    }
}

impl KnoxView {
    fn move_in_files(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let count = self.controller().store.read(|state| state.composer.add_file_hits.len());
        let Some(search) = self.composer.code_to_edit.search.as_mut().filter(|_| count > 0) else { return false };
        search.selected = (search.selected + if down { 1 } else { count - 1 }) % count;
        cx.notify();
        true
    }

    /// The list stays open for more files.
    fn add_file(&mut self, uri: String, cx: &mut Context<Self>) {
        if uri.is_empty() {
            return;
        }
        if let Some(search) = &mut self.composer.code_to_edit.search {
            search.selected = 0;
            search.field.update(cx, |field, cx| field.set_text("", cx));
        }
        let controller = self.controller();
        controller.store.update(|state| state.composer.add_file_hits.retain(|hit| uri_of(hit) != uri));
        controller.run(|this| async move {
            this.add_files_to_edit(&[uri]).await;
            if this.store.read(|state| state.composer.add_file_open) {
                this.find_files_to_edit("");
            }
        });
    }
}
