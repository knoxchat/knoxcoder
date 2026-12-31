// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Sessions tab: the past sessions, what a search finds in them, and what was said in the one that is open.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_util::js;
use knox_view::memory::sessions::{MIN_SEARCH, Match, SessionDetails, SessionRow, Turn, TurnRole, filtered, shown_matches};
use knox_view::state::memory::MemorySessionsState;

use super::Memory;
use super::fields::FieldId;
use super::kit::{
    Folded, Kept, Mark, SMALL, TINY, Tone, badge, banner, between, capitals, edge, folded, heading, loading, marked_card, note, pale, panel, said, scrolling,
    show, tinted,
};
use crate::icons::Icon;
use crate::overlays::parts::hover_fill;
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, column, focus_ring, input_color, label, row, spinner};

/// From this width on, the list and the open session stand side by side.
pub(super) const SIDE_BY_SIDE: f32 = 590.;
/// Else each of them is at most this high.
const PANEL: f32 = 320.;
/// How much of a message and of a memory shows before it is opened.
const TURN_HEIGHT: f32 = 200.;
const MEMORY_HEIGHT: f32 = 220.;

const CATEGORY: Mark = Mark(0xe5c07b, 0x92400e);
const OK: Mark = Mark(0x73c991, 0x15803d);
const FAILED: Mark = Mark(0xf14c4c, 0xb91c1c);

#[derive(Default)]
pub(super) struct SessionsTab {
    /// The sessions with their ids.
    rows: Kept<Vec<(String, SessionRow)>>,
    details: Kept<Option<SessionDetails>>,
}

fn role_mark(role: TurnRole) -> Mark {
    match role {
        TurnRole::User => Mark(0x4ea1ff, 0x1d4ed8),
        TurnRole::Assistant => Mark(0x2fc4bd, 0x0f766e),
        TurnRole::Tool => Mark(0xc586c0, 0x6b21a8),
        TurnRole::System => Mark(0xd7ba7d, 0x92400e),
        TurnRole::Other => Mark(0x9d9d9d, 0x4b5563),
    }
}

impl Memory {
    pub(super) fn draw_sessions(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let sessions = &ui.state.memory.sessions;
        let is_wide = self.width.get() >= SIDE_BY_SIDE;
        let refresh = Button::new(ui, "refresh").color(ui.foreground()).icon(Icon::RefreshCw, 12.).label(ui.text("memoryRefresh"));
        let refresh = refresh.on_click(ui.act(|controller| {
            controller.run(|this| async move { this.load_memory_sessions().await });
        }));
        let title = row(6.).child(Icon::MessageSquare.draw(14., ui.accent())).child(heading("title", ui.text("memorySessionHistoryTitle"), 14.));
        let search = self.fields.search(ui, FieldId::Sessions, "memorySessionHistorySearch", &sessions.query, window, cx);
        let is_searched = js::trim(&sessions.query).chars().count() >= MIN_SEARCH;
        let found = is_searched.then(|| found_in_sessions(ui, sessions));
        let error = sessions.error.as_ref().map(|error| banner(ui, "session-error", Icon::X, show(ui, error), Tone::Bad));
        let list = self.session_list(ui);
        let details = self.session_details(ui, cx);
        let sized = |panel: Div| if is_wide { panel.h_full() } else { panel.flex_none().max_h(px(PANEL)) };
        let panels = if is_wide {
            let part = |share: f32, panel: Div| div().flex_basis(gpui::relative(0.)).flex_grow(share).min_w_0().h_full().child(sized(panel));
            div().flex().flex_1().min_h_0().w_full().gap(px(12.)).child(part(2., list)).child(part(3., details))
        } else {
            column(12.).w_full().child(sized(list)).child(sized(details))
        };
        let page = column(16.).w_full().child(between(8.).child(title).child(refresh)).child(search).children(found).children(error);
        if is_wide {
            page.size_full().px(px(16.)).py(px(16.)).child(panels).into_any_element()
        } else {
            scrolling("sessions", page.child(panels)).into_any_element()
        }
    }

    fn session_list(&mut self, ui: &Ui) -> Div {
        let sessions = &ui.state.memory.sessions;
        let is_same = |before: &knox_view::State, now: &knox_view::State| {
            let (a, b) = (&before.memory.sessions, &now.memory.sessions);
            a.query == b.query && a.list == b.list
        };
        let rows = self.sessions.rows.get(ui, is_same, |_| {
            filtered(&sessions.list, &sessions.query).into_iter().map(|session| (session.id.clone(), SessionRow::new(session, ui.language))).collect()
        });
        let body = if sessions.is_loading {
            loading(ui, "sessions-loading", 20., None).into_any_element()
        } else if sessions.list.is_empty() {
            note(ui, "no-sessions", ui.text("memoryNoSessionsYet")).px(px(12.)).py(px(16.)).into_any_element()
        } else {
            let draw = |(index, (id, session)): (usize, &(String, SessionRow))| draw_session(ui, index, id, session, sessions.selected.as_ref() == Some(id));
            column(0.).id("session-rows").role(Role::List).children(rows.iter().enumerate().map(draw)).into_any_element()
        };
        let title = ui.text_with("memorySessionHistoryList", &[("count", &rows.len())]);
        panel(ui, heading("session-count", title.clone(), SMALL)).child(scroll_body("session-list").child(body))
    }

    fn session_details(&mut self, ui: &Ui, cx: &mut Context<KnoxView>) -> Div {
        let sessions = &ui.state.memory.sessions;
        let is_same = |before: &knox_view::State, now: &knox_view::State| before.memory.sessions.history == now.memory.sessions.history;
        let details = self.sessions.details.get(ui, is_same, |_| sessions.history.as_ref().map(SessionDetails::new));
        let Some(id) = &sessions.selected else {
            let prompt = ui.text("memorySessionHistorySelectPrompt");
            return panel(ui, label(prompt.clone())).child(note(ui, "prompt", prompt).p(px(12.)));
        };
        let (used, deleted) = (id.clone(), id.clone());
        let use_it = Button::new(ui, "use-session").color(ui.foreground()).icon(Icon::Pin, 12.).label(ui.text("memoryUseAsContext"));
        let use_it = use_it.on_click(ui.act(move |controller| {
            let id = used.clone();
            controller.run(move |this| async move { this.use_memory_session(&id).await });
        }));
        let delete = Button::new(ui, "delete-session").color(ui.foreground()).icon(Icon::Trash2, 12.).label(ui.text("memoryDeleteSession"));
        let delete = delete.on_click(ui.act(move |controller| {
            let id = deleted.clone();
            controller.run(move |this| async move { this.delete_memory_session(&id).await });
        }));
        let head =
            row(8.).flex_wrap().child(heading("detail", ui.text("memorySessionHistoryDetail"), SMALL).flex_1().min_w(px(96.))).child(use_it).child(delete);
        let body = if sessions.is_loading_history {
            loading(ui, "history-loading", 20., None).into_any_element()
        } else if let Some(details) = details.as_ref() {
            self.draw_details(ui, id, details, cx)
        } else {
            div().into_any_element()
        };
        panel(ui, head).child(scroll_body("session-detail").child(div().p(px(12.)).child(body)))
    }

    fn draw_details(&mut self, ui: &Ui, id: &str, details: &SessionDetails, cx: &mut Context<KnoxView>) -> AnyElement {
        let count = |(key, value): &(&'static str, String)| {
            let name = ui.text(key);
            column(0.)
                .id(*key)
                .role(Role::Label)
                .aria_label(format!("{name}: {value}"))
                .child(div().text_color(pale(ui, 0.6)).child(name))
                .child(div().font_weight(FontWeight::MEDIUM).child(value.clone()))
        };
        let counts = div().grid().grid_cols(2).gap(px(8.)).text_size(px(SMALL)).children(details.counts.iter().map(count));
        let part = |icon: Icon, key: &'static str| {
            let title = row(4.).child(icon.draw(12., ui.foreground())).child(heading(key, ui.text(key), SMALL).font_weight(FontWeight::MEDIUM));
            column(6.).w_full().child(title)
        };
        let topics = (!details.topics.is_empty()).then(|| {
            let topic = |(index, topic): (usize, &String)| badge(ui, topic.clone()).id(("topic", index)).role(Role::Label).aria_label(topic.clone());
            part(Icon::Tag, "memorySessionHistoryTopics").child(row(4.).flex_wrap().children(details.topics.iter().enumerate().map(topic)))
        });
        let mut keys = Keys::of_row(0);
        let turns: Vec<_> =
            details.turns.iter().enumerate().map(|(index, turn)| self.draw_turn(ui, &format!("{id}:turn:{index}"), turn, &mut keys, cx)).collect();
        let hidden = details.hidden_turns.as_ref().map(|hidden| note(ui, "hidden", show(ui, hidden)).text_size(px(TINY)));
        let turns = (!turns.is_empty()).then(|| part(Icon::FileText, "memorySessionHistoryEpisodic").children(turns).children(hidden));
        let memories: Vec<_> = details
            .memories
            .iter()
            .enumerate()
            .map(|(index, (category, title, content))| {
                let color = CATEGORY.color(ui);
                let title = said(("memory", index), title.clone()).font_weight(FontWeight::SEMIBOLD);
                let head = row(6.).flex_wrap().mb(px(6.)).children(category.as_ref().map(|category| capitals(ui, category, color))).child(title);
                let content = self.draw_folded(ui, &format!("{id}:memory:{index}"), content, MEMORY_HEIGHT, &mut keys, cx);
                marked_card(ui, color, false, column(0.).child(head).child(content))
            })
            .collect();
        let memories = (!memories.is_empty()).then(|| part(Icon::Lightbulb, "memorySessionHistorySemantic").children(memories));
        column(16.).w_full().child(counts).children(topics).children(turns).children(memories).into_any_element()
    }

    fn draw_turn(&mut self, ui: &Ui, key: &str, turn: &Turn, keys: &mut Keys, cx: &mut Context<KnoxView>) -> Div {
        let color = role_mark(turn.role).color(ui);
        let role = capitals(ui, &turn.label, color).id(SharedString::from(key.to_owned())).role(Role::Label).aria_label(turn.label.clone());
        let tool =
            turn.tool.as_ref().map(|tool| div().min_w_0().font(ui.code_font.clone()).text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).child(tool.clone()));
        let ok = turn.ok.map(|ok| {
            let (text, mark) = if ok { ("ok", OK) } else { ("failed", FAILED) };
            capitals(ui, text, mark.color(ui))
        });
        let content = (!turn.content.is_empty()).then(|| self.draw_folded(ui, key, &turn.content, TURN_HEIGHT, keys, cx));
        marked_card(ui, color, false, column(6.).child(row(6.).flex_wrap().child(role).children(tool).children(ok)).children(content))
    }

    /// Markdown that is cut off below `max_height` until the user opens it.
    pub(super) fn draw_folded(&mut self, ui: &Ui, key: &str, source: &str, max_height: f32, keys: &mut Keys, cx: &mut Context<KnoxView>) -> AnyElement {
        let (is_open, height) = self.folds.entry(key.to_owned()).or_default().clone();
        let name = key.to_owned();
        let toggle = ui.change(move |view, _, _| {
            if let Some((is_open, _)) = view.memory.folds.get_mut(&name) {
                *is_open = !*is_open;
            }
        });
        folded(ui, keys, Folded { key, source, max_height, is_open, height }, toggle, cx)
    }
}

fn scroll_body(id: &'static str) -> Stateful<Div> {
    div().id(id).flex_1().min_h_0().w_full().overflow_y_scroll()
}

/// What the search found in the messages and the memories of all sessions.
fn found_in_sessions(ui: &Ui, sessions: &MemorySessionsState) -> impl IntoElement + use<> {
    let icon = if sessions.is_searching { spinner(ui, "searching", 12.) } else { Icon::Search.draw(12., ui.foreground()).into_any_element() };
    let title = ui.text_with("memorySessionHistoryCrossSearch", &[("count", &sessions.matches.len())]);
    let head = row(8.).id("found").role(Role::Status).aria_label(title.clone()).child(icon).child(label(title));
    let none = (sessions.matches.is_empty() && !sessions.is_searching)
        .then(|| note(ui, "nothing-found", ui.text("memorySessionHistoryCrossSearchEmpty")).px(px(4.)).py(px(8.)));
    let matches = shown_matches(&sessions.matches).iter().enumerate().map(|(index, found)| draw_match(ui, index, found));
    let body = div().id("matches").max_h(px(192.)).overflow_y_scroll().p(px(8.)).child(column(6.).w_full().children(matches).children(none));
    panel(ui, head).flex_none().child(body)
}

fn draw_match(ui: &Ui, index: usize, found: &Match) -> impl IntoElement + use<> {
    let title = SharedString::from(format!("[{}] {}", found.label, found.title.as_deref().unwrap_or_default()).trim_end().to_owned());
    let session = found.session().map(|session| div().mt(px(2.)).text_size(px(TINY)).text_color(pale(ui, 0.6)).child(show(ui, &session)));
    let hover = hover_fill(ui);
    let row = div()
        .id(("match", index))
        .aria_label(format!("{title} {}", found.content))
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(edge(ui))
        .text_size(px(SMALL))
        .child(label(title).font_weight(FontWeight::MEDIUM))
        .child(div().w_full().text_color(pale(ui, 0.7)).line_clamp(2).text_ellipsis().child(found.content.replace('\n', " ")))
        .children(session);
    // One without a session has nothing to open.
    let Some(id) = found.session_id.clone() else { return row.role(Role::Label) };
    focus_ring(ui, row).role(Role::Button).tab_index(0).cursor_pointer().hover(move |style| style.bg(hover)).on_click(open_session(ui, id))
}

fn open_session(ui: &Ui, id: String) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    ui.act(move |controller| {
        let id = id.clone();
        controller.run(move |this| async move { this.open_memory_session(&id).await });
    })
}

fn draw_session(ui: &Ui, index: usize, id: &str, session: &SessionRow, is_selected: bool) -> impl IntoElement + use<> {
    let said_at = [show(ui, &session.messages), session.updated.clone().into()].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
    let active = session.is_active.then(|| tinted(ui, ui.text("memorySessionActive"), ui.accent()).text_size(px(TINY)));
    let summary =
        session.summary.as_ref().map(|summary| div().w_full().mt(px(4.)).text_color(pale(ui, 0.6)).line_clamp(2).text_ellipsis().child(summary.clone()));
    let main = column(0.)
        .flex_1()
        .child(row(6.).child(label(session.title.clone()).font_weight(FontWeight::MEDIUM)).children(active))
        .child(div().mt(px(2.)).text_color(pale(ui, 0.6)).child(said_at))
        .children(summary);
    let color = if is_selected { ui.accent() } else { ui.foreground() };
    let (hover, ring) = (hover_fill(ui), ui.first(&["focusBorder"], 0x159994));
    div()
        .id(("session", index))
        .role(Role::Button)
        .aria_label(session.title.clone())
        .aria_selected(is_selected)
        .tab_index(0)
        .flex()
        .items_start()
        .gap(px(8.))
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .border_b_1()
        .border_color(edge(ui))
        .text_size(px(SMALL))
        .cursor_pointer()
        .when(is_selected, |row| row.bg(input_color(ui)))
        .hover(move |style| style.bg(hover))
        .focus_visible(move |style| style.border_color(ring).border_1())
        .on_click(open_session(ui, id.to_owned()))
        .child(div().flex_none().mt(px(3.)).child(Icon::ChevronRight.draw(12., color)))
        .child(main)
}
