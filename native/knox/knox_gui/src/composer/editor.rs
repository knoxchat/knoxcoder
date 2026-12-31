// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A field in which a message is written: the one of the composer, and the one that changes a sent message. The message is in the state.
//! What is typed goes there, and what the controller puts there comes back as one step that the user can undo.

use std::rc::Rc;

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Styled, Subscription, Window,
    div, px,
};
use knox_util::clock;
use knox_view::code_block::pending;
use knox_view::input::keys::{IME_SUBMIT_GUARD_MS, Key, KeyAction, KeyContext, KeyPress, PickerAction, PickerState, key_action};
use knox_view::input::mutate::{Trigger, detect_trigger};
use knox_view::input::{Caret, Doc};

use knox_view::state::{ChatMode, PickerKind, Target};

use super::palette::Palette;
use super::{chips, document, picker};
use crate::field::{Content, FieldEvent, FieldOptions, TextField};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Choice, MenuItem, context_menu, label};

/// The part of the window's height that the text gets before it scrolls.
const MOST_HEIGHT: f32 = 0.7;

pub struct Editor {
    pub field: Entity<TextField>,
    /// The message as the field has it.
    pub(super) doc: Doc,
    /// The session or the message that it belongs to.
    owner: String,
    _events: Subscription,
}

/// The key as [`key_action`] knows it. `None` is a key that has no meaning there.
pub fn key_press(event: &KeyDownEvent) -> Option<KeyPress> {
    let modifiers = event.keystroke.modifiers;
    let key = match event.keystroke.key.as_str() {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "space" => Key::Char(' '),
        other => {
            let mut letters = other.chars();
            Key::Char(letters.next().filter(|_| letters.next().is_none())?)
        }
    };
    Some(KeyPress { key, shift: modifiers.shift, alt: modifiers.alt, meta: modifiers.platform || modifiers.control })
}

impl Editor {
    pub fn new(ui: &Ui, palette: &Palette, target: Target, window: &mut Window, cx: &mut Context<KnoxView>) -> Self {
        let style = palette.field(ui, ui.size());
        let field = cx.new(|cx| TextField::new(FieldOptions::lines("", (1, 1)), style, window, cx));
        let (keys, pastes) = (cx.weak_entity(), cx.weak_entity());
        field.update(cx, |field, _| {
            field.on_key = Some(Rc::new(move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
                // An error means that the view has closed.
                keys.update(cx, |view, cx| view.editor_key(target, event, window, cx)).unwrap_or(false)
            }));
            field.on_paste = Some(Rc::new(move |item: &ClipboardItem, _: &mut Window, cx: &mut App| {
                pastes.update(cx, |view, cx| view.paste_into(target, item, cx)).unwrap_or(false)
            }));
        });
        let events = cx.subscribe_in(&field, window, move |view, _, event: &FieldEvent, _, cx| view.editor_event(target, *event, cx));
        Self { field, doc: Doc::default(), owner: String::new(), _events: events }
    }

    /// Takes over what the controller changed. `owner`: the session, or the message that is edited.
    pub fn update(&mut self, doc: &Doc, caret: Option<Caret>, owner: &str, cx: &mut Context<KnoxView>) {
        // The first message gives the session its id.
        let is_other = !self.owner.is_empty() && self.owner != owner;
        // What an input method composes is not in the message yet.
        if (*doc == self.doc && !is_other) || self.field.read(cx).is_composing() {
            if !is_other {
                self.owner = owner.into();
            }
            return;
        }
        self.owner = owner.into();
        self.doc = doc.clone();
        let content = document::to_field(doc, caret);
        self.field.update(cx, |field, cx| {
            let Content { text, chips, cards, .. } = &content;
            if field.buffer.text() != text || field.buffer.chips() != chips || field.buffer.cards() != cards {
                field.replace(content, cx);
            }
            if is_other {
                field.buffer.forget_history();
            }
        });
    }

    /// The text, or what the user could write while there is none.
    pub fn draw(&self, ui: &Ui, palette: &Palette, target: Target, window: &Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let style = palette.field(ui, ui.size());
        let rows = (f32::from(window.viewport_size().height) * MOST_HEIGHT / style.line_height) as usize;
        let placeholder = ui.text(placeholder_key(ui));
        let cover = chips::cover(ui, palette, &self.field);
        let is_empty = self.field.update(cx, |field, cx| {
            field.set_style(style, cx);
            field.options.rows = (1, rows.max(1));
            field.options.label = placeholder.clone();
            field.cover_chip = Some(cover);
            let picker =
                ui.state.composer.picker.as_ref().filter(|picker| picker.target == target && picker.kind == PickerKind::Mention && picker.submenu.is_none());
            let typed = picker.and_then(|_| picker::typed_mention(field.text(), field.buffer.head()));
            field.set_accent(typed.map(|range| (range, palette.main)), cx);
            field.text().is_empty()
        });
        let hint = label(placeholder).absolute().top(px(8.)).left_0().right_0().italic().text_color(palette.placeholder());
        let area = div().id("text").relative().w_full().py(px(8.)).line_height(px((ui.size() * 1.6).round())).children(is_empty.then_some(hint));
        let (ui, field) = (ui.clone(), self.field.clone());
        let has_selection = field.read(cx).selected_text().is_some();
        context_menu(&ui.clone(), "text-menu", area.child(self.field.clone()), move || {
            let run = |name: &str, command: &'static str| {
                let field = field.clone();
                Choice::new(ui.text(name), move |window, cx| _ = field.update(cx, |field, cx| field.run_command(command, window, cx)))
            };
            vec![
                run("cut", "editor.action.clipboardCutAction").disabled(!has_selection).into(),
                run("copy", "editor.action.clipboardCopyAction").disabled(!has_selection).into(),
                run("paste", "editor.action.clipboardPasteAction").into(),
                MenuItem::Separator,
                run("selectAll", "editor.action.selectAll").disabled(is_empty).into(),
            ]
        })
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = self.field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.field.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl KnoxView {
    fn editor_event(&mut self, target: Target, event: FieldEvent, cx: &mut Context<Self>) {
        let Some(field) = self.composer.editor(target).map(|editor| editor.field.clone()) else { return };
        let controller = self.controller().clone();
        let store = &controller.store;
        match event {
            FieldEvent::Changed => {
                cx.notify();
                if field.read(cx).is_composing() {
                    return;
                }
                let (doc, caret) = document::to_doc(&field.read(cx).buffer);
                self.composer.typed(target, &doc);
                let opens_picker = store.read(|state| {
                    let is_open = state.composer.picker.as_ref().is_some_and(|picker| picker.target == target);
                    let is_file = || matches!(detect_trigger(&doc, Some(caret), state.chat.mode), Some(Trigger::CodeToEdit(_)));
                    target == Target::Composer || is_open || is_file()
                });
                if opens_picker {
                    controller.on_input(target, doc, Some(caret));
                } else {
                    // Typing in a sent message opens no list; its button does.
                    store.update(|state| state.composer.set_doc(target, doc, Some(caret)));
                }
            }
            FieldEvent::Moved => {
                if field.read(cx).is_composing() {
                    return;
                }
                let (doc, caret) = document::to_doc(&field.read(cx).buffer);
                if store.read(|state| state.composer.picker.as_ref().is_some_and(|picker| picker.target == target && picker.query_item.is_none())) {
                    controller.on_input(target, doc, Some(caret));
                } else {
                    store.update_if(|state| state.composer.caret.replace(caret) != Some(caret));
                }
            }
            FieldEvent::Focused | FieldEvent::Blurred if target == Target::Composer => {
                let has_focus = event == FieldEvent::Focused;
                store.update_if(|state| std::mem::replace(&mut state.composer.focused, has_focus) != has_focus);
            }
            FieldEvent::Focused | FieldEvent::Blurred | FieldEvent::Enter | FieldEvent::Escape => {}
        }
    }

    /// Takes over what the last key changed, when the next one comes before a frame. Else that key would bring back the text from before.
    fn sync_editor(&mut self, target: Target, cx: &mut Context<Self>) {
        let state = self.controller().store.snapshot();
        let Some(editor) = self.composer.editor_mut(target) else { return };
        let owner = editor.owner.clone();
        editor.update(state.composer.doc(target), state.composer.caret, &owner, cx);
    }

    /// A key in one of the editors. `false` leaves it to the field.
    fn editor_key(&mut self, target: Target, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.sync_editor(target, cx);
        let Some(editor) = self.composer.editor(target) else { return false };
        let Some(press) = key_press(event) else { return self.root_key(event, window, cx) };
        let entity = editor.field.clone();
        let (selection, end, composed_at) = {
            let field = entity.read(cx);
            (field.buffer.selection(), field.text().len(), field.composed_at)
        };
        let now = clock::now_ms();
        if matches!(press.key, Key::Enter | Key::Tab) && composed_at.is_some_and(|at| now < at + IME_SUBMIT_GUARD_MS) {
            return true;
        }
        let controller = self.controller().clone();
        let state = controller.store.snapshot();
        let open = state.composer.picker.as_ref().filter(|picker| picker.target == target);
        let is_composer = target == Target::Composer;
        let context = KeyContext {
            picker: open.map(|open| PickerState { in_submenu: open.submenu.is_some(), selected: open.selected, count: picker::rows(open).len() }),
            is_streaming: is_composer && knox_view::chrome::turn_is_active(&state),
            caret_at_start: selection == (0..0),
            caret_at_end: selection == (end..end),
            composing: false,
            composed_at,
        };
        let Some(action) = key_action(press, &context, now) else { return self.root_key(event, window, cx) };
        match action {
            KeyAction::Picker(PickerAction::Move(index)) => {
                self.composer.picker.reveals_choice = true;
                controller.store.update(|state| {
                    if let Some(picker) = &mut state.composer.picker {
                        picker.selected = index;
                    }
                });
            }
            KeyAction::Picker(PickerAction::Select) => {
                if let Some(item) = open.and_then(|open| picker::rows(open).get(open.selected).map(|item| (*item).clone())) {
                    controller.choose(&item);
                }
            }
            KeyAction::Picker(PickerAction::Close) => controller.close_picker(),
            KeyAction::ExitSubmenu => controller.close_submenu(),
            KeyAction::Submit { alt } if is_composer => controller.send(alt),
            KeyAction::Submit { alt } => controller.submit_edit(alt),
            KeyAction::NewLine => entity.update(cx, |field, cx| field.insert("\n", cx)),
            KeyAction::Undo | KeyAction::Redo => entity.update(cx, |field, cx| field.undo(action == KeyAction::Redo, cx)),
            KeyAction::HistoryPrevious if is_composer => controller.recall_input(true),
            KeyAction::HistoryNext if is_composer => controller.recall_input(false),
            KeyAction::HistoryPrevious => controller.recall_edited_input(true),
            KeyAction::HistoryNext => controller.recall_edited_input(false),
            KeyAction::Stop => controller.cancel(),
            KeyAction::AcceptDiffs if pending(&state.chat.apply_states).next().is_some() => controller.accept_all(),
            KeyAction::RejectDiffs if pending(&state.chat.apply_states).next().is_some() => controller.reject_all(),
            KeyAction::AcceptDiffs | KeyAction::RejectDiffs => {}
        }
        true
    }

    /// The trigger of a list was put at the end of a sent message by its button.
    pub(super) fn add_context_to_edited(&mut self) {
        let controller = self.controller().clone();
        let mut doc = controller.store.read(|state| state.composer.edited_doc.clone());
        knox_view::input::mutate::append_trigger(&mut doc, '@');
        let caret = doc.end();
        controller.on_input(Target::EditedMessage, doc, Some(caret));
    }
}

/// What the user could write, by the mode.
pub fn placeholder_key(ui: &Ui) -> &'static str {
    let mode: ChatMode = ui.state.chat.mode;
    knox_view::input::commands::placeholder_key(mode, !ui.state.chat.history.is_empty())
}
