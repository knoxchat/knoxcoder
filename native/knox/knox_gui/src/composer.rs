// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Where the user writes, with what stands above and below it.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div};
use knox_view::chrome::{COMPOSER_SLOTS, ComposerSlot};

use crate::overlays::Overlays;
use crate::panels::Panels;
use crate::rich_text::{Keys, RichText};
use crate::ui::Ui;
use crate::view::KnoxView;

#[derive(Default)]
pub struct Composer {
    overlays: Overlays,
    panels: Panels,
}

impl Composer {
    /// Everything below the transcript.
    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let slots = COMPOSER_SLOTS.into_iter().filter_map(|slot| match slot {
            ComposerSlot::Overlay => ui.state.overlay.map(|overlay| self.overlays.draw(ui, overlay, window, cx)),
            ComposerSlot::AgentMeter => self.panels.draw_meter(ui, window, cx),
            ComposerSlot::Panels => self.panels.draw(ui, window, cx),
            ComposerSlot::PendingTool | ComposerSlot::Editor | ComposerSlot::ContextPeek | ComposerSlot::AcceptRejectAll => None,
        });
        div().flex().flex_col().flex_none().w_full().children(slots.collect::<Vec<_>>()).into_any_element()
    }

    /// A message of the user in the transcript, which a click turns into an editor.
    pub fn draw_message(&mut self, ui: &Ui, index: usize, keys: &mut Keys, _: &mut Window, _: &mut Context<KnoxView>) -> AnyElement {
        let Some(message) = ui.state.chat.history.get(index) else { return div().into_any_element() };
        let mut text = RichText::new(ui.size(), (ui.size() * 1.45).round());
        text.push(&message.content, gpui::font(ui.font.clone()), ui.foreground());
        div().w_full().child(std::rc::Rc::new(text).draw(keys.next(), &ui.selection)).into_any_element()
    }
}
