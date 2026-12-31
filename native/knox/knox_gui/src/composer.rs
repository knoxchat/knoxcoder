// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the user writes, with what stands above and below it. All but the bars above and below folds away; the draft stays.

pub(crate) mod bars;
mod cards;
mod chips;
mod code_to_edit;
mod document;
mod editor;
mod fold;
mod frame;
pub mod images;
mod input_bar;
mod keys;
mod message;
mod palette;
mod picker;
#[cfg(test)]
mod tests;
mod toolbar;

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, DragMoveEvent, ExternalPaths, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_view::chrome::{COMPOSER_SLOTS, ComposerSlot, shows_agent_meter, shows_composer};
use knox_view::controller::Controller;
use knox_view::input::Doc;
use knox_view::state::{ChatMode, Overlay, Target};

use self::cards::Cards;
pub(crate) use self::chips::path_icon;
use self::code_to_edit::CodeToEdit;
use self::editor::Editor;
pub(crate) use self::editor::key_press;
use self::fold::{Fade, Fold};
use self::images::{Images, is_image_file};
use self::message::Messages;
use self::palette::{Palette, look_inside};
use self::picker::PickerView;
use crate::field;
use crate::overlays::Overlays;
use crate::panels::Panels;
use crate::rich_text::Keys;
use crate::transcript::Transcript;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::column;

/// The texts of the composer come after those of the transcript.
const ROW: usize = usize::MAX / 2;

/// What a dragged image would go to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Drag {
    Composer,
    /// The message with this id.
    Message(String),
}

pub struct Composer {
    pub(crate) overlays: Overlays,
    pub(crate) panels: Panels,
    editor: Option<Editor>,
    messages: Messages,
    picker: PickerView,
    code_to_edit: CodeToEdit,
    cards: Cards,
    pub(crate) images: Images,
    shows_context: bool,
    drag: Option<Drag>,
    /// Of the whole view, which decides what the bars leave out.
    width: f32,
    fold: Fold,
    floats: bool,
    fade: Fade,
    /// What was so when it was drawn last: whether it was to have the keyboard, the overlay, and whether a turn ran.
    was: (bool, Option<Overlay>, bool),
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            overlays: Overlays::default(),
            panels: Panels::default(),
            editor: None,
            messages: Messages::default(),
            picker: PickerView::default(),
            code_to_edit: CodeToEdit::default(),
            cards: Cards::default(),
            images: Images::default(),
            shows_context: false,
            drag: None,
            width: 400.,
            fold: Fold::default(),
            floats: false,
            fade: Fade::default(),
            was: Default::default(),
        }
    }
}

/// The box that the text of a message is in, with the bar below it.
fn text_box(palette: &Palette, has_focus: bool) -> Div {
    let (border, background) = if has_focus { palette.focused } else { (crate::look::fade(palette.main, 0.), palette.background) };
    column(0.).w_full().px(px(8.)).pt(px(2.)).border_1().border_color(border).bg(background)
}

impl Composer {
    fn editor(&self, target: Target) -> Option<&Editor> {
        match target {
            Target::Composer => self.editor.as_ref(),
            Target::EditedMessage => self.messages.editor.as_ref(),
        }
    }

    fn editor_mut(&mut self, target: Target) -> Option<&mut Editor> {
        match target {
            Target::Composer => self.editor.as_mut(),
            Target::EditedMessage => self.messages.editor.as_mut(),
        }
    }

    /// The field of `target` has this message now, so nothing is to be put into it.
    fn typed(&mut self, target: Target, doc: &Doc) {
        if let Some(editor) = self.editor_mut(target) {
            editor.doc.clone_from(doc);
        }
    }

    /// Whether all that is left of it is a row of buttons over the end of the transcript, which then needs some room there.
    pub fn floats(&self) -> bool {
        self.floats
    }

    /// Everything below the transcript.
    pub fn draw(&mut self, ui: &Ui, transcript: &Transcript, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.floats = false;
        if !shows_composer(&ui.state) {
            return div().into_any_element();
        }
        self.follow_focus(ui, window, cx);
        let is_collapsed = ui.state.panels.composer_collapsed;
        let mut keys = Keys::of_row(ROW);
        let mut above = Vec::new();
        let mut inside = Vec::new();
        let mut below = Vec::new();
        let inner = Ui { look: look_inside(&ui.look), ..ui.clone() };
        let palette = Palette::of(&inner.look);
        let is_folded = self.fold.is_folded(is_collapsed);
        if !is_folded {
            inside.push(toolbar::draw(&inner, &palette, self.width, transcript.draw_scroll_buttons(&inner)));
        }
        for slot in COMPOSER_SLOTS {
            match slot {
                ComposerSlot::PendingTool => {
                    above.extend(bars::permission(ui));
                    above.extend(bars::queue(ui));
                }
                ComposerSlot::ContextPeek => below.extend(bars::context_peek(ui, self.shows_context, cx)),
                ComposerSlot::AcceptRejectAll => below.extend(bars::accept_reject(ui)),
                _ if is_folded => {}
                ComposerSlot::Overlay => inside.extend(self.fade.draw(&inner, &mut self.overlays, window, cx)),
                ComposerSlot::AgentMeter if shows_agent_meter(&ui.state) => inside.extend(self.panels.draw_meter(&inner, window, cx)),
                ComposerSlot::AgentMeter => {}
                ComposerSlot::Panels => {
                    inside.extend(self.panels.draw(&inner, window, cx));
                    if ui.state.chat.mode == ChatMode::Edit && ui.state.chat.history.is_empty() {
                        inside.push(self.code_to_edit.draw(&inner, &mut keys, window, cx));
                    } else {
                        inside.extend(code_to_edit::chips(&inner));
                    }
                }
                ComposerSlot::Editor => {
                    let editor = self.draw_editor(&inner, &palette, &mut keys, window, cx);
                    inside.push(div().flex_none().w_full().child(editor).into_any_element());
                }
            }
        }
        self.floats = is_folded && above.is_empty() && below.is_empty();
        let floats = self.floats;
        let section = (!is_folded).then(|| {
            let section = column(0.).w_full().min_h_0().rounded(px(8.)).bg(palette.background).text_color(inner.foreground());
            let section = section.when_some(palette.edge, |section, edge| section.border_1().border_color(edge).shadow_md());
            self.fold.draw(section.children(inside), is_collapsed)
        });
        let dock = is_collapsed.then(|| toolbar::dock(ui, transcript.draw_scroll_buttons(ui)));
        column(0.)
            .id("composer")
            .role(Role::Form)
            .aria_label(ui.text("composerRegion"))
            .flex_none()
            .w_full()
            // In a low view the overlay and the panels get shorter, not the editor.
            .max_h_full()
            .map(|composer| if floats { composer.absolute().right_0().bottom_0() } else { composer.px(px(8.)).pt(px(8.)).bg(ui.color("sideBar.background")) })
            .children(above)
            .children(section)
            .children(dock)
            .children(below)
            .into_any_element()
    }

    /// The history as a page of its own, without a transcript.
    pub fn draw_history(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.floats = false;
        div().size_full().child(self.overlays.draw(ui, Overlay::History, window, cx)).into_any_element()
    }

    fn draw_editor(&mut self, ui: &Ui, palette: &Palette, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let target = Target::Composer;
        let composer = &ui.state.composer;
        let editor = self.editor.get_or_insert_with(|| Editor::new(ui, palette, target, window, cx));
        editor.update(&composer.doc, composer.caret, &ui.state.chat.session_id, cx);
        let has_focus = editor.has_focus(window, cx);
        let urls: Vec<&str> = composer.images.iter().map(|image| image.url.as_str()).collect();
        let remove = |index: usize, controller: &Arc<Controller>| {
            controller.store.update_if(|state| {
                let is_there = index < state.composer.images.len();
                if is_there {
                    state.composer.images.remove(index);
                }
                is_there
            });
        };
        let thumbs = self.images.draw(ui, &urls, "uploadedImageAlt", Some(Rc::new(remove)));
        let blocks = editor.field.read(cx).buffer.cards().to_vec();
        let cards = self.cards.draw(ui, &blocks, Some(target), keys, cx);
        let caret = editor.field.read(cx).caret_bounds().unwrap_or_default();
        let text = editor.draw(ui, palette, target, window, cx);
        let picker = self.picker.draw(ui, target, caret, window, cx);
        let bar = input_bar::draw(ui, palette, target, self.width);
        text_box(palette, has_focus)
            .rounded_b(px(8.))
            .when_some(palette.edge.filter(|_| !has_focus || ui.contrast_border().is_none()), |element, edge| {
                element.border_0().border_t_1().border_color(edge)
            })
            .children(thumbs)
            .children(input_bar::remember_notice(ui))
            .children(cards)
            .child(text)
            .child(bar)
            .children(picker)
            .into_any_element()
    }

    /// What the state asks for: the keyboard, or that a hidden composer shows because there is something in it to do.
    fn follow_focus(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) {
        let state = &ui.state;
        let is_active = ui.busy().is_active;
        let now = (state.composer.focused, state.overlay, is_active);
        let (had_focus, overlay, was_active) = std::mem::replace(&mut self.was, now);
        let is_asked = state.composer.focused && !had_focus;
        let opens = is_asked || (state.overlay.is_some() && state.overlay != overlay);
        if opens && state.panels.composer_collapsed {
            cx.defer_in(window, |view, window, cx| view.fold_composer(false, window, cx));
            return;
        }
        let has_query = state.composer.picker.as_ref().is_some_and(|picker| picker.query_item.is_some());
        if is_asked && !has_query && !self.editor.as_ref().is_some_and(|editor| editor.has_focus(window, cx)) {
            cx.defer_in(window, |view, window, cx| view.focus_editor_of(Target::Composer, window, cx));
        }
        if was_active && !is_active && !state.panels.composer_collapsed {
            cx.defer_in(window, |view, window, cx| {
                // Not out of a text that the user writes elsewhere.
                if view.focus.contains_focused(window, cx) && field::focused(window, cx).is_none() {
                    view.focus_editor_of(Target::Composer, window, cx);
                }
            });
        }
    }
}

impl KnoxView {
    /// Gives the keyboard to the composer or to the message that is edited.
    pub(crate) fn focus_editor_of(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer.editor(target).is_none() {
            let ui = self.ui(cx);
            let ui = Ui { look: look_inside(&ui.look), ..ui };
            let editor = Editor::new(&ui, &Palette::of(&ui.look), target, window, cx);
            match target {
                Target::Composer => self.composer.editor = Some(editor),
                Target::EditedMessage => self.composer.messages.editor = Some(editor),
            }
        }
        if let Some(editor) = self.composer.editor(target) {
            editor.focus(window, cx);
        }
    }

    /// The button that keeps what is selected in the composer, else all of it, as a memory.
    fn remember_selection(&mut self, cx: &App) {
        let selection = self.composer.editor.as_ref().and_then(|editor| editor.field.read(cx).selected_text()).unwrap_or_default();
        self.controller().remember(&selection);
    }

    fn drag_over(&mut self, over: &Drag, event: &DragMoveEvent<ExternalPaths>, cx: &mut Context<Self>) {
        let is_inside = event.bounds.contains(&event.event.position);
        let takes_images = || {
            let has_images = event.drag(cx).paths().iter().any(|path| is_image_file(path));
            has_images && self.controller().store.read(|state| state.models.images_supported)
        };
        if is_inside && self.composer.drag.as_ref() != Some(over) && takes_images() {
            self.composer.drag = Some(over.clone());
            cx.notify();
        } else if !is_inside && self.composer.drag.as_ref() == Some(over) {
            self.composer.drag = None;
            cx.notify();
        }
    }
}
