// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints as cards, which can be searched, selected, restored and deleted (`checkpoints/list.ts`).

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px, relative,
};
use knox_view::checkpoints::Node;
use knox_view::checkpoints::list::{ListRow, ListView};

use super::Checkpoints;
use super::fields::FieldId;
use super::graph_bar::workspace_select;
use super::kit::{Hue, Rows, card_color, count, heading, input_color, note, search_box, separator, show, waiting};
use crate::icons::Icon;
use crate::look::{Look, fade, mix, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, check, column, dialog, focus_ring, keys, label, row, spinner};

const PALETTE_KEYS: &str = if cfg!(target_os = "macos") { "Shift Cmd P" } else { "Shift Ctrl P" };

#[derive(Default)]
pub(super) struct ListPage {
    rows: Rows,
    /// The card that was scrolled to.
    shown: Option<String>,
    query: String,
}

impl Checkpoints {
    pub(super) fn draw_list(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.checkpoints;
        let view = &state.list;
        if view.shows_loading() {
            return waiting(ui, "list-loading", ui.text("loadingCheckpoints"));
        }
        let header = self.draw_list_header(ui, view, window, cx);
        let has_nothing = view.nodes.is_empty() || view.rows.is_empty() && view.query.trim().is_empty();
        let content = if has_nothing {
            column(0.)
                .id("empty-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(8.))
                .child(no_checkpoints(ui))
                .child(footer(ui))
                .into_any_element()
        } else {
            self.draw_cards(ui, view)
        };
        let dialog = view.asks_delete.then(|| delete_dialog(ui, view));
        column(0.)
            .size_full()
            .child(header)
            .when(!has_nothing && !view.rows.is_empty(), |page| page.child(actions(ui, view, self.width)))
            .child(content)
            .children(dialog)
            .into_any_element()
    }

    fn draw_list_header(&mut self, ui: &Ui, view: &ListView, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let state = &ui.state.checkpoints;
        let is_on = !view.shows_all_sessions;
        let session = Button::new(ui, "this-session")
            .kind(if is_on { ButtonKind::Filled } else { ButtonKind::Outlined })
            .label(ui.text("thisSession"))
            .selected(is_on)
            .on_click(ui.act(|controller| _ = controller.run(|this| async move { this.toggle_this_session().await })));
        let shown = show(ui, &view.count_label());
        let head = row(8.)
            .flex_wrap()
            .justify_between()
            .child(heading("list-title", ui.text("checkpoints"), 16.))
            .child(row(8.).flex_wrap().child(session).child(count(ui, shown.clone()).said("list-count", shown).role(Role::Status)));
        let field = self.fields.show(ui, FieldId::ListSearch, ui.text("searchByDescriptionOrId"), &view.query, window, cx);
        let clear = (!view.query.is_empty()).then(|| {
            let clear = Button::new(ui, "clear-search").color(ui.muted()).icon(Icon::X, 14.).title(ui.text("clear"));
            let clear = clear.on_click(ui.change(|view, window, cx| {
                view.controller().search_checkpoints("");
                view.checkpoints.fields.focus(FieldId::ListSearch, window, cx);
            }));
            div().absolute().right(px(4.)).top_0().bottom_0().flex().items_center().child(clear)
        });
        let search = div().flex().w_full().child(search_box(ui, &field, window, cx).children(clear));
        let folders = (state.folders.len() > 1).then(|| {
            let name = div().flex_none().text_size(px(12.)).child(ui.text("checkpointWorkspaceFolder"));
            row(8.).child(name).child(div().flex_1().min_w_0().child(workspace_select(ui)))
        });
        let pick = state.pick.is_some().then(|| note(ui, "pick", ui.text("selectCheckpointToCompare")).role(Role::Status).text_size(px(12.)));
        column(8.).flex_none().w_full().p(px(8.)).child(head).child(search).children(folders).children(pick)
    }

    fn draw_cards(&mut self, ui: &Ui, view: &ListView) -> AnyElement {
        let is_searched = self.list.query != view.query;
        if is_searched {
            self.list.query.clone_from(&view.query);
        }
        let count = view.rows.len();
        // The button that loads more and the footer scroll with the cards.
        self.list.rows.set(&view.rows, 1 + usize::from(view.has_more), is_searched);
        if self.list.shown != view.focused {
            self.list.shown.clone_from(&view.focused);
            let is_focused = |row: &ListRow| matches!(row, ListRow::Card(node) if Some(&view.nodes[*node].id) == view.focused.as_ref());
            if let Some(row) = view.rows.iter().position(is_focused) {
                self.list.rows.list.scroll_to_reveal_item(row);
            }
        }
        let (own, width) = (ui.clone(), self.width - 16.);
        let draw = move |index: usize, _: &mut Window, _: &mut App| {
            let view = &own.state.checkpoints.list;
            let content = match view.rows.get(index) {
                Some(ListRow::Head { section, count }) => section_head(&own, index, own.text(section.label_key()), show(&own, &ListRow::count_label(*count))),
                Some(ListRow::Card(node)) => draw_card(&own, index, &view.nodes[*node], width).into_any_element(),
                None if index == count && view.has_more => load_more(&own, view),
                None => footer(&own).into_any_element(),
            };
            div().w_full().px(px(8.)).pb(px(8.)).child(content).into_any_element()
        };
        self.list.rows.draw(ui, "cards", draw).role(Role::List).aria_label(ui.text("checkpoints")).into_any_element()
    }
}

fn section_head(ui: &Ui, index: usize, name: SharedString, total: SharedString) -> AnyElement {
    let total = badge(ui, None, total, BadgeKind::Outline);
    column(8.)
        .pt(px(if index == 0 { 8. } else { 16. }))
        .child(row(8.).justify_between().child(heading(("section", index), name, 13.)).child(total))
        .child(separator(ui))
        .into_any_element()
}

fn load_more(ui: &Ui, view: &ListView) -> AnyElement {
    let text = ui.text(if view.is_loading_more { "loadingCheckpoints" } else { "loadMoreCheckpoints" });
    let more = Button::new(ui, "load-more").kind(ButtonKind::Outlined).label(text).disabled(view.is_loading_more);
    let more = more.on_click(ui.act(|controller| _ = controller.run(|this| async move { this.load_checkpoint_list(true).await })));
    row(0.).justify_center().pt(px(8.)).child(more).into_any_element()
}

fn footer(ui: &Ui) -> Div {
    let icon = div().flex_none().child(Icon::Info.draw(14., ui.muted()));
    div().flex().gap(px(8.)).py(px(8.)).text_size(px(12.)).child(icon).child(note(ui, "saved-in", ui.text("checkpointDataSavedIn")).flex_1())
}

fn no_checkpoints(ui: &Ui) -> Div {
    let state = &ui.state.checkpoints;
    let folder = state.active_folder.as_ref().or(state.folders.first().map(|folder| &folder.path));
    let name = folder.map(|path| path.split(['/', '\\']).rfind(|part| !part.is_empty()).unwrap_or(path).to_owned());
    let lead = ui.text(if name.is_some() { "noCheckpointsForWorkspace" } else { "checkpointsAutoCreated" });
    let mark = div().flex().flex_none().items_center().justify_center().size(px(64.)).rounded_full().bg(input_color(ui));
    let create = format!("→ \"{}\"", ui.text("createCheckpoint"));
    column(12.)
        .items_center()
        .py(px(40.))
        .px(px(8.))
        .text_center()
        .text_size(px(13.))
        .child(mark.child(Icon::Archive.draw(32., ui.muted())))
        .child(heading("no-checkpoints", ui.text("noCheckpointsFound"), 16.))
        .child(note(ui, "lead", lead).max_w(px(448.)))
        .child(row(6.).flex_wrap().justify_center().text_color(ui.muted()).child(keys(ui, PALETTE_KEYS)).child(create))
        .children(name.map(|name| note(ui, "workspace", format!("{}: {name}", ui.text("currentWorkspace")))))
}

/// The buttons that stay above the cards.
fn actions(ui: &Ui, view: &ListView, width: f32) -> Div {
    let button = |id: &'static str, icon: Icon, text: SharedString, title: SharedString, least: f32| {
        let button = Button::new(ui, id).kind(ButtonKind::Outlined).icon(icon, 14.).name(text.clone()).title(title);
        if width >= least { button.label(text) } else { button }
    };
    let selected = view.selected_count();
    let badge = (selected > 0).then(|| badge(ui, Some(Icon::Check), selected.to_string().into(), BadgeKind::Secondary));
    let bar = row(8.)
        .flex_none()
        .justify_between()
        .px(px(8.))
        .py(px(6.))
        .border_b_1()
        .border_color(fade(ui.border(), 0.4))
        .child(row(4.).flex_none().children(badge));
    if !view.is_selecting {
        let select = button("select", Icon::CheckSquare, ui.text("select"), ui.text("selectMultipleCheckpoints"), 330.);
        return bar.child(select.on_click(ui.act(|controller| controller.set_selecting_checkpoints(true))));
    }
    let count: &dyn std::fmt::Display = &selected;
    let delete = ui.text_with("deleteCount", &[("count", count)]);
    let delete = button("delete-selected", Icon::Trash2, delete, ui.text_with("deleteSelectedCheckpoints", &[("count", count)]), 330.);
    let delete = if width < 330. { delete.label(format!("({selected})")) } else { delete };
    let all = button("select-all", Icon::CheckSquare, ui.text("selectAll"), ui.text("selectAllCheckpoints"), 460.);
    let clear = button("clear", Icon::Square, ui.text("clear"), ui.text("clearAllSelections"), 460.);
    let compare = button("compare", Icon::GitCompare, ui.text("compare"), ui.text("compareTwoCheckpoints"), 330.).disabled(selected != 2);
    let exit = button("exit", Icon::X, ui.text("exit"), ui.text("exitSelectionMode"), 330.).kind(ButtonKind::Plain);
    let group = row(4.)
        .flex_wrap()
        .justify_end()
        .child(all.on_click(ui.act(|controller| controller.select_all_checkpoints())))
        .child(clear.on_click(ui.act(|controller| controller.clear_selected_checkpoints())))
        .child(compare.on_click(ui.act(|controller| _ = controller.run(|this| async move { this.compare_selected_checkpoints().await }))))
        .child(delete.color(Hue::Red.color(ui)).disabled(selected == 0).on_click(ui.act(|controller| controller.ask_delete_checkpoints(None))))
        .child(exit.on_click(ui.act(|controller| controller.set_selecting_checkpoints(false))));
    bar.child(group)
}

fn delete_dialog(ui: &Ui, view: &ListView) -> AnyElement {
    let controller = ui.controller.clone();
    let [count, what, warning] = view.delete_question().map(|text| show(ui, &text));
    let delete = ui.act(|controller| _ = controller.run(|this| async move { this.confirm_delete_checkpoints().await }));
    dialog(ui, "list-delete", move |_, _| controller.cancel_delete_checkpoints())
        .width(448.)
        .title(ui.text("deleteCheckpoints"))
        .child(note(ui, "delete-question", format!("{count} {what}? {warning}")).text_size(px(13.)))
        .button(
            Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancel")).on_click(ui.act(|controller| controller.cancel_delete_checkpoints())),
        )
        .button(Button::new(ui, "delete").kind(ButtonKind::Danger).label(ui.text("deleteAction")).on_click(delete))
        .into_any_element()
}

/// The kinds of a badge.
#[derive(Clone, Copy, PartialEq)]
enum BadgeKind {
    Filled,
    Secondary,
    Outline,
    Good,
}

/// A fact about a checkpoint, in a box.
fn badge(look: &Look, icon: Option<Icon>, text: SharedString, kind: BadgeKind) -> Div {
    let clear = fade(look.border(), 0.);
    let good = Hue::Green.color(look);
    let (ground, color, edge) = match kind {
        BadgeKind::Filled => (look.fill(), look.on_fill(), clear),
        BadgeKind::Secondary => {
            (look.first(&["button.secondaryBackground"], 0x313131), look.first(&["button.secondaryForeground", "foreground"], 0xcccccc), clear)
        }
        BadgeKind::Outline => (clear, look.foreground(), look.border()),
        BadgeKind::Good => (fade(good, 0.14), good, fade(good, 0.32)),
    };
    let edge: Rgba = look.contrast_border().unwrap_or(edge);
    row(4.)
        .flex_none()
        .max_w_full()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(6.))
        .border_1()
        .border_color(edge)
        .bg(ground)
        .text_color(color)
        .text_size(px(11.))
        .line_height(relative(1.4))
        .children(icon.map(|icon| icon.draw(12., color)))
        .child(label(text))
}

fn badges(ui: &Ui, view: &ListView, node: &Node) -> Div {
    let is_copied = view.copied.as_ref() == Some(&node.id);
    let (text, title, kind) = if is_copied {
        (ui.text("copied"), "copiedToClipboard", BadgeKind::Good)
    } else {
        (node.badge_id().to_owned().into(), "clickToCopyId", BadgeKind::Outline)
    };
    let id = node.id.clone();
    let hover = input_color(ui);
    let copy = badge(ui, Some(Icon::Hash), text.clone(), kind)
        .id("copy-id")
        .role(Role::Button)
        .aria_label(format!("{text}, {}", ui.text(title)))
        .tab_index(0)
        .cursor_pointer()
        .hover(move |copy| if is_copied { copy } else { copy.bg(hover) })
        .tooltip(tooltip(ui.text(title)))
        .on_click(ui.act(move |controller| controller.copy_checkpoint_id(&id)));
    let said = |id: &'static str, icon: Icon, text: SharedString, kind: BadgeKind| badge(ui, Some(icon), text.clone(), kind).said(id, text);
    let tags = node.tags.iter().enumerate().map(|(index, tag)| {
        let tag = SharedString::from(tag.clone());
        badge(ui, Some(Icon::Tag), tag.clone(), BadgeKind::Outline)
            .said(("tag", index), format!("{}: {tag}", ui.text("tags")))
            .tooltip(tooltip(ui.text("tags")))
    });
    let role = node.message.as_ref().filter(|message| !message.role.is_empty()).map(|message| {
        let is_user = message.role == "user";
        if is_user { said("role", Icon::User, ui.text("user"), BadgeKind::Filled) } else { said("role", Icon::Bot, ui.text("ai"), BadgeKind::Secondary) }
    });
    let changes = &node.file_changes;
    let files = (node.file_count() > 0).then(|| {
        let stat = |sign: char, count: u32, hue: Hue| {
            (count > 0).then(|| div().font_weight(FontWeight::MEDIUM).text_color(hue.color(ui)).child(format!("{sign}{count}")))
        };
        let told = ui.text_with("fileStatsTooltip", &[("created", &changes.added), ("modified", &changes.modified), ("deleted", &changes.deleted)]);
        badge(ui, Some(Icon::File), node.file_count().to_string().into(), BadgeKind::Outline)
            .children(stat('+', changes.added, Hue::Green))
            .children(stat('~', changes.modified, Hue::Yellow))
            .children(stat('-', changes.deleted, Hue::Red))
            .said("files", told.clone())
            .tooltip(tooltip(told))
    });
    row(6.)
        .flex_wrap()
        .child(said("age", Icon::Calendar, show(ui, &node.list_age()), BadgeKind::Secondary))
        .child(focus_ring(ui, copy))
        .when(node.is_pinned, |badges| badges.child(said("pinned", Icon::Pin, ui.text("pinned"), BadgeKind::Outline)))
        .children(tags)
        .children(role)
        .children(files)
}

fn card_actions(ui: &Ui, node: &Node, width: f32) -> Div {
    let state = &ui.state.checkpoints;
    let button = |id: &'static str, icon: Icon, text: SharedString, title: SharedString, hue: Hue| {
        let button = Button::new(ui, id).kind(ButtonKind::Outlined).color(hue.color(ui)).icon(icon, 14.).name(text.clone()).title(title);
        // The main one keeps its text the longest.
        if width >= if hue == Hue::Cyan { 288. } else { 352. } { button.label(text) } else { button }
    };
    let (pin_id, id, is_pinned) = (node.id.clone(), node.id.clone(), node.is_pinned);
    let (pin, pin_title) = if is_pinned { ("unpinCheckpoint", "unpinCheckpointTooltip") } else { ("pinCheckpoint", "pinCheckpointTooltip") };
    let pin = button("pin", Icon::Pin, ui.text(pin), ui.text(pin_title), if is_pinned { Hue::Text } else { Hue::Yellow });
    let pin = pin.selected(is_pinned).on_click(ui.act(move |controller| {
        let id = pin_id.clone();
        controller.run(move |this| async move { this.pin_checkpoint(&id, !is_pinned).await });
    }));
    let restore = |rewinds_memory: bool| {
        let id = node.id.clone();
        ui.act(move |controller| {
            let id = id.clone();
            controller.run(move |this| async move { this.open_restore_preview(&id, rewinds_memory).await });
        })
    };
    let is_loading = state.details.as_ref().is_some_and(|details| details.id == node.id && details.details.is_none());
    let details = if is_loading {
        let text = ui.text("loading");
        Button::new(ui, "details").kind(ButtonKind::Outlined).picture(spinner(ui, "loading-details", 14.)).title(text).disabled(true)
    } else {
        button("details", Icon::Info, ui.text("details"), ui.text("details"), Hue::Blue).on_click(ui.act(move |controller| {
            let id = id.clone();
            controller.run(move |this| async move { this.open_checkpoint_details(&id).await });
        }))
    };
    let memory = format!("{}\n{}", ui.text("restoreWithMemory"), ui.text("restoreWithMemoryTooltip"));
    let memory = button("restore-memory", Icon::Brain, ui.text("restoreWithMemoryShort"), memory.into(), Hue::Purple).name(ui.text("restoreWithMemory"));
    let deleted = node.id.clone();
    let delete = button("delete", Icon::Trash2, ui.text("deleteAction"), ui.text("deleteCheckpointTooltip"), Hue::Red);
    row(4.)
        .flex_wrap()
        .child(pin)
        .child(details)
        .child(button("restore", Icon::RotateCcw, ui.text("restore"), ui.text("restoreTooltip"), Hue::Cyan).on_click(restore(false)))
        .child(memory.on_click(restore(true)))
        .child(delete.on_click(ui.act(move |controller| controller.ask_delete_checkpoints(Some(&deleted)))))
}

fn draw_card(ui: &Ui, index: usize, node: &Node, width: f32) -> impl IntoElement + use<> {
    let state = &ui.state.checkpoints;
    let view = &state.list;
    let is_selected = view.is_selected(&node.id);
    let is_focused = view.focused.as_ref().or(state.selected.as_ref()) == Some(&node.id) || state.selected.as_ref() == Some(&node.id);
    let title = if node.description.is_empty() { ui.text("noDescriptionAvailable") } else { node.description.clone().into() };
    let card = card_color(ui);
    let edge = if is_selected {
        fade(ui.primary(), 0.6)
    } else if is_focused {
        fade(ui.foreground(), 0.4)
    } else {
        ui.contrast_border().unwrap_or(fade(ui.border(), 0.6))
    };
    let clicked = node.id.clone();
    let tick = view.is_selecting.then(|| {
        let id = node.id.clone();
        let controller = ui.controller.clone();
        check(ui, "tick", title.clone(), is_selected, false).flex_none().on_click(move |event, _, cx| {
            cx.stop_propagation();
            controller.click_checkpoint(&id, event.modifiers().shift);
        })
    });
    let preview = node.message_preview().map(|preview| {
        let text = div().w_full().text_size(px(12.)).line_height(px(16.)).text_color(ui.muted()).line_clamp(2).text_ellipsis();
        text.child(preview.replace('\n', " "))
    });
    let main = column(8.)
        .flex_1()
        .min_w_0()
        .child(
            div().w_full().text_size(px(13.)).font_weight(FontWeight::MEDIUM).line_height(relative(1.375)).line_clamp(2).text_ellipsis().child(title.clone()),
        )
        .children(preview)
        .child(badges(ui, view, node))
        .child(card_actions(ui, node, width));
    let controller = ui.controller.clone();
    div()
        .id(("card", index))
        .role(Role::ListItem)
        .aria_label(title)
        .aria_selected(is_selected || is_focused)
        .flex()
        .items_start()
        .gap(px(8.))
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(edge)
        .bg(if is_selected { mix(ui.primary(), card, 0.08) } else { card })
        .shadow_sm()
        .cursor_pointer()
        // Shift on a card selects cards, not text.
        .on_click(move |event, _, cx| {
            cx.stop_propagation();
            controller.click_checkpoint(&clicked, event.modifiers().shift);
        })
        .children(tick)
        .child(main)
}
