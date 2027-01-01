//! The input element of `InputBox` as the workbench draws it: the value with its selection, IME marked text
//! and blinking caret, its caret keys, mouse selection, text commands and the platform input handler. The quick
//! input, the Explorer's inline editor and the editor find widget's two inputs each own an `InputBox` and an `InputView`.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Context, DispatchPhase, ElementInputHandler, FocusHandle, Font, HitboxBehavior, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Rgba, ScrollDelta, ScrollEvent,
    ShapedLine, Task, TextRun, UTF16Selection, UnderlineStyle, Window, canvas, div, fill, point, prelude::*, px, size,
};

use super::Workbench;
use super::editor_view::injected_text_view::{shaped_closest_byte_for_x, shaped_x_for_byte};
use super::search_editor_widget::SEARCH_EDITOR_FIELDS;
use super::search_view::{SEARCH_FIELDS, SearchField};
use crate::commands::Outcome;
use crate::input_box::{InputBox, Motion};
use crate::keybindings::{OS, Os};
use crate::workbench::editor_options::CURSOR_BLINKING;

/// Which input element: the quick input's, the Explorer's inline editor, the find widget's, one of the Search view's
/// inputs, one of the search editor's query widget, or the Keyboard Shortcuts editor's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputId {
    QuickInput,
    Explorer,
    ExplorerFind,
    OutlineFind,
    DebugHoverFind,
    ReplFind,
    Find,
    Replace,
    Search(SearchField),
    KeybindingsSearch,
    KeybindingsWhen,
    SearchEditor(SearchField),
    OutputFilter,
    ProblemsFilter,
    ScmInput,
    ExtensionsSearch,
    SettingsSearch,
    SettingsValue,
    SettingsListKey,
    SettingsListValue,
    DebugView,
    BreakpointWidget,
    DebugConsole,
    TerminalFind,
    NotebookFind,
    NotebookReplace,
    Rename,
    ProfileName,
    AppearanceName,
    IconSelectSearch,
    CommentsFilter,
    DebugConsoleFilter,
    TestingFilter,
    TrustedPath,
    /// One of the custom dialog's inputs (dialog.ts `inputs`).
    Dialog(usize),
}

const INPUTS: [InputId; 32] = [
    InputId::QuickInput,
    InputId::Explorer,
    InputId::ExplorerFind,
    InputId::OutlineFind,
    InputId::DebugHoverFind,
    InputId::ReplFind,
    InputId::Find,
    InputId::Replace,
    InputId::KeybindingsSearch,
    InputId::KeybindingsWhen,
    InputId::OutputFilter,
    InputId::ProblemsFilter,
    InputId::ScmInput,
    InputId::ExtensionsSearch,
    InputId::SettingsSearch,
    InputId::SettingsValue,
    InputId::SettingsListKey,
    InputId::SettingsListValue,
    InputId::DebugView,
    InputId::BreakpointWidget,
    InputId::DebugConsole,
    InputId::TerminalFind,
    InputId::NotebookFind,
    InputId::NotebookReplace,
    InputId::Rename,
    InputId::ProfileName,
    InputId::AppearanceName,
    InputId::IconSelectSearch,
    InputId::CommentsFilter,
    InputId::DebugConsoleFilter,
    InputId::TestingFilter,
    InputId::TrustedPath,
];

/// The view state of one input element.
pub struct InputView {
    /// The IME's marked text, a UTF-16 range of the value.
    pub marked: Option<Range<usize>>,
    selecting: bool,
    /// On the executor's clock, which the blink timer runs on: a test's clock in tests.
    caret_moved: Instant,
    blink: Option<Task<()>>,
    /// The caret's char offset while it shows at the end of a wrapped row, not at the start of the next one, which is the
    /// same offset (the view position's affinity).
    row_end: Option<usize>,
    /// The snippet session of an input with a `SnippetController2`.
    pub(super) snippet: Option<super::input_snippet::InputSnippet>,
    /// The shaped text, its window position, and its scroll offsets.
    text: Rc<RefCell<InputText>>,
}

#[derive(PartialEq)]
struct ShapeKey {
    display: String,
    font: Font,
    font_size: Pixels,
    text_color: Rgba,
    marked: Option<Range<usize>>,
    wrap_width: Option<Pixels>,
}

/// The wrapping of an input that is a code editor with `wordWrap`, as it was last drawn.
#[derive(Clone, PartialEq)]
struct InputWrap {
    mode: WordWrap,
    box_width: f32,
    font: Font,
    font_size: Pixels,
    width: Pixels,
}

/// `editor.wordWrap`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WordWrap {
    Off,
    On,
    Column,
    Bounded,
}

impl InputWrap {
    /// The SCM input's wrapping in a text box `box_width` wide. editorOptions.ts `EditorLayoutInfoComputer`: `on` wraps at
    /// the content width less the (hidden) 14px scrollbar and 2px for the cursor, in whole
    /// `typicalHalfwidthCharacterWidth`s, `wordWrapColumn` at 80 of them (scmInput.ts does not pass the setting on) and
    /// `bounded` at the smaller. The content starts at the 6px `lineDecorationsWidth` and reaches the editor's right edge,
    /// 6px past the text box.
    fn new(mode: WordWrap, box_width: f32, font: Font, font_size: Pixels, window: &Window) -> Option<InputWrap> {
        if mode == WordWrap::Off {
            return None;
        }
        let run = TextRun { len: 1, font: font.clone(), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
        let half_width = f32::from(window.text_system().shape_line("n".into(), font_size, &[run], None).width());
        let viewport_column = ((box_width + 6. - 14. - 2.) / half_width).floor().max(1.);
        let column = match mode {
            WordWrap::Off => return None,
            WordWrap::On => viewport_column,
            WordWrap::Column => 80.,
            WordWrap::Bounded => viewport_column.min(80.),
        };
        Some(InputWrap { mode, box_width, font, font_size, width: px((column * half_width).round()) })
    }

    /// domLineBreaksComputer.ts (`wrappingStrategy: advanced`): the rows Chromium breaks `line` into.
    fn rows<'a>(&self, line: &'a str, window: &Window) -> Vec<&'a str> {
        if line.is_empty() {
            return vec![line];
        }
        let run = TextRun { len: line.len(), font: self.font.clone(), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
        let shaped = window.text_system().shape_text(line.to_owned().into(), self.font_size, &[run], Some(self.width), None).unwrap_or_default();
        let Some(shaped) = shaped.first() else { return vec![line] };
        let mut rows = Vec::new();
        let mut start = 0;
        for boundary in shaped.wrap_boundaries() {
            let end = shaped.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index;
            rows.push(&line[start..end]);
            start = end;
        }
        rows.push(&line[start..]);
        rows
    }
}

struct ShapedInputLine {
    byte_start: usize,
    char_start: usize,
    line: ShapedLine,
}

#[derive(Default)]
struct InputText {
    /// Inputs that determine `lines` and `content_width`; unchanged across caret moves, selection changes, blink ticks,
    /// and wheel scrolls.
    cache_key: Option<ShapeKey>,
    /// Each row of the value (the find widget's textarea holds several lines, the SCM input wraps them) with its byte
    /// and char offsets into `display`.
    lines: Vec<ShapedInputLine>,
    /// How the lines wrapped into the rows.
    wrap: Option<InputWrap>,
    content_width: f32,
    left: f32,
    /// The window y of the first line's top, and the distance between lines.
    top: f32,
    line_height: f32,
    scroll: f32,
    scroll_y: f32,
    /// SCM wheel scrolling can leave the caret offscreen until the next edit or caret move.
    wheel_scrolled: bool,
    #[cfg(test)]
    shape_count: usize,
    #[cfg(test)]
    wrap_shape_count: std::cell::Cell<usize>,
}

impl InputText {
    /// The char offset after row `row`, when the line goes on in the next row.
    fn wraps_at(&self, row: usize) -> Option<usize> {
        let entry = self.lines.get(row)?;
        let end = entry.char_start + entry.line.text.chars().count();
        self.lines.get(row + 1).is_some_and(|next| next.char_start == end).then_some(end)
    }

    /// The row the caret at `index` shows in; at a wrap, the next one unless `row_end` keeps it at the row's end.
    fn row_of(&self, index: usize, row_end: Option<usize>) -> Option<usize> {
        let row = self.lines.partition_point(|entry| entry.char_start <= index).checked_sub(1)?;
        let at_end = row_end == Some(index) && row > 0 && self.wraps_at(row - 1) == Some(index);
        Some(if at_end { row - 1 } else { row })
    }

    /// The line holding the char at `index`, and the index's byte offset in it.
    fn line_of(&self, index: usize, row_end: Option<usize>) -> Option<(usize, &ShapedLine, usize)> {
        let row = self.row_of(index, row_end)?;
        let entry = &self.lines[row];
        let byte = entry.line.text.char_indices().nth(index - entry.char_start).map_or(entry.line.text.len(), |(byte, _)| byte);
        Some((row, &entry.line, byte))
    }

    /// The char offset closest to a window point, and the `row_end` of a caret there.
    fn index_at(&self, x: f32, y: f32) -> (usize, Option<usize>) {
        let row = ((y - self.top) / self.line_height).floor().max(0.) as usize;
        let row = row.min(self.lines.len().saturating_sub(1));
        let Some(entry) = self.lines.get(row) else { return (0, None) };
        let byte = shaped_closest_byte_for_x(&entry.line, &entry.line.text, x - self.left + self.scroll);
        let index = entry.char_start + entry.line.text[..byte.min(entry.line.text.len())].chars().count();
        (index, self.wraps_at(row).filter(|end| *end == index))
    }

    /// Home and End with wrapped rows (cursorMoveCommands.ts `_moveToLineStart`, `_moveToLineEnd`): the edge of the caret's
    /// row, and from there the line's. The char offset and its `row_end`.
    fn row_edge(&self, caret: usize, row_end: Option<usize>, end: bool) -> Option<(usize, Option<usize>)> {
        let row = self.row_of(caret, row_end)?;
        let row_length = |row: usize| self.lines[row].line.text.chars().count();
        if end {
            let edge = self.lines[row].char_start + row_length(row);
            if caret != edge {
                return Some((edge, self.wraps_at(row)));
            }
            let last = (row..self.lines.len()).find(|row| self.wraps_at(*row).is_none())?;
            return Some((self.lines[last].char_start + row_length(last), None));
        }
        let edge = self.lines[row].char_start;
        if caret != edge {
            return Some((edge, None));
        }
        let first = (0..=row).rev().find(|row| *row == 0 || self.wraps_at(*row - 1).is_none())?;
        Some((self.lines[first].char_start, None))
    }
}

impl Default for InputView {
    fn default() -> Self {
        InputView { marked: None, selecting: false, caret_moved: Instant::now(), blink: None, row_end: None, snippet: None, text: Rc::default() }
    }
}

impl InputView {
    pub(super) fn reveal_caret(&mut self) -> bool {
        std::mem::take(&mut self.text.borrow_mut().wheel_scrolled)
    }

    /// The element hides: the IME composition and the caret blink end.
    pub fn reset(&mut self) {
        self.marked = None;
        self.selecting = false;
        self.blink = None;
        self.row_end = None;
        self.snippet = None;
        self.text = Rc::default();
    }

    /// `x_of_char` as it reads later in the frame, once the input painted.
    pub fn x_of_char_after_paint(&self) -> impl Fn(&str, usize) -> f32 + 'static {
        let text = self.text.clone();
        move |value, index| x_of_char(&text.borrow(), value, index)
    }

    /// `InputText::row_edge` of an input that wraps.
    fn wrapped_row_edge(&self, caret: usize, end: bool) -> Option<(usize, Option<usize>)> {
        let text = self.text.borrow();
        text.wrap.as_ref()?;
        text.row_edge(caret, self.row_end, end)
    }

    /// The x of the char at `index` of `value` from the input's left edge, as last painted.
    pub fn x_of_char(&self, value: &str, index: usize) -> f32 {
        x_of_char(&self.text.borrow(), value, index)
    }
}

fn x_of_char(text: &InputText, value: &str, index: usize) -> f32 {
    let Some((_, line, byte)) = text.line_of(index.min(value.chars().count()), None) else { return 0. };
    shaped_x_for_byte(line, &line.text, byte) - text.scroll
}

/// What the input element draws besides its value.
pub struct InputLook {
    pub password: bool,
    pub placeholder: Option<String>,
    pub focused: bool,
}

/// What Chromium does with Ctrl and a caret or delete key in an `<input>` off macOS: by words, and Home and End to the
/// value's ends. macOS has these on Option and Cmd, which `input_key_down` takes.
fn ctrl_edit(key: &str, modifiers: Modifiers) -> Option<Box<dyn FnOnce(&mut InputBox)>> {
    if OS == Os::Macintosh || modifiers.alt || modifiers.platform {
        return None;
    }
    let extend = modifiers.shift;
    let motion = match key {
        "left" => Motion::WordLeft,
        "right" => Motion::WordRight,
        "home" => Motion::ValueStart,
        "end" => Motion::ValueEnd,
        "backspace" if !extend => return Some(Box::new(|input| input.delete(Motion::WordLeft))),
        "delete" if !extend => return Some(Box::new(|input| input.delete(Motion::WordRight))),
        _ => return None,
    };
    Some(Box::new(move |input| input.move_caret(motion, extend)))
}

impl Workbench {
    pub(super) fn input_view(&self, id: InputId) -> &InputView {
        match id {
            InputId::QuickInput => &self.quick_inputs.input,
            InputId::Explorer => &self.explorer.input,
            InputId::ExplorerFind => &self.explorer.find.view,
            InputId::OutlineFind => &self.outline_pane.find.view,
            InputId::DebugHoverFind => &self.debug_hover.find.view,
            InputId::ReplFind => &self.debug_console.find.view,
            InputId::Find => &self.find.find_view,
            InputId::Replace => &self.find.replace_view,
            InputId::Search(field) => &self.search.input(field).view,
            InputId::KeybindingsSearch => &self.keybindings_editor.search_view,
            InputId::KeybindingsWhen => &self.keybindings_editor.when_view,
            InputId::SearchEditor(field) => &self.search_editor_widget.view.input(field).view,
            InputId::OutputFilter => &self.output_view.filter_view,
            InputId::ProblemsFilter => &self.problems.filter_view,
            InputId::ScmInput => &self.scm.input_view,
            InputId::ExtensionsSearch => &self.extensions_viewlet.search_view,
            InputId::SettingsSearch => &self.settings_editor.search_view,
            InputId::SettingsValue => &self.settings_editor.value_view,
            InputId::ProfileName => &self.user_data_profiles.editor.name_view,
            InputId::AppearanceName => &self.appearance_editor.name_view,
            InputId::IconSelectSearch => self.icon_select.picker.as_ref().map_or(&self.user_data_profiles.editor.name_view, |picker| &picker.search_view),
            InputId::SettingsListKey => &self.settings_editor.list.key_view,
            InputId::SettingsListValue => &self.settings_editor.list.value_view,
            InputId::DebugView => &self.debug_view.input_view,
            InputId::BreakpointWidget => &self.debug_view.widget_view,
            InputId::CommentsFilter => &self.comments.view.filter_view,
            InputId::TestingFilter => &self.testing_view.filter.view,
            InputId::DebugConsoleFilter => &self.debug_console.filter_view,
            InputId::DebugConsole => &self.debug_console.input_view,
            InputId::TerminalFind => &self.terminal_view.find.view,
            InputId::NotebookFind => &self.notebook_views.find.find_view,
            InputId::NotebookReplace => &self.notebook_views.find.replace_view,
            InputId::Rename => &self.rename.view,
            InputId::TrustedPath => &self.trust_editor.path_view,
            InputId::Dialog(index) => self.dialog_input(index).map_or(&self.rename.view, |input| &input.view),
        }
    }

    pub(super) fn input_view_mut(&mut self, id: InputId) -> &mut InputView {
        match id {
            InputId::QuickInput => &mut self.quick_inputs.input,
            InputId::Explorer => &mut self.explorer.input,
            InputId::ExplorerFind => &mut self.explorer.find.view,
            InputId::OutlineFind => &mut self.outline_pane.find.view,
            InputId::DebugHoverFind => &mut self.debug_hover.find.view,
            InputId::ReplFind => &mut self.debug_console.find.view,
            InputId::Find => &mut self.find.find_view,
            InputId::Replace => &mut self.find.replace_view,
            InputId::Search(field) => &mut self.search.input_mut(field).view,
            InputId::KeybindingsSearch => &mut self.keybindings_editor.search_view,
            InputId::KeybindingsWhen => &mut self.keybindings_editor.when_view,
            InputId::SearchEditor(field) => &mut self.search_editor_widget.view.input_mut(field).view,
            InputId::OutputFilter => &mut self.output_view.filter_view,
            InputId::ProblemsFilter => &mut self.problems.filter_view,
            InputId::ScmInput => &mut self.scm.input_view,
            InputId::ExtensionsSearch => &mut self.extensions_viewlet.search_view,
            InputId::SettingsSearch => &mut self.settings_editor.search_view,
            InputId::SettingsValue => &mut self.settings_editor.value_view,
            InputId::ProfileName => &mut self.user_data_profiles.editor.name_view,
            InputId::AppearanceName => &mut self.appearance_editor.name_view,
            InputId::IconSelectSearch => match &mut self.icon_select.picker {
                Some(picker) => &mut picker.search_view,
                None => &mut self.user_data_profiles.editor.name_view,
            },
            InputId::SettingsListKey => &mut self.settings_editor.list.key_view,
            InputId::SettingsListValue => &mut self.settings_editor.list.value_view,
            InputId::DebugView => &mut self.debug_view.input_view,
            InputId::BreakpointWidget => &mut self.debug_view.widget_view,
            InputId::CommentsFilter => &mut self.comments.view.filter_view,
            InputId::TestingFilter => &mut self.testing_view.filter.view,
            InputId::DebugConsoleFilter => &mut self.debug_console.filter_view,
            InputId::DebugConsole => &mut self.debug_console.input_view,
            InputId::TerminalFind => &mut self.terminal_view.find.view,
            InputId::NotebookFind => &mut self.notebook_views.find.find_view,
            InputId::NotebookReplace => &mut self.notebook_views.find.replace_view,
            InputId::Rename => &mut self.rename.view,
            InputId::TrustedPath => &mut self.trust_editor.path_view,
            InputId::Dialog(index) => match self.dialogs.first_mut().and_then(|shown| shown.inputs.get_mut(index)) {
                Some(input) => &mut input.view,
                None => &mut self.rename.view,
            },
        }
    }

    pub(super) fn input_focus(&self, id: InputId) -> &FocusHandle {
        match id {
            InputId::QuickInput => &self.quick_inputs.focus,
            InputId::Explorer => &self.explorer.input_focus,
            InputId::ExplorerFind => &self.explorer.find.focus,
            InputId::OutlineFind => &self.outline_pane.find.focus,
            InputId::DebugHoverFind => &self.debug_hover.find.focus,
            InputId::ReplFind => &self.debug_console.find.focus,
            InputId::Find => &self.find.find_focus,
            InputId::Replace => &self.find.replace_focus,
            InputId::Search(field) => &self.search.input(field).focus,
            InputId::KeybindingsSearch => &self.keybindings_editor.search_focus,
            InputId::KeybindingsWhen => &self.keybindings_editor.when_focus,
            InputId::SearchEditor(field) => &self.search_editor_widget.view.input(field).focus,
            InputId::OutputFilter => &self.output_view.filter_focus,
            InputId::ProblemsFilter => &self.problems.filter_focus,
            InputId::ScmInput => &self.scm.input_focus,
            InputId::ExtensionsSearch => &self.extensions_viewlet.search_focus,
            InputId::SettingsSearch => &self.settings_editor.search_focus,
            InputId::SettingsValue => &self.settings_editor.value_focus,
            InputId::ProfileName => self.user_data_profiles.editor.name_focus.as_ref().unwrap_or(&self.settings_editor.value_focus),
            InputId::AppearanceName => self.appearance_editor.name_focus.as_ref().unwrap_or(&self.settings_editor.value_focus),
            InputId::IconSelectSearch => self.icon_select.search_focus.as_ref().unwrap_or(&self.settings_editor.value_focus),
            InputId::SettingsListKey => &self.settings_editor.list.key_focus,
            InputId::SettingsListValue => &self.settings_editor.list.value_focus,
            InputId::DebugView => &self.debug_view.input_focus,
            InputId::BreakpointWidget => &self.debug_view.widget_focus,
            InputId::CommentsFilter => &self.comments.view.filter_focus,
            InputId::TestingFilter => &self.testing_view.filter.focus,
            InputId::DebugConsoleFilter => &self.debug_console.filter_focus,
            InputId::DebugConsole => &self.debug_console.input_focus,
            InputId::TerminalFind => &self.terminal_view.find.focus,
            InputId::NotebookFind => &self.notebook_views.find.find_focus,
            InputId::NotebookReplace => &self.notebook_views.find.replace_focus,
            InputId::Rename => &self.rename.focus,
            InputId::TrustedPath => self.trust_editor.path_focus.as_ref().unwrap_or(&self.rename.focus),
            InputId::Dialog(index) => self.dialog_input(index).map_or(&self.rename.focus, |input| &input.focus),
        }
    }

    pub(super) fn input_box(&self, id: InputId) -> Option<&InputBox> {
        match id {
            InputId::QuickInput => self.quick_inputs.current().map(|input| &input.input_box),
            InputId::Explorer => self.explorer.edit.as_ref().map(|edit| &edit.input),
            InputId::ExplorerFind => Some(&self.explorer.find.input),
            InputId::OutlineFind => Some(&self.outline_pane.find.input),
            InputId::DebugHoverFind => Some(&self.debug_hover.find.input),
            InputId::ReplFind => Some(&self.debug_console.find.input),
            InputId::Find => Some(&self.find.find_input),
            InputId::Replace => Some(&self.find.replace_input),
            InputId::Search(field) => Some(&self.search.input(field).value),
            InputId::KeybindingsSearch => Some(&self.keybindings_editor.search),
            InputId::KeybindingsWhen => self.keybindings_editor.when.as_ref().map(|when| &when.input),
            InputId::SearchEditor(field) => Some(&self.search_editor_widget.view.input(field).value),
            InputId::OutputFilter => Some(&self.output_view.filter),
            InputId::ProblemsFilter => Some(&self.problems.filter),
            InputId::ScmInput => Some(&self.scm.input),
            InputId::ExtensionsSearch => Some(&self.extensions_viewlet.search),
            InputId::SettingsSearch => Some(&self.settings_editor.search),
            InputId::SettingsValue => self.settings_editor.value.as_ref().map(|(_, input)| input),
            InputId::ProfileName => Some(&self.user_data_profiles.editor.name),
            InputId::AppearanceName => Some(&self.appearance_editor.name),
            InputId::IconSelectSearch => self.icon_select.picker.as_ref().map(|picker| &picker.search),
            InputId::SettingsListKey => Some(&self.settings_editor.list.key),
            InputId::SettingsListValue => Some(&self.settings_editor.list.value),
            InputId::DebugView => self.debug_view.editing.as_ref().map(|_| &self.debug_view.input),
            InputId::BreakpointWidget => self.breakpoint_widget.as_ref().map(|widget| &widget.input),
            InputId::CommentsFilter => Some(&self.comments.view.filter),
            InputId::TestingFilter => Some(&self.testing_view.filter.input),
            InputId::DebugConsoleFilter => Some(&self.debug_console.filter),
            InputId::DebugConsole => Some(&self.debug_console.input),
            InputId::TerminalFind => Some(&self.terminal_view.find.input),
            InputId::NotebookFind => Some(&self.notebook_views.find.find_input),
            InputId::NotebookReplace => Some(&self.notebook_views.find.replace_input),
            InputId::Rename => self.rename.widget.as_ref().map(|widget| &widget.input),
            InputId::TrustedPath => self.trust_editor.edit.as_ref().map(|(_, input)| input),
            InputId::Dialog(index) => self.dialog_input(index).map(|input| &input.input),
        }
    }

    /// The input element with the keyboard focus.
    pub(super) fn focused_input(&self, window: &Window) -> Option<InputId> {
        self.input_ids().find(|id| self.input_focus(*id).is_focused(window))
    }

    /// Any input element in an IME composition: the IME owns the keys.
    pub(super) fn input_composing(&self) -> bool {
        self.input_ids().any(|id| self.input_view(id).marked.is_some())
    }

    fn input_ids(&self) -> impl Iterator<Item = InputId> + use<> {
        let dialog_inputs = self.dialogs.first().map_or(0, |shown| shown.inputs.len());
        INPUTS.into_iter().chain(SEARCH_FIELDS.map(InputId::Search)).chain(SEARCH_EDITOR_FIELDS.map(InputId::SearchEditor)).chain((0..dialog_inputs).map(InputId::Dialog))
    }

    /// Runs `edit` on the element's value and restarts the caret blink.
    pub(super) fn apply_input_edit(&mut self, id: InputId, window: &mut Window, cx: &mut Context<Self>, edit: impl FnOnce(&mut InputBox)) -> Outcome {
        self.input_view_mut(id).caret_moved = cx.background_executor().now();
        self.input_view_mut(id).row_end = None;
        match id {
            InputId::QuickInput => {
                let before = self.quick_inputs.current().map(|input| input.input_box.value.clone());
                let outcome = self.with_current_quick_input(window, cx, |input| input.edit_input(edit));
                // quickInputBox.ts `hideHoverOnValueChange`: typing hides the hover a key down leaves.
                if self.quick_inputs.current().map(|input| &input.input_box.value) != before.as_ref() {
                    self.dismiss_hover(cx);
                }
                outcome
            }
            InputId::Explorer => {
                self.edit_explorer_input(edit, cx);
                Outcome::done()
            }
            InputId::ExplorerFind => {
                self.edit_explorer_find_input(edit, window, cx);
                Outcome::done()
            }
            InputId::OutlineFind => {
                self.edit_outline_find_input(edit, cx);
                Outcome::done()
            }
            InputId::DebugHoverFind => {
                self.edit_debug_hover_find_input(edit, cx);
                Outcome::done()
            }
            InputId::ReplFind => {
                self.edit_repl_find_input(edit, cx);
                Outcome::done()
            }
            InputId::Find | InputId::Replace => {
                self.edit_find_input(id, edit, window, cx);
                Outcome::done()
            }
            InputId::Search(field) => {
                self.edit_search_input(field, edit, window, cx);
                Outcome::done()
            }
            InputId::KeybindingsSearch => {
                self.edit_keybindings_search(edit, window, cx);
                Outcome::done()
            }
            InputId::KeybindingsWhen => {
                self.edit_when_input(edit, cx);
                Outcome::done()
            }
            InputId::SearchEditor(field) => {
                self.edit_search_editor_input(field, edit, window, cx);
                Outcome::done()
            }
            InputId::OutputFilter => {
                self.edit_output_filter(edit, window, cx);
                Outcome::done()
            }
            InputId::ProblemsFilter => {
                self.edit_problems_filter(edit, window, cx);
                Outcome::done()
            }
            InputId::ScmInput => {
                self.edit_scm_input(edit, window, cx);
                Outcome::done()
            }
            InputId::ExtensionsSearch => {
                self.edit_extensions_search(edit, window, cx);
                Outcome::done()
            }
            InputId::SettingsSearch => {
                self.edit_settings_search(edit, window, cx);
                Outcome::done()
            }
            InputId::SettingsValue => {
                self.edit_settings_value(edit, window, cx);
                Outcome::done()
            }
            InputId::ProfileName => {
                self.edit_profile_name(edit, cx);
                Outcome::done()
            }
            InputId::AppearanceName => {
                self.edit_appearance_name(edit, cx);
                Outcome::done()
            }
            InputId::IconSelectSearch => {
                self.edit_icon_select_search(edit, cx);
                Outcome::done()
            }
            InputId::SettingsListKey | InputId::SettingsListValue => {
                self.edit_settings_list_input(id == InputId::SettingsListKey, edit, cx);
                Outcome::done()
            }
            InputId::DebugView => {
                self.edit_debug_view_input(edit, cx);
                Outcome::done()
            }
            InputId::BreakpointWidget => {
                self.edit_breakpoint_widget_input(edit, cx);
                Outcome::done()
            }
            InputId::CommentsFilter => {
                self.edit_comments_filter(edit, window, cx);
                Outcome::done()
            }
            InputId::TestingFilter => {
                self.edit_testing_filter(edit, window, cx);
                Outcome::done()
            }
            InputId::DebugConsoleFilter => {
                self.edit_debug_console_filter(edit, window, cx);
                Outcome::done()
            }
            InputId::DebugConsole => {
                self.edit_debug_console_input(edit, cx);
                Outcome::done()
            }
            InputId::TerminalFind => {
                self.edit_terminal_find_input(edit, cx);
                Outcome::done()
            }
            InputId::NotebookFind | InputId::NotebookReplace => {
                self.edit_notebook_find_input(id, edit, cx);
                Outcome::done()
            }
            InputId::Rename => {
                if let Some(widget) = self.rename.widget.as_mut() {
                    edit(&mut widget.input);
                    cx.notify();
                }
                Outcome::done()
            }
            InputId::TrustedPath => {
                self.edit_trusted_path_input(edit, cx);
                Outcome::done()
            }
            InputId::Dialog(index) => {
                if let Some(input) = self.dialogs.first_mut().and_then(|shown| shown.inputs.get_mut(index)) {
                    edit(&mut input.input);
                    cx.notify();
                }
                Outcome::done()
            }
        }
    }

    /// Whether the focused `id`'s caret shows `since_moved` after an edit or move. Native carets blink at a 1s period; the
    /// inputs that are code editors with simpleEditorOptions.ts's `cursorBlinking` keep it under "solid", and in a
    /// screenshot as ref-screenshot's `editor.cursorBlinking: solid` does.
    pub(super) fn input_caret_on(&self, id: InputId, since_moved: Duration) -> bool {
        let code_editor = matches!(id, InputId::SettingsSearch | InputId::ExtensionsSearch | InputId::ScmInput | InputId::DebugConsole | InputId::BreakpointWidget);
        if code_editor && (self.input_carets_hidden || self.global_editor_option(&CURSOR_BLINKING) == "solid") {
            return true;
        }
        self.native_caret_on(since_moved)
    }

    /// Whether a native input's caret shows `since_moved` after an edit or move: a 1s blink, hidden in a screenshot.
    pub(super) fn native_caret_on(&self, since_moved: Duration) -> bool {
        !self.input_carets_hidden && (since_moved.as_millis() / 500) % 2 == 0
    }

    /// The caret blinks while the input has focus; a key restarts the blink.
    pub(super) fn blink_caret(&mut self, id: InputId, window: &mut Window, cx: &mut Context<Self>) {
        self.input_view_mut(id).caret_moved = cx.background_executor().now();
        self.input_view_mut(id).blink = Some(Self::caret_blink_task(self.input_focus(id).clone(), window, cx));
    }

    /// Redraws every half of a caret's blink until the task is dropped. Without the `focus` and in a window that is not
    /// active there is no caret to redraw; the focus can come back without a new task.
    pub(super) fn caret_blink_task(focus: FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |workbench, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let blinked = workbench.update_in(cx, |_, window, cx| {
                    if window.is_window_active() && focus.is_focused(window) {
                        cx.notify();
                    }
                });
                if blinked.is_err() {
                    return;
                }
            }
        })
    }

    /// The text commands of the focused input element by their editor ids (`MultiCommand`s fall back to the native input).
    pub(super) fn input_text_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<Outcome> {
        let Some(id) = self.focused_input(window) else { return self.knox_text_command(command, window, cx) };
        let selected = self.input_box(id)?.selected_text();
        let password = id == InputId::QuickInput && self.quick_inputs.current().is_some_and(|input| input.password);
        match command {
            "editor.action.clipboardCopyAction" | "editor.action.clipboardCutAction" if selected.is_empty() || password => return Some(Outcome::done()),
            "editor.action.clipboardCopyAction" | "editor.action.clipboardCutAction" => cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected)),
            _ => {}
        }
        let pasted = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        Some(self.edit_input_box(id, window, cx, |input| match command {
            "undo" => input.undo(false),
            "redo" => input.undo(true),
            "editor.action.selectAll" => input.select_all(),
            "editor.action.clipboardCutAction" => input.insert(None, ""),
            // The find widget's textareas and the SCM input editor keep the line breaks of what is pasted, a
            // single-line input drops them.
            "editor.action.clipboardPasteAction" if matches!(id, InputId::Find | InputId::Replace | InputId::ScmInput) => input.insert(None, &super::find_widget::textarea_value(&pasted)),
            "editor.action.clipboardPasteAction" => input.insert(None, &pasted.replace(['\r', '\n'], "")),
            _ => {}
        }))
    }

    /// Caret / composition bounds of an input box for the OS IME candidate window (`bounds_for_range`).
    pub(super) fn input_bounds_for_range(&self, id: InputId, range: Range<usize>) -> Option<gpui::Bounds<gpui::Pixels>> {
        let input = self.input_box(id)?;
        let view = self.input_view(id);
        let text = view.text.borrow();
        let row_pitch = text.line_height;
        let bounds_height = row_pitch.max(16.);
        let start_char = utf16_to_chars(&input.value, range.start);
        let end_char = utf16_to_chars(&input.value, range.end);
        let (x, y, width) = match text.line_of(start_char, view.row_end) {
            Some((row, line, byte)) => {
                let start_x = shaped_x_for_byte(line, &line.text, byte);
                let width = if end_char > start_char {
                    match text.line_of(end_char, view.row_end) {
                        Some((end_row, end_line, end_byte)) if end_row == row => (shaped_x_for_byte(end_line, &end_line.text, end_byte) - start_x).max(1.),
                        _ => 1.,
                    }
                } else {
                    1.
                };
                // `text.top` already includes `- text.scroll_y`.
                (text.left + start_x - text.scroll, text.top + row as f32 * row_pitch, width)
            }
            None => (text.left, text.top, 1.),
        };
        Some(gpui::Bounds::new(point(px(x), px(y)), size(px(width), px(bounds_height))))
    }

    /// Keys of the input element that no keybinding took: caret moves and deletes.
    fn input_key_down(&mut self, id: InputId, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        // findWidget.ts `_onFindInputKeyDown`: Ctrl+Enter no keybinding took inserts a line break.
        if matches!(id, InputId::Find | InputId::Replace) && keystroke.key == "enter" && modifiers == (Modifiers { control: true, ..Modifiers::default() }) {
            cx.stop_propagation();
            self.edit_input_box(id, window, cx, |input| input.insert(None, "\n"));
            return;
        }
        // scmInput.ts: the input is a code editor, where Enter and Shift+Enter type a line break; Ctrl/Cmd+Enter
        // is `scm.acceptInput`.
        if id == InputId::ScmInput && keystroke.key == "enter" && !modifiers.control && !modifiers.platform && !modifiers.alt && self.input_view(id).marked.is_none() {
            cx.stop_propagation();
            self.edit_input_box(id, window, cx, |input| input.insert(None, "\n"));
            return;
        }
        if self.input_view(id).marked.is_some() {
            return;
        }
        if let InputId::Search(field) = id
            && self.search_input_key(field, keystroke, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if let InputId::SearchEditor(field) = id
            && self.search_editor_input_key(field, keystroke, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if matches!(id, InputId::Find | InputId::Replace) && self.find_input_key(id, keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if modifiers.control {
            if let Some(edit) = ctrl_edit(&keystroke.key, modifiers) {
                cx.stop_propagation();
                self.edit_input_box(id, window, cx, edit);
            }
            return;
        }
        let word = OS == Os::Macintosh && modifiers.alt;
        let line = OS == Os::Macintosh && modifiers.platform;
        let motion = |back: bool| match (back, line, word) {
            (true, true, _) => Motion::Home,
            (false, true, _) => Motion::End,
            (true, false, true) => Motion::WordLeft,
            (false, false, true) => Motion::WordRight,
            (true, false, false) => Motion::Left,
            (false, false, false) => Motion::Right,
        };
        if id == InputId::Explorer && self.explorer_input_key(&keystroke.key, window, cx) {
            cx.stop_propagation();
            return;
        }
        if id == InputId::TrustedPath && !modifiers.platform && !modifiers.alt && !modifiers.shift && self.trusted_path_input_key(&keystroke.key, window, cx) {
            cx.stop_propagation();
            return;
        }
        if id == InputId::ExplorerFind && self.explorer_find_input_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if id == InputId::OutlineFind && self.outline_find_input_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if id == InputId::DebugHoverFind && self.debug_hover_find_input_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if id == InputId::ReplFind && self.repl_find_input_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if matches!(id, InputId::SettingsListKey | InputId::SettingsListValue) && self.settings_list_input_key(keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if matches!(id, InputId::NotebookFind | InputId::NotebookReplace) && self.notebook_find_input_key(id, keystroke, window, cx) {
            cx.stop_propagation();
            return;
        }
        if OS != Os::Macintosh && (modifiers.alt || modifiers.platform) {
            return;
        }
        let extend = modifiers.shift;
        let row_edge = match keystroke.key.as_str() {
            "home" => Some(false),
            "end" => Some(true),
            "left" if line => Some(false),
            "right" if line => Some(true),
            _ => None,
        };
        if let Some(end) = row_edge
            && let Some(caret) = self.input_box(id).map(|input| input.selection.1)
            && let Some((target, row_end)) = self.input_view(id).wrapped_row_edge(caret, end)
        {
            cx.stop_propagation();
            self.move_input_caret(id, target, row_end, extend, window, cx);
            return;
        }
        let edit: Box<dyn FnOnce(&mut InputBox)> = match keystroke.key.as_str() {
            "left" => Box::new(move |input| input.move_caret(motion(true), extend)),
            "right" => Box::new(move |input| input.move_caret(motion(false), extend)),
            "home" => Box::new(move |input| input.move_caret(Motion::Home, extend)),
            "end" => Box::new(move |input| input.move_caret(Motion::End, extend)),
            "up" if line => Box::new(move |input| input.move_caret(Motion::ValueStart, extend)),
            "down" if line => Box::new(move |input| input.move_caret(Motion::ValueEnd, extend)),
            "up" | "down" if self.input_box(id).is_some_and(|input| input.value.contains('\n')) || self.input_view(id).text.borrow().lines.len() > 1 => {
                let Some((target, row_end)) = self.input_vertical_target(id, keystroke.key == "down") else { return };
                cx.stop_propagation();
                self.move_input_caret(id, target, row_end, extend, window, cx);
                return;
            }
            "backspace" => Box::new(move |input| input.delete(motion(true))),
            "delete" => Box::new(move |input| input.delete(motion(false))),
            // Tab moves the focus between the widget's controls; the input is the only one the port draws focusable.
            "tab" => Box::new(|_| {}),
            _ => return,
        };
        cx.stop_propagation();
        self.edit_input_box(id, window, cx, edit);
    }

    /// Moves the caret to `target`, or with `extend` the selection's moving end.
    fn move_input_caret(&mut self, id: InputId, target: usize, row_end: Option<usize>, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_input_box(id, window, cx, |input| input.selection = if extend { (input.selection.0, target) } else { (target, target) });
        self.input_view_mut(id).row_end = row_end;
    }

    /// A press in the input text puts the caret there; a double press selects the word, a triple one all.
    fn input_mouse_down(&mut self, id: InputId, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.input_focus(id).clone(), cx);
        // A click in the quick input box moves the DOM focus there from the list.
        if let (InputId::QuickInput, Some(input)) = (id, self.quick_inputs.current_mut()) {
            input.list_focused = false;
        }
        let (index, row_end) = self.input_view(id).text.borrow().index_at(f32::from(event.position.x), f32::from(event.position.y));
        self.input_view_mut(id).selecting = true;
        let extend = event.modifiers.shift;
        let clicks = event.click_count;
        self.edit_input_box(id, window, cx, |input| match clicks {
            1 if extend => input.selection.1 = index,
            1 => input.selection = (index, index),
            2 => input.select_word_at(index),
            _ => input.select_all(),
        });
        if clicks == 1 {
            self.input_view_mut(id).row_end = row_end;
        }
    }

    fn input_mouse_move(&mut self, id: InputId, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.input_view(id).selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (index, row_end) = self.input_view(id).text.borrow().index_at(f32::from(event.position.x), f32::from(event.position.y));
        self.move_input_caret(id, index, row_end, true, window, cx);
    }

    /// Up and Down in a textarea: the caret goes to the closest x on the line above or below, past the first or
    /// last line to the value's start or end. The char offset and its `row_end`.
    fn input_vertical_target(&self, id: InputId, down: bool) -> Option<(usize, Option<usize>)> {
        let input = self.input_box(id)?;
        let view = self.input_view(id);
        let text = view.text.borrow();
        let (row, line, byte) = text.line_of(input.selection.1, view.row_end)?;
        let x = shaped_x_for_byte(line, &line.text, byte) + text.left - text.scroll;
        let target = match (down, row) {
            (false, 0) => return Some((0, None)),
            (true, row) if row + 1 == text.lines.len() => return Some((input.len(), None)),
            (true, row) => row + 1,
            (false, row) => row - 1,
        };
        Some(text.index_at(x, text.top + (target as f32 + 0.5) * text.line_height))
    }

    /// The SCM input's `wordWrap` (scmInput.ts `_getEditorLanguageConfiguration`): `editor.wordWrap` only as a `[scminput]`
    /// override sets it, else `on`. No other input wraps.
    pub(super) fn input_word_wrap(&self, id: InputId) -> WordWrap {
        if id != InputId::ScmInput {
            return WordWrap::Off;
        }
        match self.setting("[scminput]")["editor.wordWrap"].as_str() {
            Some("off") => WordWrap::Off,
            Some("wordWrapColumn") => WordWrap::Column,
            Some("bounded") => WordWrap::Bounded,
            _ => WordWrap::On,
        }
    }

    /// The number of rows `value` shows in for `id`, reusing the cached shaped rows when `value` and wrap mode match.
    pub(super) fn input_row_count(&self, id: InputId, word_wrap: WordWrap, value: &str, window: &Window) -> usize {
        if value.is_empty() {
            return 1;
        }
        if word_wrap == WordWrap::Off {
            return value.split('\n').count();
        }
        let text = self.input_view(id).text.borrow();
        if text.cache_key.as_ref().is_some_and(|key| key.display == value)
            && text.wrap.as_ref().is_some_and(|wrap| wrap.mode == word_wrap)
        {
            return text.lines.len();
        }
        match text.wrap.as_ref() {
            Some(wrap) if wrap.mode == word_wrap => value
                .split('\n')
                .map(|line| {
                    #[cfg(test)]
                    if !line.is_empty() {
                        text.wrap_shape_count.set(text.wrap_shape_count.get() + 1);
                    }
                    wrap.rows(line, window).len()
                })
                .sum(),
            _ => value.split('\n').count(),
        }
    }

    /// The rows `value` shows in, wrapped as the input was last drawn; its lines before the first draw.
    pub(super) fn input_rows<'a>(&self, id: InputId, word_wrap: WordWrap, value: &'a str, window: &Window) -> Vec<&'a str> {
        if word_wrap == WordWrap::Off {
            return value.split('\n').collect();
        }
        let text = self.input_view(id).text.borrow();
        value
            .split('\n')
            .flat_map(|line| {
                text.wrap.as_ref().filter(|wrap| wrap.mode == word_wrap).map_or_else(
                    || vec![line],
                    |wrap| {
                        #[cfg(test)]
                        if !line.is_empty() {
                            text.wrap_shape_count.set(text.wrap_shape_count.get() + 1);
                        }
                        wrap.rows(line, window)
                    },
                )
            })
            .collect()
    }

    /// The input handler's view of the value: UTF-16 offsets.
    pub(super) fn input_text_for_range(&self, id: InputId, range: Range<usize>, adjusted_range: &mut Option<Range<usize>>) -> Option<String> {
        let units: Vec<u16> = self.input_box(id)?.value.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        *adjusted_range = Some(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    pub(super) fn input_selected_range(&self, id: InputId) -> Option<UTF16Selection> {
        let input = self.input_box(id)?;
        let (anchor, head) = (chars_to_utf16(&input.value, input.selection.0), chars_to_utf16(&input.value, input.selection.1));
        Some(UTF16Selection { range: anchor.min(head)..anchor.max(head), reversed: head < anchor })
    }

    /// Typed text and IME composition; marked text replaces the previous marked text and stays marked.
    pub(super) fn input_replace(&mut self, id: InputId, range: Option<Range<usize>>, text: &str, mark: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.input_box(id) else { return };
        let range = range.or(self.input_view(id).marked.clone()).map(|range| utf16_to_chars(&input.value, range.start)..utf16_to_chars(&input.value, range.end));
        let start = range.as_ref().map_or(input.selected_range().start, |range| range.start);
        let start_utf16 = chars_to_utf16(&input.value, start);
        self.input_view_mut(id).marked = (mark && !text.is_empty()).then(|| start_utf16..start_utf16 + text.encode_utf16().count());
        self.edit_input_box(id, window, cx, |input| input.insert(range, text));
    }

    /// The input element: the value (or placeholder) with its selection, marked text and caret.
    pub(super) fn input_text(&self, id: InputId, look: InputLook, cx: &mut Context<Self>) -> impl IntoElement {
        let (value, selected_range, caret_char) = match self.input_box(id) {
            Some(input) => (input.value.as_str(), input.selected_range(), input.selection.1),
            None => ("", 0..0, 0),
        };
        let view = self.input_view(id);
        let display: String = if look.password { value.chars().map(|_| '\u{2022}').collect() } else { value.to_owned() };
        let byte_at = |chars: usize| display.char_indices().nth(chars).map_or(display.len(), |(byte, _)| byte);
        let selection = byte_at(selected_range.start)..byte_at(selected_range.end);
        let caret = byte_at(caret_char);
        let marked = view.marked.clone().map(|range| byte_at(utf16_to_chars(value, range.start))..byte_at(utf16_to_chars(value, range.end)));
        let placeholder = look.placeholder.filter(|_| value.is_empty());
        let text_color = if id == InputId::AppearanceName {
            self.appearance_editor_name_text_color().unwrap_or_else(|| self.foreground_or("input.foreground"))
        } else {
            self.foreground_or("input.foreground")
        };
        let placeholder_color = self.color("input.placeholderForeground");
        let selection_color = self.color(if look.focused { "selection.background" } else { "editor.inactiveSelectionBackground" });
        let selection_color = if self.theme.color("selection.background").is_some() { selection_color } else { self.color("editor.selectionBackground") };
        let colors = |key: &str| (self.theme.color(&format!("editor.snippet{key}HighlightBackground")), self.theme.color(&format!("editor.snippet{key}HighlightBorder")));
        let (tabstop, final_tabstop) = (colors("Tabstop"), colors("FinalTabstop"));
        let placeholders: Vec<_> = self.input_snippet(id).map(|snippet| snippet.placeholders()).unwrap_or_default().into_iter().map(|(range, is_final)| (byte_at(range.start)..byte_at(range.end), is_final)).collect();
        let caret_on = look.focused && self.input_caret_on(id, cx.background_executor().now().saturating_duration_since(view.caret_moved));
        // A Monaco cursor is `lineHeight` tall; these inputs' elements are one editor line.
        let full_height_caret = matches!(id, InputId::SettingsSearch | InputId::DebugConsole);
        // The distance between the lines of a value that holds several: the SCM input editor's `lineHeight`, else the
        // find widget's textarea's 19px.
        let multiline_height = px(if id == InputId::ScmInput { self.scm_input_line_height() } else { 19. });
        // scmInput.ts: the SCM input is a code editor, so its first line, caret and placeholder sit at the 2px top
        // padding whatever the field's height, and stay there when a line is added.
        let top_aligned = id == InputId::ScmInput;
        let word_wrap = self.input_word_wrap(id);
        let row_end = view.row_end;
        let layout = view.text.clone();
        let focus = self.input_focus(id).clone();
        let workbench = cx.entity();
        let in_screenshot = self.input_carets_hidden;
        div()
            .id(match id {
                InputId::QuickInput => gpui::ElementId::from("quick-input-text"),
                InputId::Explorer => "explorer-input-text".into(),
                InputId::ExplorerFind => "explorer-find-input-text".into(),
                InputId::OutlineFind => "outline-find-input-text".into(),
                InputId::DebugHoverFind => "debug-hover-find-input-text".into(),
                InputId::ReplFind => "repl-find-input-text".into(),
                InputId::Find => "find-input-text".into(),
                InputId::Replace => "replace-input-text".into(),
                InputId::Search(field) => ("search-input-text", field as usize).into(),
                InputId::KeybindingsSearch => "keybindings-search-text".into(),
                InputId::KeybindingsWhen => "keybindings-when-text".into(),
                InputId::SearchEditor(field) => ("search-editor-input-text", field as usize).into(),
                InputId::OutputFilter => "output-filter-text".into(),
                InputId::ProblemsFilter => "problems-filter-text".into(),
                InputId::ScmInput => "scm-input-text".into(),
                InputId::ExtensionsSearch => "extensions-search-text".into(),
                InputId::SettingsSearch => "settings-search-text".into(),
                InputId::SettingsValue => "settings-value-text".into(),
                InputId::ProfileName => "profile-name-text".into(),
                InputId::AppearanceName => "appearance-name-text".into(),
                InputId::IconSelectSearch => "icon-select-search-text".into(),
                InputId::SettingsListKey => "settings-list-key-text".into(),
                InputId::SettingsListValue => "settings-list-value-text".into(),
                InputId::DebugView => "debug-view-input-text".into(),
                InputId::BreakpointWidget => "breakpoint-widget-input-text".into(),
                InputId::CommentsFilter => "comments-filter-text".into(),
                InputId::TestingFilter => "testing-filter-text".into(),
                InputId::DebugConsoleFilter => "debug-console-filter-text".into(),
                InputId::DebugConsole => "debug-console-input-text".into(),
                InputId::TerminalFind => "terminal-find-text".into(),
                InputId::NotebookFind => "notebook-find-text".into(),
                InputId::NotebookReplace => "notebook-replace-text".into(),
                InputId::Rename => "rename-input-text".into(),
                InputId::TrustedPath => "trusted-path-input-text".into(),
                InputId::Dialog(index) => ("dialog-input-text", index).into(),
            })
            .flex_1()
            .h_full()
            .overflow_hidden()
            // inputBox.css: the input element has the text cursor.
            .cursor_text()
            // The find widget of a code editor without the focus shares the focused one's handles (find_widget.rs `sibling`).
            .when(!(matches!(id, InputId::Find | InputId::Replace) && self.editor_groups.drawing_inactive), |input| input.track_focus(&focus))
            .on_key_down(cx.listener(move |workbench, event, window, cx| workbench.input_key_down(id, event, window, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, event, window, cx| workbench.input_mouse_down(id, event, window, cx)))
            .on_mouse_move(cx.listener(move |workbench, event, window, cx| workbench.input_mouse_move(id, event, window, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(move |workbench, _, _, _| workbench.input_view_mut(id).selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |workbench, _, _, _| workbench.input_view_mut(id).selecting = false))
            .child(
                canvas(
                    move |bounds, window, _| (id == InputId::ScmInput).then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal)),
                    move |bounds, wheel_hitbox, window, cx| {
                        // A window that is not active has no caret, but a screenshot may be of one.
                        let caret_on = caret_on && (in_screenshot || window.is_window_active());
                        let font: Font = window.text_style().font();
                        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                        let line_height = px(18.);
                        let origin_y = bounds.origin.y + (bounds.size.height - line_height) / 2.;
                        if let Some(placeholder) = placeholder {
                            let shape = |text: String, window: &mut Window| {
                                let run = TextRun { len: text.len(), font: font.clone(), color: placeholder_color.into(), background_color: None, underline: None, strikethrough: None };
                                window.text_system().shape_line(text.into(), font_size, &[run], None)
                            };
                            // inputBox.css `text-overflow: ellipsis` on the placeholder.
                            let mut line = shape(placeholder.clone(), window);
                            let mut kept: Vec<char> = placeholder.chars().collect();
                            while line.width > bounds.size.width && !kept.is_empty() {
                                kept.pop();
                                line = shape(format!("{}\u{2026}", kept.iter().collect::<String>()), window);
                            }
                            let (top, height) = if top_aligned { (bounds.origin.y + px(2.), multiline_height) } else { (origin_y, line_height) };
                            let _ = line.paint(point(bounds.origin.x, top), height, gpui::TextAlign::Left, None, window, cx);
                        }
                        let mut text = layout.borrow_mut();
                        let box_width = f32::from(bounds.size.width);
                        let wrap = match word_wrap {
                            WordWrap::Off => None,
                            mode => match text.wrap.as_ref() {
                                Some(existing) if existing.mode == mode && existing.box_width == box_width && existing.font == font && existing.font_size == font_size => Some(existing.clone()),
                                _ => InputWrap::new(mode, box_width, font.clone(), font_size, window),
                            },
                        };
                        let wrap_width = wrap.as_ref().map(|wrap| wrap.width);
                        let rewrapped = text.wrap != wrap;
                        let cache_hit = text.cache_key.as_ref().is_some_and(|key| {
                            key.display == display
                                && key.font == font
                                && key.font_size == font_size
                                && key.text_color == text_color
                                && key.marked == marked
                                && key.wrap_width == wrap_width
                        });
                        if !cache_hit {
                            let plain = |len: usize| TextRun { len, font: font.clone(), color: text_color.into(), background_color: None, underline: None, strikethrough: None };
                            let mut lines = Vec::new();
                            let mut content_width: f32 = 0.;
                            let (mut byte_start, mut char_start) = (0, 0);
                            // Each row, and whether its logical line ends with it.
                            for logical_line in display.split('\n') {
                                let rows = match wrap.as_ref() {
                                    Some(wrap) => {
                                        #[cfg(test)]
                                        if !logical_line.is_empty() {
                                            text.wrap_shape_count.set(text.wrap_shape_count.get() + 1);
                                        }
                                        wrap.rows(logical_line, window)
                                    }
                                    None => vec![logical_line],
                                };
                                let last = rows.len() - 1;
                                for (index, line_text) in rows.into_iter().enumerate() {
                                    let line_ends = index == last;
                                    let byte_end = byte_start + line_text.len();
                                    let mut runs = Vec::new();
                                    match marked.as_ref().map(|marked| marked.start.clamp(byte_start, byte_end)..marked.end.clamp(byte_start, byte_end)) {
                                        Some(marked) if !marked.is_empty() => {
                                            runs.push(plain(marked.start - byte_start));
                                            let underline = UnderlineStyle { thickness: px(1.), color: Some(text_color.into()), wavy: false };
                                            runs.push(TextRun { underline: Some(underline), ..plain(marked.len()) });
                                            runs.push(plain(byte_end - marked.end));
                                        }
                                        _ => runs.push(plain(line_text.len())),
                                    }
                                    runs.retain(|run| run.len > 0);
                                    let line = window.text_system().shape_line(line_text.to_string().into(), font_size, &runs, None);
                                    #[cfg(test)]
                                    {
                                        text.shape_count += 1;
                                    }
                                    content_width = content_width.max(f32::from(line.width()));
                                    lines.push(ShapedInputLine { byte_start, char_start, line });
                                    byte_start = byte_end + usize::from(line_ends);
                                    char_start += line_text.chars().count() + usize::from(line_ends);
                                }
                            }
                            text.cache_key = Some(ShapeKey { display, font, font_size, text_color, marked, wrap_width });
                            text.lines = lines;
                            text.content_width = content_width;
                        }
                        text.wrap = wrap;
                        // A multi-line value: lines `multiline_height` apart below the 2px padding, scrolled to the caret.
                        let multiline = top_aligned || text.lines.len() > 1;
                        let (line_height, content_top) = if multiline { (multiline_height, bounds.origin.y + px(2.)) } else { (line_height, origin_y) };
                        let mut caret_row = text.lines.partition_point(|entry| entry.byte_start <= caret).saturating_sub(1);
                        // At a wrap the caret shows at the next row's start unless it was put at this one's end.
                        if row_end == Some(caret_char)
                            && caret_row > 0
                            && text.lines[caret_row].byte_start == caret
                            && text.lines[caret_row - 1].byte_start + text.lines[caret_row - 1].line.text.len() == caret
                        {
                            caret_row -= 1;
                        }
                        let caret_entry = &text.lines[caret_row];
                        let caret_x = shaped_x_for_byte(&caret_entry.line, &caret_entry.line.text, caret - caret_entry.byte_start);
                        let width = box_width;
                        let content_width = text.content_width;
                        let mut scroll = text.scroll;
                        if caret_x - scroll > width - 1. {
                            scroll = caret_x - width + 1.;
                        }
                        if caret_x < scroll {
                            scroll = caret_x;
                        }
                        scroll = scroll.min((content_width - width + 1.).max(0.)).max(0.);
                        if text.wrap.is_some() {
                            scroll = 0.;
                        }
                        let left = f32::from(bounds.origin.x) - scroll;
                        let mut scroll_y = 0.;
                        let mut max_scroll_y = 0.;
                        let pitch = f32::from(line_height);
                        if multiline {
                            let height = f32::from(bounds.size.height);
                            max_scroll_y = (text.lines.len() as f32 * pitch + 4. - height).max(0.);
                            scroll_y = text.scroll_y;
                            if !text.wheel_scrolled {
                                // Chromium reveals the caret's glyph box, centered in its line, not the line with the padding.
                                let caret_line = &caret_entry.line;
                                let glyph_height = f32::from(caret_line.ascent + caret_line.descent);
                                let caret_top = 2. + caret_row as f32 * pitch + (pitch - glyph_height) / 2.;
                                scroll_y = scroll_y.max(caret_top + glyph_height - height).min(caret_top);
                            }
                            scroll_y = scroll_y.clamp(0., max_scroll_y);
                        }
                        let top = f32::from(content_top) - scroll_y;
                        let viewport_top = f32::from(bounds.origin.y);
                        let viewport_bottom = f32::from(bounds.bottom());
                        let first_row = if pitch > 0. { ((viewport_top - top) / pitch).floor().max(0.) as usize } else { 0 };
                        for (row, entry) in text.lines.iter().enumerate().skip(first_row) {
                            let row_top_f = top + row as f32 * pitch;
                            if row_top_f >= viewport_bottom {
                                break;
                            }
                            if row_top_f + pitch <= viewport_top {
                                continue;
                            }
                            let row_top = px(row_top_f);
                            let start = entry.byte_start;
                            let line = &entry.line;
                            let end = start + line.text.len();
                            // snippetSession.css `.snippet-placeholder` and `.finish-snippet-placeholder`: an empty one is 2px wide.
                            for (range, is_final) in placeholders.iter().filter(|(range, _)| range.start <= end && range.end >= start) {
                                let from = shaped_x_for_byte(line, &line.text, range.start.max(start) - start);
                                let to = shaped_x_for_byte(line, &line.text, range.end.min(end) - start);
                                let (background, border) = if *is_final { final_tabstop } else { tabstop };
                                let width = (to - from).max(if *is_final { 0. } else { 2. });
                                let transparent = gpui::transparent_black();
                                let bounds = gpui::Bounds::new(point(px(left + from), row_top), size(px(width), line_height));
                                window.paint_quad(gpui::quad(bounds, px(0.), background.map_or(transparent, Into::into), px(if border.is_some() { 1. } else { 0. }), border.map_or(transparent, Into::into), gpui::BorderStyle::Solid));
                            }
                            if !selection.is_empty() && selection.start <= end && selection.end > start {
                                let from = shaped_x_for_byte(line, &line.text, selection.start.max(start) - start);
                                let to = shaped_x_for_byte(line, &line.text, selection.end.min(end) - start);
                                window.paint_quad(fill(gpui::Bounds::new(point(px(left + from), row_top), size(px(to - from), line_height)), selection_color));
                            }
                            let _ = line.paint(point(px(left), row_top), line_height, gpui::TextAlign::Left, None, window, cx);
                        }
                        if caret_on && selection.is_empty() {
                            let caret_top = px(top + caret_row as f32 * pitch);
                            let (caret_y, caret_height) = if full_height_caret && !multiline { (bounds.origin.y, bounds.size.height) } else { (caret_top, line_height) };
                            window.paint_quad(fill(gpui::Bounds::new(point(px(left + caret_x), caret_y), size(px(1.), caret_height)), text_color));
                        }
                        text.left = f32::from(bounds.origin.x);
                        text.top = top;
                        text.line_height = pitch;
                        text.scroll = scroll;
                        text.scroll_y = scroll_y;
                        drop(text);
                        if rewrapped {
                            // scmInput.ts `layout` after a resize: the new width may change how many rows the input is high.
                            let workbench = workbench.clone();
                            cx.defer(move |cx| workbench.update(cx, |_, cx| cx.notify()));
                        }
                        if let Some(hitbox) = wheel_hitbox.filter(|_| max_scroll_y > 0.) {
                            let layout = layout.clone();
                            let view = window.current_view();
                            // scmInput.ts: the input takes the wheel before the Changes list, but yields at its bounds.
                            // Capture before the list's scroll layer, painted after the rows.
                            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                                if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                                    return;
                                }
                                let mut text = layout.borrow_mut();
                                if let Some(next) = wheel_scroll_top(event, text.scroll_y, max_scroll_y) {
                                    text.scroll_y = next;
                                    text.wheel_scrolled = true;
                                    cx.stop_propagation();
                                    cx.notify(view);
                                }
                            });
                        }
                        window.handle_input(&focus, ElementInputHandler::new(bounds, workbench), cx);
                    },
                )
                .size_full(),
            )
    }
}

/// The scroll top the wheel moves an input editor to, or `None` at its bounds, where it yields the wheel
/// (`alwaysConsumeMouseWheel: false`).
fn wheel_scroll_top(event: &ScrollEvent, scroll_top: f32, max_scroll_top: f32) -> Option<f32> {
    let (x, y) = match event.delta {
        ScrollDelta::Pixels(delta) => (f32::from(delta.x) / 40., f32::from(delta.y) / 40.),
        ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => (delta.x, delta.y),
    };
    let (_, delta_top) = crate::list_tree::wheel_scroll_delta(x, y, event.modifiers.alt, 1., 5.);
    let next = (scroll_top + delta_top).clamp(0., max_scroll_top);
    (next != scroll_top).then_some(next)
}

/// Takes the wheel over its parent, an SCM input drawn without its editor, before the Changes list does, and scrolls
/// `scroll_top` up to `max_scroll_top`.
pub(super) fn input_preview_wheel(scroll_top: Rc<Cell<f32>>, max_scroll_top: f32) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let view = window.current_view();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                    return;
                }
                if let Some(next) = wheel_scroll_top(event, scroll_top.get(), max_scroll_top) {
                    scroll_top.set(next);
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
impl Workbench {
    /// The window y of an input's first line and its glyphs' font size, as last drawn.
    pub(super) fn input_first_line(&self, id: InputId) -> (f32, f32) {
        let text = self.input_view(id).text.borrow();
        (text.top, text.lines.first().map_or(0., |entry| f32::from(entry.line.font_size)))
    }

    /// Number of `shape_line` calls made for an input's text lines so far.
    pub(super) fn input_shape_count(&self, id: InputId) -> usize {
        self.input_view(id).text.borrow().shape_count
    }

    /// Number of `shape_text` calls made to wrap an input's lines so far.
    pub(super) fn input_wrap_shape_count(&self, id: InputId) -> usize {
        self.input_view(id).text.borrow().wrap_shape_count.get()
    }

    /// The rows of an input and the one its caret shows in, as last drawn, and the window point of that row's start.
    pub(super) fn input_drawn_rows(&self, id: InputId) -> (Vec<String>, usize, gpui::Point<Pixels>) {
        let view = self.input_view(id);
        let text = view.text.borrow();
        let row = text.row_of(self.input_box(id).unwrap().selection.1, view.row_end).unwrap();
        (text.lines.iter().map(|entry| entry.line.text.to_string()).collect(), row, point(px(text.left), px(text.top + (row as f32 + 0.5) * text.line_height)))
    }
}

/// The char offset of a UTF-16 offset into `text`; an offset inside a surrogate pair rounds up.
pub fn utf16_to_chars(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.chars().enumerate() {
        if units >= offset {
            return index;
        }
        units += c.len_utf16();
    }
    text.chars().count()
}

pub fn chars_to_utf16(text: &str, chars: usize) -> usize {
    text.chars().take(chars).map(char::len_utf16).sum()
}

#[cfg(test)]
mod input_bounds_tests {
    use std::path::Path;

    use gpui::{Bounds, EntityInputHandler, TestAppContext};

    use super::*;

    #[gpui::test]
    fn ime_bounds_for_range_returns_caret_bounds_for_focused_input_box(cx: &mut TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-input-ime-bounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            let (sender, _) = std::sync::mpsc::channel();
            let mut workbench = Workbench::new(
                theme,
                app_root.clone(),
                None,
                crate::languages::Languages::new(&[]),
                crate::default_settings(),
                crate::host_sync::HostSync::new(sender),
                cx,
            );
            workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
            workbench
        });
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.execute_command("workbench.action.quickOpen", Vec::new(), window, cx));
            workbench.apply_input_edit(InputId::QuickInput, window, cx, |input| {
                input.set_value("hello".into());
                input.select(2, 2);
            });
        });
        cx.run_until_parked();
        let bounds = workbench.update_in(cx, |workbench, window, cx| workbench.bounds_for_range(2..2, Bounds::default(), window, cx));
        let bounds = bounds.expect("focused input box returns IME candidate bounds");
        assert!(bounds.size.width >= px(1.) && bounds.size.height >= px(16.));
        assert!(bounds.origin.x > px(0.) && bounds.origin.y > px(0.));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn ime_bounds_for_range_uses_painted_row_pitch_for_small_scm_font(cx: &mut TestAppContext) {
        use serde_json::{Value, json};

        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-scm-ime-bounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(
            config::registry::Registry::with_extensions(&[]),
            dir.join("User"),
            None,
        )));
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            let (sender, _) = std::sync::mpsc::channel();
            Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx)
        });
        cx.simulate_resize(size(px(1024.), px(768.)));
        workbench.update_in(cx, |workbench, window, cx| {
            // scm.inputFontSize = 8 -> painted row pitch is (8 * 1.5).round() = 12px (< 16px floor).
            workbench.update_user_setting("scm.inputFontSize", json!(8));
            let input = json!({ "scheme": "vscode-scm", "path": "git/scm0/input" });
            let register = vec![json!(0), Value::Null, json!("git"), json!("Git"), json!({ "scheme": "file", "path": "/w/repo" }), Value::Null, input];
            drop(workbench.handle_scm_request("$registerSourceControl", &register, window, cx));
            drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
            workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
            workbench.focus_scm_input(window, cx);
            workbench.apply_input_edit(InputId::ScmInput, window, cx, |input| {
                input.set_value("first\nsecond\nthird".into());
                input.select(13, 13);
            });
        });
        cx.run_until_parked();
        let (row0, row1, row2) = workbench.update_in(cx, |workbench, window, cx| {
            (
                workbench.bounds_for_range(0..0, Bounds::default(), window, cx).expect("row 0 IME bounds"),
                workbench.bounds_for_range(6..6, Bounds::default(), window, cx).expect("row 1 IME bounds"),
                workbench.bounds_for_range(13..13, Bounds::default(), window, cx).expect("row 2 IME bounds"),
            )
        });
        assert_eq!(row1.origin.y - row0.origin.y, px(12.));
        assert_eq!(row2.origin.y - row0.origin.y, px(24.));
        assert_eq!(row0.size.height, px(16.));
        assert_eq!(row1.size.height, px(16.));
        assert_eq!(row2.size.height, px(16.));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
