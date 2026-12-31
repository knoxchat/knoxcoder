// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The saved sessions: search, days, a selection to delete, and what can be done with each. There can be thousands.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, KeyboardButton, Keystroke,
    ListAlignment, ListState, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, deferred, div, px, rgba,
};
use indexmap::IndexMap;
use knox_view::session_list::{Section, today};
use knox_view::state::{HistorySession, Overlay, Route, State};

use super::parts::{Input, Width, heading};
use crate::field::{self, FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, LongList, Said, badge, check, column, dialog, focus_ring, input_box, keys, label, row};

const ROW_HEIGHT: f32 = 56.;
/// Drawn above and below what shows.
const MARGIN: f32 = 400.;
/// Below each of these widths, buttons lose their texts, or a row its longer date.
const WIDTHS: [f32; 5] = [288., 320., 330., 384., 448.];

#[derive(Clone, PartialEq)]
enum Row {
    Day(Section, usize),
    Session(HistorySession),
    /// Where the sessions are kept.
    Footer,
}

/// What the rows are made of.
#[derive(PartialEq)]
struct Shown {
    list: Vec<HistorySession>,
    query: String,
    pinned: Vec<String>,
    hits: IndexMap<String, String>,
    /// "Today" is another day after midnight.
    today: i32,
}

struct Rename {
    id: String,
    input: Input,
}

pub struct HistoryView {
    shown: Option<Shown>,
    rows: Rc<Vec<Row>>,
    /// Of the sessions among the rows.
    count: usize,
    list: LongList,
    search: Option<Input>,
    /// The session that the arrows go on from.
    at: Option<String>,
    focus: Option<FocusHandle>,
    rename: Option<Rename>,
    width: Width,
}

impl Default for HistoryView {
    fn default() -> Self {
        Self {
            shown: None,
            rows: Rc::default(),
            count: 0,
            list: LongList::new(ListState::new(0, ListAlignment::Top, px(MARGIN)).with_uniform_item_height(px(ROW_HEIGHT))),
            search: None,
            at: None,
            focus: None,
            rename: None,
            width: Width::default(),
        }
    }
}

/// The history shows, above the composer or as a page.
fn is_shown(state: &State) -> bool {
    state.route == Route::History || state.overlay == Some(Overlay::History) && !state.chat.is_streaming
}

/// Everything that the rows need from the view.
#[derive(Clone)]
struct RowLook {
    ui: Ui,
    at: Option<(String, FocusHandle)>,
    rename: Option<(String, Entity<TextField>)>,
    has_full_dates: bool,
}

impl HistoryView {
    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.update(&ui.state);
        let is_page = ui.state.is_dedicated();
        let search = self.search(ui, window, cx);
        let count = SharedString::from(format!("{} {}", self.count, ui.text(if self.count == 1 { "conversation" } else { "conversations" })));
        let count = badge(ui, count.clone(), ui.muted()).id("count").role(Role::Status).aria_label(count);
        let title = heading("title", ui.text("conversationHistory"), 3).text_size(px(if is_page { 15. } else { 13. }));
        let head = row(8.).flex_wrap().justify_between().child(title).child(count);
        let results = if self.count == 0 {
            div().flex_1().child(empty(ui)).child(footer(ui)).into_any_element()
        } else {
            let list = self.list(ui, is_page, window, cx);
            column(4.).min_h_0().when(is_page, |results| results.flex_1()).child(self.actions(ui)).child(list).into_any_element()
        };
        let history = column(8.).id("history").relative().w_full().min_h_0().child(self.width.measure(ui, &WIDTHS)).child(head).child(search).child(results);
        let history = if is_page {
            history.size_full().px(px(16.)).py(px(12.))
        } else {
            history.max_h(window.viewport_size().height * 0.7).px(px(8.)).pt(px(4.)).pb(px(8.))
        };
        history.into_any_element()
    }

    /// Makes the rows anew when something they show has changed.
    fn update(&mut self, state: &State) {
        let sessions = &state.sessions;
        let today = today();
        let is_same = |shown: &Shown| {
            shown.today == today
                && shown.query == sessions.query
                && shown.pinned == sessions.pinned
                && shown.hits == sessions.content_hits
                && shown.list == sessions.list
        };
        if self.shown.as_ref().is_some_and(is_same) {
            return;
        }
        let mut rows = Vec::with_capacity(sessions.list.len() + 8);
        for (section, sessions) in sessions.sections() {
            rows.push(Row::Day(section, sessions.len()));
            rows.extend(sessions.into_iter().cloned().map(Row::Session));
        }
        self.count = rows.iter().filter(|row| matches!(row, Row::Session(_))).count();
        rows.push(Row::Footer);
        if self.shown.as_ref().is_some_and(|shown| shown.query == sessions.query) {
            // The rest stays where the user scrolled it.
            let before = rows.iter().zip(self.rows.iter()).take_while(|(new, old)| new == old).count();
            let most = rows.len().min(self.rows.len()) - before;
            let after = rows.iter().rev().zip(self.rows.iter().rev()).take(most).take_while(|(new, old)| new == old).count();
            self.list.splice(before..self.rows.len() - after, rows.len() - before - after);
        } else {
            self.list.reset(rows.len());
        }
        self.rows = Rc::new(rows);
        self.shown = Some(Shown {
            list: sessions.list.clone(),
            query: sessions.query.clone(),
            pinned: sessions.pinned.clone(),
            hits: sessions.content_hits.clone(),
            today,
        });
    }

    fn search(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let name = ui.text("searchConversations");
        let query = &ui.state.sessions.query;
        let input = self.search.get_or_insert_with(|| {
            Input::new(FieldOptions::line(name.clone()), ui, query, window, cx, |view, text, event, window, cx| match event {
                FieldEvent::Changed => view.controller().search_sessions(text),
                FieldEvent::Escape => view.escape(window, cx),
                _ => {}
            })
        });
        input.update(FieldStyle::of(&ui.look, 12.), name.clone(), name, cx);
        input.field.update(cx, |field, cx| field.set_text(query, cx));
        let clear = (!query.is_empty()).then(|| {
            let clear = Button::new(ui, "clear").color(ui.muted()).icon(Icon::X, 12.).title(ui.text("clear"));
            clear.on_click(ui.change(|view, window, cx| view.clear_history_search(window, cx)))
        });
        row(0.)
            .relative()
            .child(input_box(ui, &input.field, window, cx).pl(px(28.)).pr(px(28.)))
            .child(div().absolute().left(px(10.)).child(Icon::Search.draw(12., ui.muted())))
            .child(div().absolute().right(px(4.)).children(clear))
    }

    /// Selecting and deleting several.
    fn actions(&self, ui: &Ui) -> impl IntoElement + use<> {
        let sessions = &ui.state.sessions;
        let selected = sessions.selected.len();
        let width = self.width.get();
        let action = |id: &'static str, icon: Icon, text: SharedString, hint: SharedString, from: f32| {
            let button = Button::new(ui, id).color(ui.accent()).kind(ButtonKind::Outlined).text_size(11.5).icon(icon, 12.);
            let button = button.title(hint).name(text.clone());
            if width < from { button } else { button.label(text) }
        };
        let buttons = if sessions.selection_mode {
            let count: [(&str, &dyn std::fmt::Display); 1] = [("count", &selected)];
            let delete = action("delete", Icon::Trash, ui.text_with("deleteCount", &count), ui.text_with("deleteSelectedConversations", &count), 320.);
            vec![
                action("select-all", Icon::CheckSquare, ui.text("selectAll"), ui.text("selectAllConversations"), 448.).on_click(ui.act(|controller| {
                    controller.store.update(|state| state.sessions.selected = state.sessions.visible_ids().into_iter().collect());
                })),
                action("clear-all", Icon::Square, ui.text("clear"), ui.text("clearAllSelections"), 448.)
                    .on_click(ui.act(|controller| controller.store.update(|state| state.sessions.selected.clear()))),
                delete.color(ui.error()).disabled(selected == 0).on_click(ui.act(|controller| {
                    controller.store.update(|state| state.sessions.confirm_delete = !state.sessions.selected.is_empty());
                })),
                action("exit", Icon::X, ui.text("exit"), ui.text("exitSelectionMode"), 288.)
                    .on_click(ui.act(|controller| controller.store.update(leave_selection))),
            ]
        } else {
            let select = action("select", Icon::CheckSquare, ui.text("select"), ui.text("selectMultipleConversations"), 288.);
            vec![select.on_click(ui.act(|controller| controller.store.update(|state| state.sessions.selection_mode = true)))]
        };
        let count = (sessions.selection_mode && selected > 0).then(|| {
            let name = format!("{selected} {}", ui.text("selected"));
            let count = row(4.).id("selected").role(Role::Status).aria_label(name).text_size(px(11.)).text_color(ui.accent());
            count.child(Icon::Check.draw(12., ui.accent())).child(selected.to_string())
        });
        row(6.).py(px(4.)).flex_none().justify_between().child(div().children(count)).child(row(6.).flex_wrap().justify_end().children(buttons))
    }

    fn list(&mut self, ui: &Ui, is_page: bool, window: &Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle().tab_stop(true)).clone();
        // Tab comes to the first row until the user goes to another one.
        let first = || self.rows.iter().find_map(|row| if let Row::Session(session) = row { Some(session.id.clone()) } else { None });
        let at = self.at.clone().filter(|at| self.index_of(at).is_some()).or_else(first).map(|at| (at, focus));
        let look = RowLook {
            ui: ui.clone(),
            at,
            rename: self.rename.as_ref().map(|rename| (rename.id.clone(), rename.input.field.clone())),
            has_full_dates: self.width.get() >= WIDTHS[3],
        };
        let rows = self.rows.clone();
        // The bar is beside the rows, in the edge of the page.
        let edge = px(8.);
        let draw = move |index: usize, window: &mut Window, cx: &mut App| {
            let row = match rows.get(index) {
                Some(Row::Day(section, count)) => draw_day(&look.ui, *section, *count, index == 0),
                Some(Row::Session(session)) => draw_session(&look, index, session, window, cx),
                Some(Row::Footer) => footer(&look.ui).into_any_element(),
                None => div().into_any_element(),
            };
            div().w_full().pr(edge).child(row).into_any_element()
        };
        let list = if is_page { self.list.draw(ui, "sessions", draw) } else { self.list.draw_up_to(ui, "sessions", window.viewport_size().height, draw) };
        list.role(Role::ListBox)
            .aria_label(ui.text("conversationHistory"))
            .mr(-edge)
            .map(|sessions| if is_page { sessions.flex_1().min_h_0() } else { sessions.flex().flex_col().min_h(px(80.)) })
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|row| matches!(row, Row::Session(session) if session.id == id))
    }

    /// Goes to the next session down or up, which is not a day.
    fn next(&self, is_down: bool) -> Option<(usize, String)> {
        let is_session = |(index, row): (usize, &Row)| if let Row::Session(session) = row { Some((index, session.id.clone())) } else { None };
        let mut rows = self.rows.iter().enumerate().filter_map(is_session);
        let at = self.at.as_deref().and_then(|at| self.index_of(at));
        match (at, is_down) {
            (None, true) => rows.next(),
            (None, false) => rows.next_back(),
            (Some(at), true) => rows.find(|(index, _)| *index > at).or_else(|| rows.next_back()),
            (Some(at), false) => rows.rfind(|(index, _)| *index < at).or_else(|| rows.next()),
        }
        .or_else(|| at.and_then(|at| is_session((at, &self.rows[at]))))
    }
}

fn leave_selection(state: &mut State) {
    let sessions = &mut state.sessions;
    (sessions.selection_mode, sessions.confirm_delete, sessions.selection_anchor) = (false, false, None);
    sessions.selected.clear();
}

fn empty(ui: &Ui) -> impl IntoElement + use<> {
    let is_search = !ui.state.sessions.query.trim().is_empty();
    let title = ui.text(if is_search { "noMatchingConversations" } else { "noConversationsFound" });
    let hint = (!is_search).then(|| {
        let text = ui.text("noConversationsMessage");
        let shortcut = if cfg!(target_os = "macos") { "⌘ L" } else { "Ctrl L" };
        row(4.)
            .w_full()
            .flex_wrap()
            .justify_center()
            .text_color(ui.muted())
            .child(div().said("hint", text.clone()).min_w_0().text_center().child(text))
            .child(keys(ui, shortcut))
    });
    let icon = div().size(px(48.)).rounded_full().flex().items_center().justify_center().bg(fade(ui.muted(), 0.15)).child(Icon::Search.draw(24., ui.muted()));
    column(8.).id("empty").role(Role::Status).aria_label(title.clone()).items_center().p(px(16.)).child(icon).child(heading("nothing", title, 3)).children(hint)
}

fn footer(ui: &Ui) -> impl IntoElement + use<> {
    let text = ui.text("conversationsDataStoredAt");
    row(6.)
        .said("stored", text.clone())
        .w_full()
        .items_start()
        // A list leaves margins out of the height of a row.
        .pt(px(12.))
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(ui.muted())
        .child(div().flex_none().pt(px(2.)).child(Icon::Info.draw(12., ui.muted())))
        .child(div().min_w_0().child(text))
}

fn draw_day(ui: &Ui, section: Section, count: usize, is_first: bool) -> AnyElement {
    let items = if count == 1 { "itemCount" } else { "itemsCount" };
    let title = heading("day", ui.text(section.label_key()), 4).text_size(px(12.)).text_color(ui.muted());
    let day = row(8.)
        .id(SharedString::new_static(section.label_key()))
        .w_full()
        .justify_between()
        .when(!is_first, |day| day.border_t_1().border_color(ui.border()))
        .px(px(4.))
        .pt(px(8.))
        .pb(px(4.))
        .child(title)
        .child(badge(ui, ui.text_with(items, &[("count", &count)]), ui.muted()));
    div().w_full().when(!is_first, |space| space.pt(px(4.))).child(day).into_any_element()
}

fn draw_session(look: &RowLook, index: usize, session: &HistorySession, window: &Window, cx: &App) -> AnyElement {
    let RowLook { ui, at, rename, has_full_dates } = look;
    let sessions = &ui.state.sessions;
    let (is_selected, is_current) = (sessions.selected.contains(&session.id), session.id == ui.state.chat.session_id);
    let focus = at.as_ref().filter(|(at, _)| *at == session.id).map(|(_, focus)| focus);
    let has_focus = focus.is_some_and(|focus| focus.contains_focused(window, cx));
    let field = rename.as_ref().filter(|(id, _)| *id == session.id).map(|(_, field)| field);
    let has_buttons = !sessions.selection_mode && field.is_none();
    let title = SharedString::from(session.title.clone());

    let tick = sessions.selection_mode.then(|| {
        let id = session.id.clone();
        let name = format!("{}: {title}", ui.text("select"));
        check(ui, "tick", name, is_selected, false).pt(px(1.)).on_click({
            let view = ui.view.clone();
            move |event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                // An error means that the view has closed.
                _ = view.update(cx, |view, cx| view.select_session(&id, event.modifiers().shift, cx));
            }
        })
    });
    let heading = match field {
        Some(field) => {
            div().on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(input_box(ui, field, window, cx)).into_any_element()
        }
        None => {
            let current = is_current.then(|| badge(ui, ui.text("currentConversation"), ui.accent()));
            // The buttons come over the end of it.
            let room = |heading: gpui::Div| if has_focus { heading.pr(px(124.)) } else { heading.group_hover("session", |style| style.pr(px(124.))) };
            row(8.)
                .when(has_buttons, room)
                .child(label(title.clone()).text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).id("title").tooltip(tooltip(title.clone())))
                .children(current)
                .into_any_element()
        }
    };
    let small = |text: String| label(text).text_size(px(12.)).text_color(ui.muted());
    let snippet = sessions.content_hits.get(&session.id).map(|snippet| small(snippet.split_whitespace().collect::<Vec<_>>().join(" ")));
    let (folder, date) = (session.folder_name().to_owned(), session.date_label(ui.language, false));
    let shown_date = if *has_full_dates { date.clone() } else { session.date_label(ui.language, true) };
    // In a narrow view the date comes below the folder.
    let meta = row(8.)
        .flex_wrap()
        .justify_between()
        .gap_y(px(0.))
        .child(small(folder.clone()).max_w_full().id("folder").tooltip(tooltip(folder.clone())))
        .child(small(shown_date).flex_none().id("date").tooltip(tooltip(date.clone())));
    let buttons = has_buttons.then(|| {
        let buttons = session_buttons(ui, session, sessions.pinned.contains(&session.id));
        if has_focus { buttons } else { buttons.invisible().group_hover("session", |style| style.visible()) }
    });

    let hover = fade(ui.primary(), 0.08);
    let edge = match () {
        () if (is_selected || is_current) && ui.contrast_border().is_some() => ui.primary(),
        () if is_selected => fade(ui.primary(), 0.45),
        () if is_current => fade(ui.primary(), 0.22),
        () => ui.contrast_border().unwrap_or(fade(hover, 0.)),
    };
    let name = [title.as_ref(), &folder, &date].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ");
    let id = session.id.clone();
    let view = ui.view.clone();
    let row = focus_ring(ui, row(8.).id(("session", index)))
        .group("session")
        .role(Role::ListBoxOption)
        .aria_label(name)
        .aria_selected(is_selected)
        .relative()
        .items_start()
        .w_full()
        .p(px(8.))
        .border_1()
        .border_color(edge)
        .rounded(px(8.))
        .cursor_pointer()
        .when(is_selected, |row| row.bg(hover))
        .hover(move |style| style.bg(hover))
        .on_click(move |event: &ClickEvent, window, cx| {
            // An error means that the view has closed.
            _ = view.update(cx, |view, cx| match event {
                ClickEvent::Keyboard(event) if event.button == KeyboardButton::Space => view.select_session(&id, false, cx),
                _ => view.press_session(&id, event.modifiers().shift, window, cx),
            });
        });
    let row = match focus {
        Some(focus) => row.track_focus(focus).tab_index(0),
        None => row,
    };
    row.children(tick).child(column(0.).flex_1().child(heading).children(snippet).child(meta)).children(buttons).into_any_element()
}

/// Shown over the row under the mouse, and over the one with the keyboard.
fn session_buttons(ui: &Ui, session: &HistorySession, is_pinned: bool) -> gpui::Div {
    let button = |name: &'static str, icon: Icon| {
        let text = ui.text(name);
        Button::new(ui, name).icon(icon, 14.).title(text.clone()).name(format!("{text}: {}", session.title))
    };
    let id = || session.id.clone();
    let (pin, icon) = if is_pinned { ("unpinConversation", Icon::PinOff) } else { ("pinConversation", Icon::Pin) };
    let back = if ui.kind.is_light() { rgba(0xfffffff2) } else { rgba(0x1e1e1ef2) };
    row(4.)
        .absolute()
        .top(px(5.))
        .right(px(6.))
        .px(px(6.))
        .py(px(3.))
        .rounded_full()
        .border_1()
        .border_color(ui.border())
        .bg(back)
        .shadow_md()
        .child(button(pin, icon).on_click({
            let id = id();
            ui.act(move |controller| controller.toggle_pinned(&id))
        }))
        .child(button("download", Icon::Download).on_click({
            let id = id();
            ui.act(move |controller| {
                let id = id.clone();
                controller.run(|this| async move { this.export_session(&id).await });
            })
        }))
        .child(button("edit", Icon::SquarePen).on_click({
            let id = id();
            ui.change(move |view, window, cx| view.start_rename(&id, window, cx))
        }))
        .child(button("delete", Icon::Trash).color(ui.error()).on_click({
            let id = id();
            ui.act(move |controller| ask_to_delete(controller, vec![id.clone()], false))
        }))
}

/// Opens the question. `selects`: the sessions stay selected when the user says no.
fn ask_to_delete(controller: &knox_view::controller::Controller, ids: Vec<String>, selects: bool) {
    controller.store.update(|state| {
        state.sessions.selected = ids.into_iter().collect();
        state.sessions.selection_mode |= selects;
        state.sessions.confirm_delete = true;
    });
}

/// Asks before the selected sessions are gone for good.
pub fn delete_dialog(ui: &Ui) -> Option<AnyElement> {
    let sessions = &ui.state.sessions;
    if !sessions.confirm_delete || !is_shown(&ui.state) {
        return None;
    }
    let count = sessions.selected.len();
    let noun = ui.text(if count == 1 { "conversation" } else { "conversations" });
    let lead = SharedString::from(format!("{} {noun}?", ui.text_with("confirmDeleteConversations", &[("count", &count)])));
    let undo = ui.text("actionCannotBeUndone");
    let controller = ui.controller.clone();
    let close = move |_: &mut Window, _: &mut App| keep_sessions(&controller);
    let delete = ui.act(|controller| {
        let ids: Vec<String> = controller.store.read(|state| state.sessions.selected.iter().cloned().collect());
        controller.store.update(leave_selection);
        controller.run(|this| async move { this.delete_sessions(&ids).await });
    });
    let cancel = Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancel")).on_click(ui.act(|controller| keep_sessions(controller)));
    let delete = Button::new(ui, "delete").kind(ButtonKind::Danger).label(ui.text("delete")).on_click(delete);
    let body = dialog(ui, "delete-sessions", close)
        .title(ui.text("deleteConversations"))
        .width(512.)
        .child(div().said("lead", lead.clone()).child(lead))
        .child(div().said("undo", undo.clone()).text_color(ui.muted()).child(undo))
        .button(cancel)
        .button(delete);
    Some(deferred(body).with_priority(3).into_any_element())
}

/// The user said no.
fn keep_sessions(controller: &knox_view::controller::Controller) {
    controller.store.update(|state| {
        state.sessions.confirm_delete = false;
        if !state.sessions.selection_mode {
            state.sessions.selected.clear();
        }
    });
}

impl KnoxView {
    fn history(&mut self) -> &mut HistoryView {
        &mut self.composer.overlays.history
    }

    fn select_session(&mut self, id: &str, is_shift: bool, cx: &mut Context<Self>) {
        self.history().at = Some(id.into());
        self.controller().store.update(|state| {
            state.sessions.selection_mode = true;
            state.sessions.select(id, is_shift);
        });
        cx.notify();
    }

    /// A click on a row, or Enter.
    fn press_session(&mut self, id: &str, is_shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.history().rename.as_ref().is_some_and(|rename| rename.id == id) {
            return;
        }
        if is_shift || self.controller().store.read(|state| state.sessions.selection_mode) {
            return self.select_session(id, is_shift, cx);
        }
        self.history().at = Some(id.into());
        // The list goes, and the keys go on to work.
        window.focus(&self.focus, cx);
        let id = id.to_owned();
        self.controller().run(|this| async move { this.open_session(&id).await });
        cx.notify();
    }

    fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ui = self.ui(cx);
        let Some(session) = ui.state.sessions.list.iter().find(|session| session.id == id) else { return };
        let input = Input::new(FieldOptions::line(ui.text("edit")), &ui, &session.title, window, cx, |view, text, event, window, cx| match event {
            FieldEvent::Enter => view.end_rename(Some(text), true, window, cx),
            FieldEvent::Blurred => view.end_rename(Some(text), false, window, cx),
            FieldEvent::Escape => view.end_rename(None, true, window, cx),
            _ => {}
        });
        input.field.update(cx, |field, cx| field.select_all(cx));
        window.focus(&input.field.focus_handle(cx), cx);
        let history = self.history();
        (history.at, history.rename) = (Some(id.into()), Some(Rename { id: id.into(), input }));
        cx.notify();
    }

    /// `title`: what the user typed, or `None` to leave it as it was. `takes_focus`: the row gets the keyboard back.
    fn end_rename(&mut self, title: Option<&str>, takes_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Rename { id, .. }) = self.history().rename.take() else { return };
        if takes_focus && let Some(focus) = &self.history().focus {
            window.focus(&focus.clone(), cx);
        }
        let old = self.controller().store.read(|state| state.sessions.list.iter().find(|session| session.id == id).map(|session| session.title.clone()));
        if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty() && old.as_deref().is_some_and(|old| old != *title)) {
            let title = title.to_owned();
            self.controller().run(|this| async move { this.rename_session(&id, &title).await });
        }
        cx.notify();
    }

    fn clear_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.controller().search_sessions("");
        self.focus_history_search(window, cx);
    }

    fn focus_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.history().search {
            window.focus(&search.field.focus_handle(cx), cx);
        }
    }

    /// The first step of Escape in the history. `false`: there is none.
    pub(crate) fn escape_history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.controller().store.snapshot();
        if !is_shown(&state) {
            return false;
        }
        match () {
            () if state.sessions.confirm_delete => keep_sessions(self.controller()),
            () if self.history().rename.is_some() => self.end_rename(None, true, window, cx),
            () if state.sessions.selection_mode => self.controller().store.update(leave_selection),
            () if !state.sessions.query.is_empty() => self.clear_history_search(window, cx),
            () => return false,
        }
        true
    }

    /// Whether the key means something in the history while nobody writes.
    pub(crate) fn is_history_key(&self, key: &Keystroke) -> bool {
        let is_known = match key.key.as_str() {
            _ if key.modifiers.alt => false,
            "a" => (key.modifiers.platform || key.modifiers.control) && !key.modifiers.shift,
            "/" | "backspace" | "delete" | "up" | "down" | "enter" | "space" => !key.modifiers.platform && !key.modifiers.control,
            _ => false,
        };
        is_known && self.controller().store.read(|state| is_shown(state) && !state.sessions.confirm_delete)
    }

    /// A key that no control of the history took. `false`: it means nothing there.
    pub(crate) fn history_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_history_key(&event.keystroke) || field::focused(window, cx).is_some() {
            return false;
        }
        let (is_shift, key) = (event.keystroke.modifiers.shift, event.keystroke.key.as_str());
        let controller = self.controller().clone();
        let at = {
            let history = self.history();
            history.at.clone().filter(|at| history.index_of(at).is_some())
        };
        // Without Shift, Enter and Space are a click on what has the focus.
        let is_free = self.focus.is_focused(window) || is_shift && self.history().focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        match key {
            "a" => controller.store.update(|state| {
                let ids = state.sessions.visible_ids();
                state.sessions.selection_mode |= !ids.is_empty();
                (state.sessions.selection_anchor, state.sessions.selected) = (ids.first().cloned(), ids.into_iter().collect());
            }),
            "/" => self.focus_history_search(window, cx),
            "delete" | "backspace" => {
                let selected: Vec<String> = controller.store.read(|state| state.sessions.selected.iter().cloned().collect());
                let ids = if selected.is_empty() { at.into_iter().collect() } else { selected };
                if ids.is_empty() {
                    return false;
                }
                ask_to_delete(&controller, ids, true);
            }
            "up" | "down" => {
                let Some((index, next)) = self.history().next(key == "down") else { return false };
                let history = self.history();
                history.list.scroll_to_reveal_item(index);
                history.at = Some(next.clone());
                if let Some(focus) = history.focus.clone() {
                    window.focus(&focus, cx);
                }
                if is_shift {
                    controller.store.update(|state| {
                        state.sessions.selection_mode = true;
                        state.sessions.selection_anchor.get_or_insert_with(|| at.unwrap_or_else(|| next.clone()));
                        state.sessions.select(&next, true);
                    });
                }
            }
            "enter" | "space" if is_free => match at {
                Some(at) if key == "enter" => self.press_session(&at, is_shift, window, cx),
                Some(at) => self.select_session(&at, is_shift, cx),
                None => return false,
            },
            _ => return false,
        }
        cx.notify();
        true
    }
}
