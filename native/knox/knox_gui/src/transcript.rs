// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages of the chat: a list that follows the reply, and what the user opened and selected in it.

pub(crate) mod activity;
mod code_block;
mod context_peek;
mod find;
mod message;
mod notices;
mod pinned;
mod recipe;
mod rows;
mod stream_error;
#[cfg(test)]
mod tests;
mod tools;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, FocusHandle, FollowMode, InteractiveElement, IntoElement, KeyDownEvent, Keystroke, ListAlignment,
    ListOffset, ListState, ParentElement, Pixels, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, list, px,
};
use knox_types::ChatRole;
use knox_util::i18n::Language;
use knox_view::chrome::{shows_chat_scrollbar, shows_edit_actions};
use knox_view::code_block::pending;
use knox_view::state::{HistoryItem, Route};
use knox_view::tools::{output, status};
use knox_view::transcript::{follows, is_thinking_collapsed};

use self::find::FindBar;
use self::rows::{Made, Part, Row, Rows};
use crate::composer::Composer;
use crate::icons::Icon;
use crate::recipe_card::Slots;
use crate::rich_text::{Keys, Selection, TEXTS_OF_PART, TextKey};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Choice, context_menu, label, row, scrollbar};

/// Pixels that an arrow key scrolls.
const LINE: f32 = 40.;
/// Pixels above and below the view whose rows are measured. A page is not longer, because the height of what is further away is a guess.
const MEASURED: f32 = 1500.;
/// That guess.
const ROW_HEIGHT: f32 = 80.;

/// Shared with the listeners of the list.
#[derive(Default)]
struct Scroll {
    /// How far the list was scrolled when the user last did it.
    last: Cell<f32>,
    /// The height that a short chat leaves free above it.
    space: Cell<f32>,
    /// The height of the question above the list.
    pinned: Cell<f32>,
    /// The width of the list, which cannot be asked while it draws its rows.
    width: Cell<f32>,
    grabbed: Rc<Cell<Option<Pixels>>>,
}

#[derive(Clone, Copy, PartialEq)]
struct DrawnWith {
    font_size: f64,
    code_wrap: bool,
    render_markdown: bool,
    language: Language,
}

pub struct Transcript {
    list: ListState,
    rows: Rows,
    scroll: Rc<Scroll>,
    focus: Option<FocusHandle>,
    /// `auto_scroll` of the state in the last frame. The controller sets it when the chat is to follow again.
    was_asked_to_follow: bool,
    /// The question stood above the list in the last frame.
    was_floating: bool,
    /// What the user opened or closed, by its name.
    opened: HashMap<String, bool>,
    /// Blocks whose changes the user did not want.
    rejected: HashSet<String>,
    /// Since when a block says that it was applied.
    applied: Rc<RefCell<HashMap<String, i64>>>,
    /// The heads of the cards, for the arrow keys.
    heads: HashMap<String, FocusHandle>,
    answers: HashMap<String, tools::Answers>,
    /// Since when a call is seen to run.
    running: HashMap<String, i64>,
    /// Where the parts that scroll by themselves are scrolled to.
    scrolls: HashMap<String, ScrollHandle>,
    /// The fields of a recipe's values.
    slots: Slots,
    /// The question that stands over the top of the list.
    pinned: Option<usize>,
    /// The settings that all rows depend on.
    drawn_with: Option<DrawnWith>,
    find: FindBar,
}

impl Default for Transcript {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(MEASURED)).with_uniform_item_height(px(ROW_HEIGHT));
        list.set_follow_mode(FollowMode::Tail);
        let scroll = Rc::new(Scroll::default());
        list.set_scroll_handler({
            let (list, scroll) = (list.clone(), scroll.clone());
            move |_, _, cx| {
                let (list, scroll) = (list.clone(), scroll.clone());
                // The list is busy until this returns.
                cx.defer(move |_| {
                    let (at, end) = (offset(&list), f32::from(list.max_offset_for_scrollbar().y));
                    let by = at - scroll.last.replace(at);
                    if !list.is_following_tail() && follows(false, by, end - at) {
                        list.set_follow_mode(FollowMode::Tail);
                    }
                });
            }
        });
        Self {
            list,
            rows: Rows::default(),
            scroll,
            focus: None,
            was_asked_to_follow: true,
            was_floating: false,
            opened: HashMap::new(),
            rejected: HashSet::new(),
            applied: Rc::default(),
            heads: HashMap::new(),
            answers: HashMap::new(),
            running: HashMap::new(),
            scrolls: HashMap::new(),
            slots: Slots::new(),
            pinned: None,
            drawn_with: None,
            find: FindBar::default(),
        }
    }
}

fn offset(list: &ListState) -> f32 {
    -f32::from(list.scroll_px_offset_for_scrollbar().y)
}

/// What the composer needs: the buttons that scroll, and what Escape does here.
impl Transcript {
    /// Whether the chat is longer than its place.
    pub fn can_scroll(&self) -> bool {
        self.list.max_offset_for_scrollbar().y >= px(1.)
    }

    pub fn is_at_top(&self) -> bool {
        offset(&self.list) < 1.
    }

    pub fn is_at_end(&self) -> bool {
        self.list.is_following_tail() || !self.can_scroll()
    }

    pub fn scroll_to_top(&mut self) {
        self.list.scroll_to(ListOffset::default());
    }

    /// And follows the reply from there.
    pub fn scroll_to_end(&mut self) {
        self.list.set_follow_mode(FollowMode::Tail);
    }

    /// The two buttons of the bar below the chat. `None` when all of it shows.
    pub fn draw_scroll_buttons(&self, ui: &Ui) -> Option<AnyElement> {
        if ui.state.chat.history.is_empty() || !self.can_scroll() {
            return None;
        }
        let button = |id: &'static str, icon, is_disabled| Button::new(ui, id).icon(icon, 14.).title(ui.text(id)).disabled(is_disabled);
        let top = button("scrollToTop", Icon::ArrowUp, self.is_at_top()).on_click(ui.change(|view, _, _| view.transcript.scroll_to_top()));
        let end = button("scrollToBottom", Icon::ArrowDown, self.is_at_end()).on_click(ui.change(|view, _, _| view.transcript.scroll_to_end()));
        Some(row(2.).flex_none().child(top).child(end).into_any_element())
    }

    /// Brings a message into the middle of the view.
    pub fn scroll_to_message(&mut self, message: usize) {
        self.scroll_to_row(self.rows.of(message).start);
    }

    fn scroll_to_row(&mut self, index: usize) {
        let above = f32::from(self.list.viewport_bounds().size.height) / 3.;
        self.list.scroll_to(ListOffset { item_ix: index, offset_in_item: px(0.) });
        self.list.scroll_by(px(-above));
    }

    /// What Escape closes here, one thing at a time; at last it goes back to the end. `false`: nothing was to be done.
    pub fn escape(&mut self, ui: &Ui) -> bool {
        if ui.state.chat.stream_error.is_some() {
            ui.controller.clear_error();
        } else if ui.state.chat.find.open {
            ui.controller.update_find(|find| find.open = false);
        } else if !self.is_at_end() {
            self.scroll_to_end();
        } else {
            return false;
        }
        true
    }
}

impl Transcript {
    pub fn draw(&mut self, ui: &Ui, composer: &mut Composer, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.update(ui, cx);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let row = {
            let ui = ui.clone();
            cx.processor(move |view: &mut KnoxView, index: usize, window, cx| view.draw_row(&ui, index, window, cx))
        };
        let height = f64::from(f32::from(self.list.viewport_bounds().size.height));
        let bar = shows_chat_scrollbar(&ui.state, height).then(|| scrollbar(ui, &self.list, &self.scroll.grabbed));
        let press = cx.listener(|view, event: &KeyDownEvent, window, cx| view.press_in_chat(event, window, cx));
        let pinned = self.draw_pinned(ui, composer, window, cx);
        let log = div()
            .id("transcript")
            .role(Role::Log)
            .aria_label(ui.text("chatTranscript"))
            .track_focus(&focus)
            .tab_index(0)
            .relative()
            .size_full()
            .on_key_down(press)
            .child(list(self.list.clone(), row).size_full())
            .child(self.watch(ui))
            .children(bar);
        let log = context_menu(ui, "transcript-menu", log, {
            let ui = ui.clone();
            move || {
                let copy = {
                    let view = ui.view.clone();
                    move |_: &mut Window, cx: &mut App| _ = view.update(cx, |view, cx| view.copy_selection(cx))
                };
                let all = {
                    let view = ui.view.clone();
                    move |_: &mut Window, cx: &mut App| _ = view.update(cx, |view, cx| view.select_all(cx))
                };
                let has_text = !ui.selection.is_empty();
                vec![Choice::new(ui.text("copy"), copy).disabled(!has_text).into(), Choice::new(ui.text("selectAll"), all).into()]
            }
        });
        let find = self.draw_find(ui, window, cx);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(notices::draw(ui))
            .children(pinned.above)
            .child(div().relative().flex_1().min_h_0().w_full().child(log).children(pinned.over))
            .children(find)
            .into_any_element()
    }

    /// Another theme or font: everything that was made for drawing is of the old one.
    pub fn forget_look(&mut self) {
        self.rows.clear_made();
        self.list.remeasure();
    }

    fn update(&mut self, ui: &Ui, cx: &mut Context<KnoxView>) {
        let (chat, settings) = (&ui.state.chat, &ui.state.settings);
        let with =
            DrawnWith { font_size: settings.font_size, code_wrap: settings.code_wrap, render_markdown: settings.render_markdown, language: ui.state.language };
        if self.drawn_with.replace(with).is_some_and(|before| before != with) {
            self.forget_look();
        }
        let is_other = self.rows.update(&ui.state, &self.list);
        if is_other {
            ui.selection.clear();
            self.heads.clear();
            self.scrolls.clear();
            self.slots.clear();
        }
        let is_asked = chat.auto_scroll && !std::mem::replace(&mut self.was_asked_to_follow, chat.auto_scroll);
        let is_floating = self.rows.floating().is_some();
        if is_other || is_asked {
            self.list.set_follow_mode(FollowMode::Tail);
        } else if ui.selection.is_dragging() {
            self.list.pause_following_tail();
        } else if self.was_floating && !is_floating && !self.list.is_following_tail() {
            // The question goes back into the text, and the list begins higher up. What the user reads stays where it is.
            self.list.scroll_by(px(-self.scroll.pinned.get()));
        }
        self.was_floating = is_floating;
        let follows = self.list.is_following_tail();
        if follows != chat.auto_scroll {
            self.was_asked_to_follow = follows;
            let controller = ui.controller.clone();
            // The state does not change while it is drawn, and the view knows already.
            cx.defer(move |_| {
                controller.store.update_if(|state| {
                    state.chat.auto_scroll = follows;
                    false
                });
            });
        }
    }

    /// Measures the space above a short chat, and scrolls while a selection is dragged past an edge.
    fn watch(&self, ui: &Ui) -> impl IntoElement + use<> {
        let (list, scroll, selection, last) = (self.list.clone(), self.scroll.clone(), ui.selection.clone(), self.rows.count() - 1);
        let own = ui.view.clone();
        let measure = move |_: gpui::Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let place = list.viewport_bounds();
            let content = list.bounds_for_item(0).zip(list.bounds_for_item(last)).map(|(first, last)| f32::from(last.bottom() - first.bottom()));
            let space = content.map_or(0., |content| (f32::from(place.size.height) - content).max(0.));
            scroll.last.set(offset(&list));
            let view = window.current_view();
            let has_other_question = own.read_with(cx, |view, _| view.transcript.has_other_question()).unwrap_or(false);
            let width = f32::from(place.size.width);
            let is_other_size = (space - scroll.space.replace(space)).abs() > 0.5 || width != scroll.width.replace(width);
            if is_other_size || has_other_question {
                window.on_next_frame(move |_, cx| cx.notify(view));
            }
            let mouse = window.mouse_position();
            let past = f32::from((mouse.y - place.bottom()).max(px(0.)) - (place.top() - mouse.y).max(px(0.)));
            if selection.is_dragging() && past != 0. && list.max_offset_for_scrollbar().y >= px(1.) {
                selection.drag_to(mouse);
                list.scroll_by(px((past / 4.).clamp(-30., 30.)));
                window.on_next_frame(move |_, cx| cx.notify(view));
            }
        };
        canvas(measure, |_, (), _, _| ()).absolute().size_0()
    }

    /// Scrolls with the keys. `true`: it was one of them.
    fn press(&mut self, keys: &Keystroke) -> bool {
        let page = f32::from(self.list.viewport_bounds().size.height * 0.875).min(MEASURED);
        let is_plain = !keys.modifiers.control && !keys.modifiers.alt && !keys.modifiers.platform;
        let by = match keys.key.as_str() {
            "up" if is_plain => -LINE,
            "down" if is_plain => LINE,
            "pageup" => -page,
            "pagedown" => page,
            "space" if is_plain && keys.modifiers.shift => -page,
            "space" if is_plain => page,
            "home" => {
                self.scroll_to_top();
                return true;
            }
            "end" => {
                self.scroll_to_end();
                return true;
            }
            _ => return false,
        };
        self.list.scroll_by(px(by));
        let (at, end) = (offset(&self.list), f32::from(self.list.max_offset_for_scrollbar().y));
        if follows(false, by, end - at) {
            self.scroll_to_end();
        }
        true
    }

    /// As the user left it, else `None`.
    fn is_open(&self, name: &str) -> Option<bool> {
        self.opened.get(name).copied()
    }

    /// What the user opens stays where they see it, so the chat does not run on to its end.
    fn set_open(&mut self, name: String, is_open: bool) {
        self.opened.insert(name, is_open);
        self.list.pause_following_tail();
    }

    /// The selected text, with that of the parts between that were never drawn.
    fn selected_text(&self, ui: &Ui) -> Option<String> {
        let mut pieces = ui.selection.pieces()?;
        for index in pieces.start.0..=pieces.end.0 {
            let Some(message) = self.rows.message(index) else { break };
            for row in self.rows.of(index) {
                let Some(Row { part, .. }) = self.rows.row(row) else { continue };
                let first = TextKey(index, part.place() * TEXTS_OF_PART);
                let end = TextKey(index, first.1 + TEXTS_OF_PART);
                let is_inside = pieces.start < first && end <= pieces.end;
                if is_inside
                    && pieces.texts.range(first..end).next().is_none()
                    && let Some(text) = text_of(&message.item, &message.text, part)
                {
                    pieces.texts.insert(first, text);
                }
            }
        }
        pieces.join()
    }

    fn select_all(&self, selection: &Selection) {
        selection.select_between(TextKey::default(), TextKey(self.rows.messages(), 0));
    }
}

/// What a part of a message says, for a copy.
fn text_of(item: &HistoryItem, reply: &str, part: Part) -> Option<String> {
    let text = match part {
        Part::Question => item.content.clone(),
        Part::Error => item.error.clone()?,
        Part::Thoughts if is_thinking_collapsed(item) => return None,
        Part::Thoughts if item.role == ChatRole::Thinking => item.content.clone(),
        Part::Thoughts => item.thinking.clone()?,
        Part::Reply => reply.into(),
        Part::Tool(call) => {
            let call = item.tool_calls.get(call)?;
            if !status::shows_body(call, knox_view::tools::collapse::is_collapsed(call)) {
                return None;
            }
            let code = knox_view::tools::args::streamed_code(call).code;
            if code.is_empty() { output::text(call) } else { code }
        }
        _ => return None,
    };
    Some(text).filter(|text| !text.trim().is_empty())
}

/// A row while it is drawn.
struct Drawing<'a, 'b> {
    ui: &'a Ui,
    chat: &'a mut Transcript,
    /// The place of the message in the chat.
    index: usize,
    item: Arc<HistoryItem>,
    /// The reply as it is shown.
    text: Rc<str>,
    made: Rc<Made>,
    keys: Keys,
    window: &'a mut Window,
    cx: &'a mut Context<'b, KnoxView>,
}

fn shows_chat(ui: &Ui) -> bool {
    matches!(ui.state.route, Route::Chat | Route::History)
}

impl KnoxView {
    fn press_in_chat(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        // A field, a button or a card in the chat has keys of its own.
        let is_here = self.transcript.focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        if is_here && self.transcript.press(&event.keystroke) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// What is selected in the chat, or in the page that shows.
    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let ui = self.ui(cx);
        let text = if shows_chat(&ui) { self.transcript.selected_text(&ui) } else { ui.selection.text() };
        let Some(text) = text else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        let ui = self.ui(cx);
        if shows_chat(&ui) {
            self.transcript.select_all(&ui.selection)
        } else {
            ui.selection.select_all()
        }
        cx.notify();
    }

    fn draw_row(&mut self, ui: &Ui, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(Row { message, part }) = self.transcript.rows.row(index) else { return div().into_any_element() };
        let Some((message, shown)) = message.and_then(|message| Some((message, self.transcript.rows.message(message)?))) else {
            return match part {
                // With a height, because a row without one is never drawn.
                Part::Space => div().h(px(self.transcript.scroll.space.get().max(8.))).into_any_element(),
                Part::Retry => notices::draw_retry(ui),
                Part::Recipe => self.transcript.draw_recipe(ui, window, cx),
                Part::Asked(question) => self.transcript.draw_question_of_child(ui, question, window, cx),
                _ => div().into_any_element(),
            };
        };
        let (item, text, made) = (shown.item.clone(), shown.text.clone(), shown.made.clone());
        let place = self.transcript.rows.of(message);
        let (is_first, is_last) = (index == place.start, index + 1 == place.end);
        let keys = Keys::of_part(message, part.place());
        let id = ElementId::Name(format!("{}:{}", item.id, part.place()).into());
        if part == Part::Question {
            let mut keys = keys;
            let question = if self.transcript.is_edited_above(ui, message) {
                div().child(label(SharedString::from(item.content.clone()))).into_any_element()
            } else {
                self.composer.draw_message(ui, message, &mut keys, window, cx)
            };
            return div().id(id).w_full().px(px(8.)).pt(px(8.)).pb(px(if is_last { 10. } else { 4. })).child(question).into_any_element();
        }
        let mut drawing = Drawing { ui, chat: &mut self.transcript, index: message, item, text, made, keys, window, cx };
        let content = drawing.draw(part);
        drawing.frame(content, id, part, is_first, is_last)
    }
}

impl Drawing<'_, '_> {
    fn draw(&mut self, part: Part) -> AnyElement {
        match part {
            Part::Context => self.context(),
            Part::Activity => self.activity(),
            Part::Waiting => self.waiting(),
            Part::Error => self.error(),
            Part::Thoughts => self.thoughts(),
            Part::Reply => self.reply(),
            Part::Tickets => self.tickets(),
            Part::Hold => self.hold(),
            Part::Dots => self.dots(),
            Part::Actions => self.actions(),
            Part::Tool(call) => self.tool(call),
            Part::Asked(question) => self.chat.draw_question_of_child(self.ui, question, self.window, self.cx),
            Part::Results => self.results(),
            Part::Strategy => self.strategy(),
            Part::Space | Part::Question | Part::Recipe | Part::Retry => div().into_any_element(),
        }
    }

    /// The parts of a message look like one box: the first has its top, the last its bottom.
    fn frame(&self, content: AnyElement, id: ElementId, part: Part, is_first: bool, is_last: bool) -> AnyElement {
        let is_reply = self.item.role == ChatRole::Assistant && part != Part::Error;
        let top = if !is_first {
            0.
        } else if is_reply {
            8.
        } else {
            2.
        };
        let frame = div().id(id).relative().w_full().px(px(10.)).pt(px(top)).pb(px(if is_last { 10. } else { 0. }));
        let line = (is_reply && is_first).then(|| message::line_above(self.ui));
        frame.children(line).child(content).into_any_element()
    }

    fn has_pending(&self) -> bool {
        shows_edit_actions(&self.ui.state, pending(&self.ui.state.chat.apply_states).next().is_some())
    }
}
