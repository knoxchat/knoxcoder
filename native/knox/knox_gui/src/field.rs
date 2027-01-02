// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A text field: one line or several, with wrapping, selection, history, clipboard, input methods and chips. Every place in Knox's
//! views where the user types is one of these.

pub mod buffer;
mod draw;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AccessibleAction, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, Rgba, Role, SharedString, Size,
    StatefulInteractiveElement, Styled, Subscription, Task, UTF16Selection, WeakEntity, WeakFocusHandle, Window, div, point, px,
};
use knox_util::clock;
use knox_view::input::{CodeBlock, Inline};

use crate::rich_text::PICTURE_SPACE;
use crate::text_lines::Place;
use crate::widgets::reveals;
use buffer::{Motion, from_utf16, to_utf16};
use draw::{FieldText, Layout};

pub type Buffer = buffer::Buffer<Inline>;
pub type Chip = buffer::Chip<Inline>;

/// Everything that a field holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub text: String,
    pub chips: Vec<Chip>,
    /// See [`buffer::Buffer::cards`].
    pub cards: Rc<Vec<CodeBlock>>,
    pub caret: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldEvent {
    /// The text or its chips.
    Changed,
    /// The caret or the selection.
    Moved,
    /// In a field of one line. Several lines take it as text.
    Enter,
    Escape,
    Focused,
    Blurred,
}

/// Sizes and colours. The box around the text is the caller's to draw.
#[derive(Clone, PartialEq)]
pub struct FieldStyle {
    pub font: gpui::Font,
    pub size: f32,
    pub line_height: f32,
    pub color: Rgba,
    pub placeholder: Rgba,
    pub caret: Rgba,
    pub selection: Rgba,
    /// Text and box of a chip.
    pub chip: (Rgba, Rgba),
}

pub struct FieldOptions {
    pub is_multiline: bool,
    /// Rows that show at least, and at most before the text scrolls.
    pub rows: (usize, usize),
    pub is_password: bool,
    /// For a screen reader.
    pub label: SharedString,
}

impl FieldOptions {
    pub fn line(label: impl Into<SharedString>) -> Self {
        Self { is_multiline: false, rows: (1, 1), is_password: false, label: label.into() }
    }

    pub fn lines(label: impl Into<SharedString>, rows: (usize, usize)) -> Self {
        Self { is_multiline: true, rows, ..Self::line(label) }
    }
}

/// Sees a key or a paste before the field, and says whether it took it.
pub type OnKey = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App) -> bool>;
pub type OnPaste = Rc<dyn Fn(&ClipboardItem, &mut Window, &mut App) -> bool>;

/// Draws over the box of a chip, in this size: its picture, and what the mouse does there.
pub type CoverChip = Rc<dyn Fn(usize, &Inline, Size<Pixels>, &mut Window, &mut App) -> AnyElement>;

const BLINK: Duration = Duration::from_millis(500);

pub struct TextField {
    pub buffer: Buffer,
    pub options: FieldOptions,
    pub style: FieldStyle,
    pub placeholder: SharedString,
    pub is_disabled: bool,
    pub on_key: Option<OnKey>,
    pub on_paste: Option<OnPaste>,
    pub cover_chip: Option<CoverChip>,
    /// A part of the text that has another colour.
    accent: Option<(Range<usize>, Rgba)>,
    focus: FocusHandle,
    /// Counts the changes of the text, so that the shaped lines are kept until the next one.
    revision: u64,
    layout: Rc<RefCell<Layout>>,
    /// The caret is at the end of a wrapped row, not at the start of the next one.
    ends_row: bool,
    /// Where Up and Down go on, when a shorter row lies between.
    column: Option<Pixels>,
    is_selecting: bool,
    has_focus: bool,
    shows_caret: bool,
    blink: Option<Task<()>>,
    /// When the last composition of an input method ended, in milliseconds.
    pub composed_at: Option<i64>,
    /// Waits for the end of its menu, while that has the keyboard.
    menu: Option<Subscription>,
    _focus_changes: [Subscription; 2],
}

impl EventEmitter<FieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The field that got the focus last, in any window.
struct LastFocused(Option<WeakEntity<TextField>>);

impl Global for LastFocused {}

thread_local! {
    static LAST_FOCUS: RefCell<Option<WeakFocusHandle>> = const { RefCell::new(None) };
}

/// Whether a field has the focus in this window, for who has no `App` at hand.
pub fn has_focus(window: &Window) -> bool {
    LAST_FOCUS.with_borrow(|last| last.as_ref().and_then(WeakFocusHandle::upgrade).is_some_and(|focus| focus.is_focused(window)))
}

/// The field that has the focus in this window.
pub fn focused(window: &Window, cx: &App) -> Option<Entity<TextField>> {
    let field = cx.try_global::<LastFocused>()?.0.as_ref()?.upgrade()?;
    field.read(cx).focus.is_focused(window).then_some(field)
}

impl TextField {
    pub fn new(options: FieldOptions, style: FieldStyle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let focused = cx.on_focus(&focus, window, |field, _, cx| {
            field.has_focus = true;
            field.show_caret(cx);
            let own = cx.weak_entity();
            cx.set_global(LastFocused(Some(own)));
            LAST_FOCUS.set(Some(field.focus.downgrade()));
            cx.emit(FieldEvent::Focused);
        });
        let blurred = cx.on_blur(&focus, window, |field, _, cx| {
            (field.has_focus, field.blink, field.is_selecting) = (false, None, false);
            field.end_composition(cx);
            if field.menu.is_none() {
                cx.emit(FieldEvent::Blurred);
            }
            cx.notify();
        });
        Self {
            buffer: Buffer::default(),
            options,
            style,
            placeholder: SharedString::default(),
            is_disabled: false,
            on_key: None,
            on_paste: None,
            cover_chip: None,
            accent: None,
            focus,
            revision: 0,
            layout: Rc::default(),
            ends_row: false,
            column: None,
            is_selecting: false,
            shows_caret: false,
            has_focus: false,
            blink: None,
            menu: None,
            composed_at: None,
            _focus_changes: [focused, blurred],
        }
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// Other text, which nobody is told of. The same text keeps the caret and the history.
    pub fn set(&mut self, text: &str, chips: Vec<Chip>, cx: &mut Context<Self>) {
        if self.buffer.text() != text || self.buffer.chips() != chips {
            self.buffer.reset(text.to_owned(), chips);
            self.revision += 1;
            // Without the keyboard a line shows from its start.
            self.layout.borrow_mut().reveals_caret = self.options.is_multiline || self.blink.is_some();
            cx.notify();
        }
    }

    /// Everything is another one, which the user can undo as one step. Nobody is told of it.
    pub fn replace(&mut self, content: Content, cx: &mut Context<Self>) {
        let Content { text, chips, cards, caret } = content;
        self.buffer.replace_all(text, chips, cards, caret);
        self.revision += 1;
        (self.column, self.ends_row) = (None, false);
        self.layout.borrow_mut().reveals_caret = true;
        cx.notify();
    }

    /// Draws a part of the text in another colour, until the next call.
    pub fn set_accent(&mut self, accent: Option<(Range<usize>, Rgba)>, cx: &mut Context<Self>) {
        if self.accent != accent {
            self.accent = accent;
            self.revision += 1;
            cx.notify();
        }
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set(text, Vec::new(), cx);
    }

    pub fn set_style(&mut self, style: FieldStyle, cx: &mut Context<Self>) {
        if self.style != style {
            self.style = style;
            self.revision += 1;
            cx.notify();
        }
    }

    pub fn set_placeholder(&mut self, placeholder: SharedString, cx: &mut Context<Self>) {
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            self.revision += 1;
            cx.notify();
        }
    }

    pub fn is_composing(&self) -> bool {
        self.buffer.marked().is_some()
    }

    /// Where the caret was drawn, for a list that opens beside it.
    pub fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        self.layout.borrow().caret
    }

    /// Changes the text as an edit of the user does.
    pub fn edit(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Buffer, i64)) {
        if self.is_disabled {
            return;
        }
        edit(&mut self.buffer, clock::now_ms());
        self.revision += 1;
        (self.column, self.ends_row) = (None, false);
        cx.emit(FieldEvent::Changed);
        self.show_caret(cx);
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        cx.emit(FieldEvent::Moved);
        self.show_caret(cx);
    }

    pub fn move_by(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        (self.column, self.ends_row) = (None, false);
        self.buffer.move_by(motion, extend);
        self.moved(cx);
    }

    pub fn move_to(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        self.go_to(Place { offset, ends_row: false }, extend, cx);
    }

    fn go_to(&mut self, place: Place, extend: bool, cx: &mut Context<Self>) {
        (self.column, self.ends_row) = (None, place.ends_row);
        self.buffer.move_to(place.offset, extend);
        self.moved(cx);
    }

    /// The caret shows now and blinks from here, as long as the field has the focus.
    fn show_caret(&mut self, cx: &mut Context<Self>) {
        self.shows_caret = true;
        self.layout.borrow_mut().reveals_caret = true;
        self.blink = self.has_focus.then(|| {
            cx.spawn(async move |field, cx| {
                loop {
                    cx.background_executor().timer(BLINK).await;
                    let blinked = field.update(cx, |field, cx| {
                        field.shows_caret = !field.shows_caret;
                        cx.notify();
                    });
                    if blinked.is_err() {
                        return;
                    }
                }
            })
        });
        cx.notify();
    }

    /// One row up or down. At the first or last row, to the start or the end.
    fn move_vertically(&mut self, down: bool, rows: usize, extend: bool, cx: &mut Context<Self>) {
        let (place, column) = {
            let layout = self.layout.borrow();
            let row_height = px(self.style.line_height);
            let caret = layout.text.position_of(self.caret_place());
            let column = self.column.unwrap_or(caret.x);
            let y = if down { caret.y + row_height * rows as f32 } else { caret.y - row_height * rows as f32 };
            let place = match layout.text.height() {
                _ if y < px(0.) => Place::default(),
                height if y >= height => Place { offset: self.buffer.text().len(), ends_row: false },
                _ => self.text_place(layout.text.place_at(point(column, y + row_height / 2.))),
            };
            (place, column)
        };
        self.go_to(place, extend, cx);
        self.column = Some(column);
    }

    /// The start or the end of the row that the caret is in, which is a part of a wrapped line.
    fn row_edge(&self, end: bool) -> Place {
        let row = self.layout.borrow().text.row_at(self.caret_place());
        self.text_place(row[usize::from(end)])
    }

    /// The caret in the text as it shows.
    fn caret_place(&self) -> Place {
        Place { offset: self.display_offset(self.buffer.head()), ends_row: self.ends_row }
    }

    fn text_place(&self, shown: Place) -> Place {
        Place { offset: self.text_offset(shown.offset), ..shown }
    }

    /// A password shows a dot for each character.
    fn display_offset(&self, offset: usize) -> usize {
        if self.options.is_password { self.text()[..offset].chars().count() * draw::DOT.len_utf8() } else { offset }
    }

    fn text_offset(&self, offset: usize) -> usize {
        if !self.options.is_password {
            return offset;
        }
        self.text().char_indices().nth(offset / draw::DOT.len_utf8()).map_or(self.text().len(), |(index, _)| index)
    }

    /// What an input method composed stays as it is.
    fn end_composition(&mut self, cx: &mut Context<Self>) {
        if self.is_composing() {
            self.composed_at = Some(clock::now_ms());
            self.buffer.unmark();
            self.revision += 1;
            cx.emit(FieldEvent::Changed);
            cx.notify();
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.buffer.selection();
        (!selection.is_empty() && !self.options.is_password).then(|| self.text()[selection].replace(PICTURE_SPACE, ""))
    }

    pub fn copy(&self, cx: &mut App) -> bool {
        let Some(text) = self.selected_text() else { return false };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub fn cut(&mut self, cx: &mut Context<Self>) {
        if self.copy(cx) {
            self.step(cx, "");
        }
    }

    /// Replaces the selection. Unlike what is typed, it is always undone alone.
    fn step(&mut self, cx: &mut Context<Self>, text: &str) {
        self.edit(cx, |buffer, now| {
            buffer.end_step();
            buffer.replace(None, text, now);
            buffer.end_step();
        });
    }

    fn insert_step(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = self.fitting(text);
        self.step(cx, &text);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(&item, window, cx);
        }
    }

    fn paste_item(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled {
            return;
        }
        if let Some(on_paste) = self.on_paste.clone() {
            // The owner may change this field, which is lent out until this returns.
            let (field, item) = (cx.entity(), item.clone());
            window.defer(cx, move |window, cx| {
                if !on_paste(&item, window, cx)
                    && let Some(text) = item.text()
                {
                    field.update(cx, |field, cx| field.insert_step(&text, cx));
                }
            });
        } else if let Some(text) = item.text() {
            self.insert_step(&text, cx);
        }
    }

    /// The text with the line breaks that this field can hold.
    fn fitting(&self, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.options.is_multiline { text } else { text.replace('\n', " ") }
    }

    /// Types the text. One line has no line breaks.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = self.fitting(text);
        self.edit(cx, |buffer, now| _ = buffer.replace(None, &text, now));
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.buffer.select(0..self.buffer.text().len());
        self.moved(cx);
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        if self.is_disabled || !(if redo { self.buffer.redo() } else { self.buffer.undo() }) {
            return;
        }
        self.revision += 1;
        (self.column, self.ends_row) = (None, false);
        cx.emit(FieldEvent::Changed);
        self.show_caret(cx);
    }

    /// A command of the workbench that is about whatever text has the focus (`editor.action.selectAll` and others). False: it is none.
    pub fn run_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match command {
            "editor.action.selectAll" => self.select_all(cx),
            "editor.action.clipboardCopyAction" => _ = self.copy(cx),
            "editor.action.clipboardCutAction" => self.cut(cx),
            "editor.action.clipboardPasteAction" => self.paste(window, cx),
            "undo" => self.undo(false, cx),
            "redo" => self.undo(true, cx),
            _ => return false,
        }
        true
    }

    /// The commands of its menu that do something now. `undo` and the others are those of [`Self::run_command`].
    pub fn can_run(&self, command: &str) -> bool {
        let (can_undo, can_redo) = self.buffer.has_steps();
        let has_selection = self.selected_text().is_some();
        match command {
            "undo" => can_undo && !self.is_disabled,
            "redo" => can_redo && !self.is_disabled,
            "editor.action.clipboardCutAction" => has_selection && !self.is_disabled,
            "editor.action.clipboardCopyAction" => has_selection,
            "editor.action.clipboardPasteAction" => !self.is_disabled,
            _ => !self.text().is_empty(),
        }
    }

    /// Its menu takes the keyboard with `menu`. The user has not left the field until that is closed and the keyboard is elsewhere.
    pub fn open_menu(&mut self, menu: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.menu = Some(cx.on_focus_out(menu, window, |field, _, window, cx| {
            field.menu = None;
            if !field.focus.is_focused(window) {
                cx.emit(FieldEvent::Blurred);
            }
        }));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // An input method has the key, and sends what it makes of it.
        if self.is_composing() {
            return;
        }
        if let Some(on_key) = self.on_key.clone() {
            // The owner changes this field, so it is asked while the field is not lent out.
            let (field, event) = (cx.weak_entity(), event.clone());
            cx.stop_propagation();
            window.prevent_default();
            window.defer(cx, move |window, cx| {
                if on_key(&event, window, cx) {
                    return;
                }
                let _ = field.update(cx, |field, cx| {
                    if !field.take_key(&event, window, cx)
                        && let Some(text) = typed_text(&event)
                    {
                        field.insert(text, cx);
                    }
                });
            });
        } else if self.take_key(event, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Whether the key moved, edited or was answered. Other keys type through the input handler.
    fn take_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_mac = cfg!(target_os = "macos");
        let modifiers = event.keystroke.modifiers;
        let shift = modifiers.shift;
        let (word, main) = if is_mac { (modifiers.alt, modifiers.platform) } else { (modifiers.control, modifiers.control) };
        let to_line_edge = is_mac && modifiers.platform;
        let key = event.keystroke.key.as_str();
        let delete = |field: &mut Self, motion: Motion, cx: &mut Context<Self>| {
            let target = field.buffer.target(motion);
            if field.buffer.selection().is_empty() && target == field.buffer.head() {
                return;
            }
            field.edit(cx, |buffer, now| buffer.delete_to(target, now));
        };
        match key {
            "left" if to_line_edge => self.go_to(self.row_edge(false), shift, cx),
            "right" if to_line_edge => self.go_to(self.row_edge(true), shift, cx),
            "left" => self.move_by(if word { Motion::WordLeft } else { Motion::Left }, shift, cx),
            "right" => self.move_by(if word { Motion::WordRight } else { Motion::Right }, shift, cx),
            "up" if to_line_edge => self.move_by(Motion::Start, shift, cx),
            "down" if to_line_edge => self.move_by(Motion::End, shift, cx),
            "up" => self.move_vertically(false, 1, shift, cx),
            "down" => self.move_vertically(true, 1, shift, cx),
            "pageup" if self.options.is_multiline => self.move_vertically(false, self.options.rows.1, shift, cx),
            "pagedown" if self.options.is_multiline => self.move_vertically(true, self.options.rows.1, shift, cx),
            "home" if main => self.move_by(Motion::Start, shift, cx),
            "end" if main => self.move_by(Motion::End, shift, cx),
            "home" => self.go_to(self.row_edge(false), shift, cx),
            "end" => self.go_to(self.row_edge(true), shift, cx),
            "backspace" if to_line_edge => delete(self, Motion::LineStart, cx),
            "backspace" => delete(self, if word { Motion::WordLeft } else { Motion::Left }, cx),
            "delete" => delete(self, if word { Motion::WordRight } else { Motion::Right }, cx),
            "enter" if self.options.is_multiline => self.insert("\n", cx),
            "enter" => cx.emit(FieldEvent::Enter),
            "escape" => cx.emit(FieldEvent::Escape),
            "a" if main && !shift => self.select_all(cx),
            "c" if main && !shift => _ = self.copy(cx),
            "x" if main && !shift => self.cut(cx),
            "v" if main => self.paste(window, cx),
            "z" if main => self.undo(shift, cx),
            "y" if main && !is_mac => self.undo(true, cx),
            _ => return false,
        }
        true
    }

    fn place_at(&self, position: Point<Pixels>) -> Place {
        let layout = self.layout.borrow();
        self.text_place(layout.text.place_at(position - layout.origin))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.stop_propagation();
        self.end_composition(cx);
        let place = self.place_at(event.position);
        let offset = place.offset;
        self.is_selecting = true;
        match event.click_count {
            2 => self.buffer.select(self.buffer.word_at(offset)),
            3 => self.buffer.select(self.buffer.line_at(offset)),
            4.. => self.buffer.select(0..self.buffer.text().len()),
            _ => self.buffer.move_to(offset, event.modifiers.shift),
        }
        (self.column, self.ends_row) = (None, place.ends_row && event.click_count < 2);
        self.moved(cx);
    }

    /// A menu comes for the selection, or for where the mouse is outside of it.
    fn right_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.end_composition(cx);
        let place = self.place_at(event.position);
        let selection = self.buffer.selection();
        if !(selection.start..=selection.end).contains(&place.offset) {
            self.go_to(place, false, cx);
        }
    }

    /// The mouse drags the end of the selection.
    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let place = self.place_at(position);
        if (place.offset, place.ends_row) != (self.buffer.head(), self.ends_row) {
            self.go_to(place, true, cx);
        }
    }

    fn text_range(&self, range: &Range<usize>) -> Range<usize> {
        from_utf16(self.text(), range.start)..from_utf16(self.text(), range.end)
    }
}

/// What a key types when no input handler gets to see it.
fn typed_text(event: &KeyDownEvent) -> Option<&str> {
    let modifiers = event.keystroke.modifiers;
    let is_command = !event.prefer_character_input && (modifiers.platform || modifiers.control);
    event.keystroke.key_char.as_deref().filter(|text| !is_command && !text.chars().any(char::is_control))
}

impl EntityInputHandler for TextField {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.text_range(&range);
        *adjusted = Some(to_utf16(self.text(), range.start)..to_utf16(self.text(), range.end));
        Some(self.text()[range].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let selection = self.buffer.selection();
        let range = to_utf16(self.text(), selection.start)..to_utf16(self.text(), selection.end);
        Some(UTF16Selection { range, reversed: self.buffer.is_reversed() })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.buffer.marked()?;
        Some(to_utf16(self.text(), marked.start)..to_utf16(self.text(), marked.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.end_composition(cx);
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_item(&item, window, cx);
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            self.composed_at = Some(clock::now_ms());
        }
        let range = range.map(|range| self.text_range(&range));
        let text = if self.options.is_multiline { text.replace('\r', "") } else { text.replace(['\r', '\n'], "") };
        self.edit(cx, |buffer, now| _ = buffer.replace(range, &text, now));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.text_range(&range));
        let selected = selected.map(|selected| from_utf16(text, selected.start)..from_utf16(text, selected.end));
        self.edit(cx, |buffer, now| buffer.replace_and_mark(range, text, selected, now));
    }

    fn bounds_for_range(&mut self, range: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let range = self.text_range(&range);
        let layout = self.layout.borrow();
        let start = layout.text.position_of(Place { offset: self.display_offset(range.start), ends_row: false });
        let end = layout.text.position_of(Place { offset: self.display_offset(range.end), ends_row: range.end > range.start });
        let width = if end.y == start.y { (end.x - start.x).max(px(1.)) } else { px(1.) };
        Some(Bounds::new(layout.origin + start, gpui::size(width, px(self.style.line_height))))
    }

    fn character_index_for_point(&mut self, position: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(to_utf16(self.text(), self.place_at(position).offset))
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.is_disabled
    }
}

impl Render for TextField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let role = if self.options.is_password {
            Role::PasswordInput
        } else if self.options.is_multiline {
            Role::MultilineTextInput
        } else {
            Role::TextInput
        };
        let field = cx.weak_entity();
        reveals(div().id("knox-field"))
            .role(role)
            .aria_label(self.options.label.clone())
            .aria_placeholder(self.placeholder.clone())
            .when(!self.options.is_password, |field| field.aria_value(self.buffer.text().replace(PICTURE_SPACE, "")))
            .aria_disabled(self.is_disabled)
            .on_a11y_action(AccessibleAction::SetValue, move |data, _, cx| {
                if let Some(gpui::accesskit::ActionData::Value(value)) = data {
                    let _ = field.update(cx, |field, cx| field.edit(cx, |buffer, now| _ = buffer.replace(Some(0..buffer.text().len()), value, now)));
                }
            })
            .track_focus(&self.focus)
            .w_full()
            .cursor(if self.is_disabled { CursorStyle::OperationNotAllowed } else { CursorStyle::IBeam })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_mouse_down))
            .child(FieldText::new(self, cx.entity()))
    }
}
