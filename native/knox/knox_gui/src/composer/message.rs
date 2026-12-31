// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A message that the user sent. A click makes it an editor. What was changed there and not sent stays until the session goes.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, Div, ExternalPaths, FocusHandle, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use knox_types::ChatRole;
use knox_view::controller::Controller;
use knox_view::input::Doc;
use knox_view::state::{ChatMode, History, HistoryItem, Target};
use knox_view::transcript::{has_progress, last_user, shows_code_to_edit, user_doc};

use super::editor::{Editor, placeholder_key};
use super::images::drop_hint;
use super::palette::{Palette, look_inside};
use super::{Composer, Drag, chips, document, input_bar, text_box};
use crate::look::fade;
use crate::rich_text::{Keys, PICTURE_SPACE, RichText, plain};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{column, reveals};

/// How long the frame of a question that waits for its answer takes to shine once.
const SHINE: Duration = Duration::from_millis(2400);

#[derive(Clone, Default, PartialEq)]
struct Draft {
    doc: Doc,
    images: Vec<String>,
}

#[derive(Default)]
pub struct Messages {
    pub(super) editor: Option<Editor>,
    /// The message that is edited.
    open: Option<String>,
    /// What it has now.
    latest: Draft,
    drafts: HashMap<String, Draft>,
    session: String,
    /// The message on which the mouse went down.
    pub(super) pressed: Option<usize>,
    /// Everything that belongs to the editor. It closes when the keyboard goes elsewhere.
    place: Option<(FocusHandle, Subscription)>,
}

impl Messages {
    /// Closes the editor. What was typed there and not sent stays.
    fn close(&mut self, history: &History) {
        let Some(id) = self.open.take() else { return };
        let latest = std::mem::take(&mut self.latest);
        if history.iter().any(|item| item.id == id && (latest.doc != user_doc(item) || latest.images != item.images)) {
            self.drafts.insert(id, latest);
        }
    }
}

impl Composer {
    /// A message of the user in the transcript.
    pub fn draw_message(&mut self, ui: &Ui, index: usize, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.draw_start(ui, index, usize::MAX, keys, window, cx)
    }

    /// [`Self::draw_message`], with at most `lines` of its text unless it is being edited.
    pub fn draw_start(&mut self, ui: &Ui, index: usize, lines: usize, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let chat = &ui.state.chat;
        let Some(item) = chat.history.get(index).filter(|item| item.role == ChatRole::User) else { return div().into_any_element() };
        if self.messages.session != chat.session_id {
            // The first message gives the session its id.
            if !self.messages.session.is_empty() {
                self.messages.drafts.clear();
            }
            self.messages.session.clone_from(&chat.session_id);
        }
        let is_edit_mode = shows_code_to_edit(chat.mode, index);
        let code = is_edit_mode.then(|| self.code_to_edit.draw(ui, keys, window, cx));
        let is_edited = chat.editing_user == Some(index);
        let is_open = self.messages.open.as_ref() == Some(&item.id);
        if is_edited && !is_open {
            let id = item.id.clone();
            cx.defer_in(window, move |view, window, cx| view.open_message(&id, true, window, cx));
        } else if chat.editing_user.is_none() && is_open {
            // It was sent.
            self.messages.open = None;
        }
        if is_edit_mode && chat.editing_user.is_none() {
            // The only message of Edit mode is where the next one is written, so its bar always shows.
            let id = item.id.clone();
            cx.defer_in(window, move |view, window, cx| {
                view.controller().begin_edit(index);
                view.open_message(&id, false, window, cx);
            });
        }
        let inside = Ui { look: look_inside(&ui.look), ..ui.clone() };
        let palette = Palette::of(&inside.look);
        let content =
            if is_edited { self.edited(&inside, &palette, &item.id, keys, window, cx) } else { self.sent(&inside, &palette, (index, item), lines, keys, cx) };
        let hint = (self.drag.as_ref() == Some(&Drag::Message(item.id.clone())) && cx.has_active_drag()).then(|| drop_hint(ui));
        let over = Drag::Message(item.id.clone());
        let place = SharedString::from(format!("message:{}", item.id));
        let content = content
            .id(place)
            .relative()
            .children(hint)
            .on_drag_move::<ExternalPaths>(cx.listener(move |view, event, _, cx| view.drag_over(&over, event, cx)))
            .on_drop::<ExternalPaths>(cx.listener(move |view, paths: &ExternalPaths, _, cx| {
                view.composer.drag = None;
                if view.controller().store.read(|state| state.chat.editing_user != Some(index)) {
                    view.controller().begin_edit(index);
                }
                view.drop_files(Target::EditedMessage, paths.paths(), cx);
            }));
        let shines = chat.is_streaming && last_user(&chat.history) == Some(index) && !has_progress(&chat.history, index);
        column(0.).w_full().children(code).child(frame(ui, &palette, shines, content)).into_any_element()
    }

    fn sent(&mut self, ui: &Ui, palette: &Palette, (index, item): (usize, &HistoryItem), lines: usize, keys: &mut Keys, cx: &mut Context<KnoxView>) -> Div {
        let draft = self.messages.drafts.get(&item.id);
        let doc = draft.map_or_else(|| user_doc(item), |draft| draft.doc.clone());
        let images: Vec<&str> = draft.map_or(&item.images, |draft| &draft.images).iter().map(String::as_str).collect();
        let content = document::to_field(&doc, None);
        let thumbs = self.images.draw(ui, &images, "historicalImageAlt", None);
        let cards = self.cards.draw(ui, &content.cards, None, keys, cx);
        let row_height = (ui.size() * 1.6).round();
        let mut text = RichText::new(ui.size(), row_height);
        let font = gpui::font(ui.font.clone());
        let color = ui.color("editor.foreground");
        let mut at = 0;
        for chip in content.chips.iter() {
            text.push(&content.text[at..chip.range.start], font.clone(), color);
            chips::push(&mut text, ui, palette, &chip.value, &content.text[chip.range.clone()], &font);
            at = chip.range.end;
        }
        text.push(&content.text[at..], font, color);
        let name = if content.text.is_empty() { ui.text(placeholder_key(ui)) } else { content.text.replace(PICTURE_SPACE, "").into() };
        let text = if text.is_empty() {
            div().italic().text_color(palette.placeholder()).child(name.clone()).into_any_element()
        } else {
            Rc::new(text).draw(keys.next(), &ui.selection).into_any_element()
        };
        let open = cx.listener(move |view, event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if matches!(event, ClickEvent::Keyboard(_)) {
                view.controller().begin_edit(index);
            }
        });
        let body = reveals(div().id("sent"))
            .role(Role::Button)
            .aria_label(name)
            .tab_index(0)
            .w_full()
            .py(px(8.))
            .line_height(px(row_height))
            .cursor_text()
            .rounded(px(2.))
            .border_1()
            .border_color(fade(palette.main, 0.))
            .focus_visible(|style| style.border_color(palette.main))
            .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, _| view.composer.messages.pressed = Some(index)))
            .on_click(open)
            .child(if lines == usize::MAX { text } else { div().max_h(px(lines as f32 * row_height)).overflow_hidden().child(text).into_any_element() });
        text_box(palette, false).children(thumbs).children(cards).child(body)
    }

    fn edited(&mut self, ui: &Ui, palette: &Palette, id: &str, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let target = Target::EditedMessage;
        let composer = &ui.state.composer;
        let place = self.messages.place.get_or_insert_with(|| {
            let place = cx.focus_handle();
            let left = cx.on_focus_out(&place, window, |view, _, window, cx| view.left_message(window, cx));
            (place, left)
        });
        let place = place.0.clone();
        let editor = self.messages.editor.get_or_insert_with(|| Editor::new(ui, palette, target, window, cx));
        editor.update(&composer.edited_doc, composer.caret, id, cx);
        if self.messages.open.as_deref() == Some(id)
            && (self.messages.latest.doc != composer.edited_doc || self.messages.latest.images != composer.historical_images)
        {
            self.messages.latest = Draft { doc: composer.edited_doc.clone(), images: composer.historical_images.clone() };
        }
        let urls: Vec<&str> = composer.historical_images.iter().map(String::as_str).collect();
        let remove = |index: usize, controller: &std::sync::Arc<Controller>| {
            controller.store.update_if(|state| {
                let is_there = index < state.composer.historical_images.len();
                if is_there {
                    state.composer.historical_images.remove(index);
                }
                is_there
            });
        };
        let thumbs = self.images.draw(ui, &urls, "historicalImageAlt", Some(Rc::new(remove)));
        let blocks = editor.field.read(cx).buffer.cards().to_vec();
        let cards = self.cards.draw(ui, &blocks, Some(target), keys, cx);
        let caret = editor.field.read(cx).caret_bounds().unwrap_or_default();
        let text = editor.draw(ui, palette, target, window, cx);
        let picker = self.picker.draw(ui, target, caret, window, cx);
        let bar = input_bar::draw(ui, palette, target, self.width);
        text_box(palette, place.contains_focused(window, cx)).track_focus(&place).children(thumbs).children(cards).child(text).child(bar).children(picker)
    }
}

/// The box around a message. It shines while the answer has not begun.
fn frame(ui: &Ui, palette: &Palette, shines: bool, content: impl IntoElement) -> AnyElement {
    let none = fade(palette.main, 0.);
    let frame = div().w_full().rounded(px(8.)).overflow_hidden().bg(palette.background).border_1().child(content);
    if !shines {
        return frame.border_color(palette.edge.unwrap_or(none)).when(palette.edge.is_some(), |frame| frame.shadow_md()).into_any_element();
    }
    let color = ui.primary();
    let frame = frame.border_color(color).shadow(vec![gpui::BoxShadow {
        color: fade(color, 0.3).into(),
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(12.),
        spread_radius: px(0.),
        inset: false,
    }]);
    if ui.reduces_motion {
        return frame.into_any_element();
    }
    let animation = Animation::new(SHINE).repeat();
    frame
        .with_animation("shine", animation, move |frame, at| frame.border_color(fade(color, 0.35 + 0.65 * (at * std::f32::consts::TAU).sin().abs())))
        .into_any_element()
}

impl KnoxView {
    /// The mouse button went up. It does not matter where: the editor that closed when the button went down may have moved the message.
    pub(super) fn released(&mut self) {
        // A drag over the text selects it.
        if let Some(index) = self.composer.messages.pressed.take().filter(|_| self.selection.is_empty()) {
            self.controller().begin_edit(index);
        }
    }

    /// The controller made this message the one that is edited. What was typed into it before comes back.
    fn open_message(&mut self, id: &str, takes_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        let store = &controller.store;
        let is_edited = store.read(|state| state.chat.editing_user.and_then(|index| state.chat.history.get(index)).is_some_and(|item| item.id == id));
        if !is_edited || self.composer.messages.open.as_deref() == Some(id) {
            return;
        }
        let history = store.read(|state| state.chat.history.clone());
        self.composer.messages.close(&history);
        if let Some(draft) = self.composer.messages.drafts.remove(id) {
            store.update(|state| {
                let caret = draft.doc.end();
                state.composer.set_doc(Target::EditedMessage, draft.doc, Some(caret));
                // An image that was dropped on it is there already.
                let new = std::mem::replace(&mut state.composer.historical_images, draft.images);
                let known = state.chat.editing_user.and_then(|index| state.chat.history.get(index)).map_or(0, |item| item.images.len());
                state.composer.historical_images.extend(new.into_iter().skip(known));
            });
        }
        self.composer.messages.open = Some(id.to_owned());
        self.composer.messages.latest = store.read(|state| Draft { doc: state.composer.edited_doc.clone(), images: state.composer.historical_images.clone() });
        if takes_focus {
            self.focus_editor_of(Target::EditedMessage, window, cx);
        }
        cx.notify();
    }

    /// The keyboard went out of the editor of a message.
    fn left_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It also seems to go when the window does.
        if self.composer.messages.place.as_ref().is_some_and(|(place, _)| place.contains_focused(window, cx)) {
            return;
        }
        let controller = self.controller().clone();
        let state = controller.store.snapshot();
        if state.composer.picker.as_ref().is_some_and(|picker| picker.target == Target::EditedMessage) {
            controller.close_picker();
        }
        if state.chat.mode == ChatMode::Edit {
            return;
        }
        // Another one may have been opened already.
        let is_open =
            state.chat.editing_user.and_then(|index| state.chat.history.get(index)).is_some_and(|item| self.composer.messages.open.as_ref() == Some(&item.id));
        if is_open {
            self.composer.messages.latest = Draft { doc: state.composer.edited_doc.clone(), images: state.composer.historical_images.clone() };
            self.composer.messages.close(&state.chat.history);
            controller.cancel_edit();
        }
    }
}

/// The text of a chip in a message that is not edited.
pub(super) fn chip_run(palette: &Palette, font: &gpui::Font) -> gpui::TextRun {
    gpui::TextRun { background_color: Some(fade(palette.chip(), 0.15).into()), ..plain(font.clone(), palette.chip()) }
}
