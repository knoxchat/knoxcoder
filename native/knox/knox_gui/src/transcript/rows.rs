// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The rows of the chat. A message is several of them, so that opening or changing one part of it leaves the others where they are.
//!
//! While a reply streams only its own rows are made anew: what is above keeps its height, whatever the length of the chat.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use knox_types::{ChatRole, ToolStatus};
use knox_util::js;
use knox_view::state::{ChatMode, History, HistoryItem, State};
use knox_view::tools::names::{ToolKind, kind};
use knox_view::transcript::{floats_last_user, has_progress, last_user, reply_text, shows_thinking_placeholder};
use knox_view::{activity, org};

use super::context_peek;
use crate::widgets::LongList;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Keeps a short chat at the bottom, next to the composer.
    Space,
    /// What the user wrote.
    Question,
    /// What was attached to it.
    Context,
    /// The steps of a finished turn.
    Activity,
    /// Nothing has come back yet.
    Waiting,
    Error,
    Thoughts,
    Reply,
    /// Tickets of the Department that the reply names.
    Tickets,
    /// Why the loop went on after the reply.
    Hold,
    /// The model thinks and does not say what.
    Dots,
    Actions,
    /// The call with this number.
    Tool(usize),
    /// A question of a subagent, by its place in `child_calls`.
    Asked(usize),
    /// What the tools gave to the model.
    Results,
    /// The model repeats itself.
    Strategy,
    /// A recipe that answers or helps.
    Recipe,
    /// The stream failed and is tried again.
    Retry,
}

impl Part {
    /// Its place among all parts that a message can have, in the order in which they are read.
    pub fn place(self) -> usize {
        match self {
            Self::Space => 0,
            Self::Question => 1,
            Self::Context => 2,
            Self::Activity => 3,
            Self::Waiting => 4,
            Self::Error => 5,
            Self::Thoughts => 6,
            Self::Reply => 7,
            Self::Tickets => 8,
            Self::Hold => 9,
            Self::Dots => 10,
            Self::Actions => 11,
            Self::Results => 12,
            Self::Recipe => 13,
            Self::Retry => 14,
            Self::Tool(call) => 16 + call.min(2900),
            Self::Asked(question) => 3000 + question,
            Self::Strategy => 4000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// `None`: before the first or after the last message.
    pub message: Option<usize>,
    pub part: Part,
}

/// What was made of a message to draw it: read once, kept until the message changes.
#[derive(Default)]
pub struct Made(RefCell<HashMap<(usize, &'static str), Rc<dyn Any>>>);

impl Made {
    /// `slot` tells the calls of a message apart.
    pub fn get<T: 'static>(&self, slot: usize, name: &'static str, make: impl FnOnce() -> T) -> Rc<T> {
        let known = self.0.borrow().get(&(slot, name)).cloned().and_then(|made| made.downcast::<T>().ok());
        known.unwrap_or_else(|| {
            let made = Rc::new(make());
            self.0.borrow_mut().insert((slot, name), made.clone());
            made
        })
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

/// What decides about the parts of a message besides the message itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    is_last: bool,
    is_streaming: bool,
    floats: bool,
    has_activity: bool,
    waits: bool,
    /// The one before says the same.
    is_repeated: bool,
    /// More of the answer follows in the next message.
    goes_on: bool,
    shows_dots: bool,
    has_board: bool,
    /// Questions of subagents after the call with this number.
    asked: Option<(usize, usize)>,
}

pub struct Message {
    pub item: Arc<HistoryItem>,
    /// The reply as it is shown.
    pub text: Rc<str>,
    pub made: Rc<Made>,
    place: Place,
    parts: Vec<Part>,
}

/// What is the same for all messages.
#[derive(Clone, Debug, Default, PartialEq)]
struct Given {
    mode: ChatMode,
    is_streaming: bool,
    is_gathering: bool,
    has_board: bool,
    children: usize,
    last_user: Option<usize>,
    floats: bool,
    language: knox_util::i18n::Language,
}

#[derive(Default)]
pub struct Rows {
    session: Option<String>,
    given: Given,
    /// Of the chat that the rows were made for.
    revision: u64,
    messages: Vec<Message>,
    /// The first row of each message in the list.
    first: Vec<usize>,
    tail: Vec<Part>,
}

/// The rows that the list has before the first message.
const HEAD: usize = 1;

impl Rows {
    pub fn count(&self) -> usize {
        self.end() + self.tail.len()
    }

    /// The row after the last message.
    fn end(&self) -> usize {
        self.first.last().zip(self.messages.last()).map_or(HEAD, |(first, last)| first + last.parts.len())
    }

    pub fn row(&self, index: usize) -> Option<Row> {
        if index < HEAD {
            return Some(Row { message: None, part: Part::Space });
        }
        if index >= self.end() {
            return self.tail.get(index - self.end()).map(|part| Row { message: None, part: *part });
        }
        let message = self.first.partition_point(|first| *first <= index).checked_sub(1)?;
        self.messages[message].parts.get(index - self.first[message]).map(|part| Row { message: Some(message), part: *part })
    }

    pub fn messages(&self) -> usize {
        self.messages.len()
    }

    /// The question that stands above the list while the reply to it streams.
    pub fn floating(&self) -> Option<usize> {
        self.given.last_user.filter(|_| self.given.floats)
    }

    pub fn message(&self, index: usize) -> Option<&Message> {
        self.messages.get(index)
    }

    /// The rows of a message in the list.
    pub fn of(&self, message: usize) -> Range<usize> {
        let Some((first, own)) = self.first.get(message).zip(self.messages.get(message)) else { return 0..0 };
        *first..first + own.parts.len()
    }

    pub fn index_of(&self, message: usize, part: Part) -> Option<usize> {
        let place = self.messages.get(message)?.parts.iter().position(|own| *own == part)?;
        Some(self.first[message] + place)
    }

    /// The last question whose row is above the row `top`.
    pub fn question_above(&self, top: usize) -> Option<usize> {
        let until = self.first.partition_point(|first| *first < top);
        self.messages[..until].iter().rposition(|message| message.parts.first() == Some(&Part::Question))
    }

    /// The calls with a card, from the top to the bottom.
    pub fn calls(&self) -> impl DoubleEndedIterator<Item = (usize, &str)> {
        self.messages.iter().zip(&self.first).flat_map(|(message, first)| {
            message.parts.iter().enumerate().filter_map(move |(place, part)| match part {
                Part::Tool(call) => Some((first + place, message.item.tool_calls.get(*call)?.id.as_str())),
                _ => None,
            })
        })
    }

    pub fn clear_made(&self) {
        self.messages.iter().for_each(|message| message.made.clear());
    }

    /// Follows the state, and tells the list what changed. `true`: another session is open.
    pub fn update(&mut self, state: &State, list: &LongList) -> bool {
        let chat = &state.chat;
        let is_other = self.session.as_deref() != Some(&chat.session_id);
        if is_other {
            *self = Self { session: Some(chat.session_id.clone()), ..Self::default() };
        }
        // A chat of thousands of messages is looked through only when it changed.
        let is_same = !is_other && self.is_of(&chat.history);
        let given = Given {
            mode: chat.mode,
            is_streaming: chat.is_streaming,
            is_gathering: chat.is_gathering_context,
            has_board: state.org.board.as_ref().is_some_and(|board| board.is_on()),
            children: chat.child_calls.len(),
            last_user: last_user(&chat.history),
            // It stays when the user scrolls up: to put it back into the text would push down what they read.
            floats: floats_last_user(chat, true),
            language: state.language,
        };
        if !is_same || given != self.given {
            let same = self.messages.iter().zip(chat.history.iter()).take_while(|(old, new)| Arc::ptr_eq(&old.item, new)).count();
            // The last message also depends on whether another one follows it.
            let mut from = same.min(self.messages.len().saturating_sub(1));
            if given != self.given {
                let was = &self.given;
                let asks = if given.mode != was.mode || given.has_board != was.has_board || given.language != was.language { Some(0) } else { None };
                from = [asks, was.last_user, given.last_user].into_iter().flatten().fold(from, usize::min);
            }
            // The steps of a turn are shown below its question.
            from = chat.history.iter().take(from + 1).rposition(|item| item.role == ChatRole::User).unwrap_or(0).min(from);
            self.given = given;
            self.replace(state, from, list);
            self.revision = chat.history.revision();
        }
        let tail = tail(state);
        if tail != self.tail || is_other {
            let end = self.end();
            if !is_other {
                list.splice(end..end + self.tail.len(), tail.len());
            }
            self.tail = tail;
        }
        if is_other {
            list.reset(self.count());
        }
        debug_assert_eq!(list.item_count(), self.count());
        is_other
    }

    /// A chat that was loaded anew can have the same revision, but not the same messages.
    fn is_of(&self, history: &History) -> bool {
        let last = self.messages.last().map(|message| Arc::as_ptr(&message.item));
        self.revision == history.revision() && self.messages.len() == history.len() && last == history.last().map(Arc::as_ptr)
    }

    /// Makes the messages from `from` on anew where they changed.
    fn replace(&mut self, state: &State, from: usize, list: &LongList) {
        let history = &state.chat.history;
        let mut old = self.messages.split_off(from.min(self.messages.len()));
        let start = self.first.get(from).copied().unwrap_or_else(|| self.end());
        self.first.truncate(from);
        let shared = old.iter().rev().zip(history.iter().rev()).take_while(|(old, new)| Arc::ptr_eq(&old.item, new)).count();
        let shared = shared.min(history.len() - from.min(history.len()));
        // The ids tell a changed message from another one that took its place.
        let before: Vec<(Arc<HistoryItem>, Part)> = old.iter().flat_map(|message| message.parts.iter().map(|part| (message.item.clone(), *part))).collect();
        let gone = old.len() - shared;
        let mut kept = old.split_off(gone).into_iter();
        let mut old = old.into_iter();
        for (index, item) in history.iter().enumerate().skip(from) {
            let known = if index >= history.len() - shared { kept.next() } else { old.next() };
            let known = known.filter(|known| Arc::ptr_eq(&known.item, item));
            let text = known
                .as_ref()
                .map_or_else(|| Rc::from(if item.role == ChatRole::Assistant { reply_text(item) } else { String::new() }), |known| known.text.clone());
            let place = self.place(state, index, &text);
            let message = match known {
                Some(known) if known.place == place => known,
                known => {
                    let parts = parts(item, &place, &text);
                    Message { item: item.clone(), text, made: known.map(|known| known.made).unwrap_or_default(), place, parts }
                }
            };
            self.first.push(self.end());
            self.messages.push(message);
        }
        let after: Vec<(&Arc<HistoryItem>, Part)> =
            self.messages[from.min(self.messages.len())..].iter().flat_map(|message| message.parts.iter().map(|part| (&message.item, *part))).collect();
        let is_same = |(old, part): &(Arc<HistoryItem>, Part), (new, new_part): &(&Arc<HistoryItem>, Part)| old.id == new.id && part == new_part;
        let head = before.iter().zip(&after).take_while(|(old, new)| is_same(old, new)).count();
        let rest = before[head..].iter().rev().zip(after[head..].iter().rev()).take_while(|(old, new)| is_same(old, new)).count();
        let (old_end, new_end) = (before.len() - rest, after.len() - rest);
        let changed = |place: &usize| {
            let old = if *place < head { &before[*place] } else { &before[*place + before.len() - after.len()] };
            !Arc::ptr_eq(&old.0, after[*place].0)
        };
        let changed: Vec<usize> = (0..head).chain(new_end..after.len()).filter(changed).collect();
        if old_end > head || new_end > head {
            list.splice(start + head..start + old_end, new_end - head);
        }
        if let (Some(first), Some(last)) = (changed.first(), changed.last()) {
            list.remeasure_items(start + first..start + last + 1);
        }
    }

    fn place(&self, state: &State, index: usize, text: &str) -> Place {
        let (chat, given) = (&state.chat, &self.given);
        let history = &chat.history;
        let item = &history[index];
        let is_last = index + 1 == history.len();
        let place = Place { is_last, is_streaming: is_last && given.is_streaming, ..Place::default() };
        match item.role {
            ChatRole::User => {
                let is_newest = given.last_user == Some(index);
                Place {
                    floats: is_newest && given.floats,
                    has_activity: !is_newest && given.mode == ChatMode::Agent && !activity::steps(history, index, false).is_empty(),
                    waits: is_newest && given.mode != ChatMode::Agent && given.is_streaming && !has_progress(history, index),
                    ..place
                }
            }
            ChatRole::Assistant => {
                let before = self.messages[..index].iter().rev().find(|message| message.item.role != ChatRole::Thinking);
                let runs = |status| matches!(status, ToolStatus::Calling | ToolStatus::Generated);
                let asking = item.tool_calls.iter().rposition(|call| runs(call.status) && kind(&call.name) == ToolKind::Subagent);
                Place {
                    is_repeated: !text.is_empty() && before.is_some_and(|before| before.item.role == ChatRole::Assistant && *before.text == *text),
                    goes_on: history.get(index + 1).is_some_and(|next| matches!(next.role, ChatRole::Assistant | ChatRole::Thinking)),
                    shows_dots: is_last && shows_thinking_placeholder(chat, item, state.models.shows_thinking()),
                    has_board: given.has_board && !place.is_streaming && !org::ticket_ids(text).is_empty(),
                    asked: asking.map(|call| (call, given.children)).filter(|(_, count)| *count > 0),
                    ..place
                }
            }
            // Hidden thoughts that follow each other say nothing more.
            ChatRole::Thinking => {
                let is_hidden = |item: &HistoryItem| item.role == ChatRole::Thinking && item.redacted_thinking.as_deref().is_some_and(|text| !text.is_empty());
                Place { is_repeated: is_hidden(item) && index.checked_sub(1).is_some_and(|before| is_hidden(&history[before])), ..place }
            }
            _ => place,
        }
    }
}

/// The loop stopped a call that did the same as those before it.
fn is_stuck(item: &HistoryItem) -> bool {
    let mut outputs = item.tool_calls.iter().flat_map(|call| &call.output_items);
    outputs.any(|output| output.description.as_deref() == Some("doom-loop") || matches!(output.name.as_deref(), Some("Doom loop" | "循环检测")))
}

fn parts(item: &HistoryItem, place: &Place, text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |part, is_shown| {
        if is_shown {
            parts.push(part);
        }
    };
    let has_thoughts = item.thinking.as_deref().is_some_and(|text| !js::trim(text).is_empty());
    match item.role {
        ChatRole::User => {
            add(Part::Question, !place.floats);
            add(Part::Context, item.context_items.iter().any(|item| !item.hidden));
            add(Part::Activity, place.has_activity);
            add(Part::Waiting, place.waits);
        }
        ChatRole::Thinking => add(Part::Thoughts, !place.is_repeated),
        ChatRole::Tool => {
            add(Part::Results, !context_peek::results(item).is_empty());
            add(Part::Strategy, place.is_last && !place.is_streaming && is_stuck(item));
        }
        ChatRole::Assistant if item.error.is_some() => add(Part::Error, true),
        ChatRole::Assistant => {
            let shows_reply = !place.is_repeated && (!text.is_empty() || !item.images.is_empty());
            add(Part::Thoughts, has_thoughts && !(place.is_repeated && item.tool_calls.is_empty()));
            add(Part::Reply, shows_reply);
            add(Part::Tickets, shows_reply && place.has_board);
            add(Part::Hold, item.hold.is_some());
            add(Part::Dots, place.shows_dots);
            add(Part::Actions, shows_reply && !place.goes_on);
            for call in 0..item.tool_calls.len() {
                add(Part::Tool(call), true);
                let questions = place.asked.filter(|(at, _)| *at == call).map_or(0, |(_, count)| count);
                (0..questions).for_each(|question| add(Part::Asked(question), true));
            }
            add(Part::Strategy, place.is_last && !place.is_streaming && is_stuck(item));
        }
        _ => {}
    }
    parts
}

fn tail(state: &State) -> Vec<Part> {
    let chat = &state.chat;
    let mut tail = Vec::new();
    // A subagent may ask before the call that started it is in the chat.
    let runs = |status| matches!(status, ToolStatus::Calling | ToolStatus::Generated);
    let has_place = !chat.child_calls.is_empty()
        && chat.history.iter().any(|item| {
            item.role == ChatRole::Assistant
                && item.error.is_none()
                && item.tool_calls.iter().any(|call| runs(call.status) && kind(&call.name) == ToolKind::Subagent)
        });
    if !has_place {
        tail.extend((0..chat.child_calls.len()).map(Part::Asked));
    }
    if state.recipes.current.is_some() {
        tail.push(Part::Recipe);
    }
    if chat.is_streaming && chat.stream_retry.is_some() {
        tail.push(Part::Retry);
    }
    tail
}
