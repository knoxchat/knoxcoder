// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text fields of the Checkpoint Graph. What they hold is in `knox_view`'s state; here are the elements that the user types in.

use std::collections::HashMap;

use gpui::{AppContext, Context, Entity, Focusable, SharedString, Subscription, Window};
use knox_view::checkpoints::config::Field;
use knox_view::input::keys::{Key, KeyPress};

use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::ui::Ui;
use crate::view::KnoxView;

const SIZE: f32 = 12.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldId {
    Find,
    Prompt,
    LaneColor(usize),
    ListSearch,
    TimelineSearch,
    BranchName,
    Setting(Field),
}

#[derive(Default)]
pub(super) struct Fields {
    fields: HashMap<FieldId, (Entity<TextField>, Subscription)>,
}

impl Fields {
    /// The field, which holds `value` from now on. What is not taken over before the field is left stays while the user types.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        id: FieldId,
        name: impl Into<SharedString>,
        value: &str,
        window: &mut Window,
        cx: &mut Context<KnoxView>,
    ) -> Entity<TextField> {
        let name = name.into();
        let (field, _) = self.fields.entry(id).or_insert_with(|| {
            let field = cx.new(|cx| TextField::new(FieldOptions::line(name.clone()), FieldStyle::of(ui, SIZE), window, cx));
            let events = cx.subscribe_in(&field, window, move |view, field, event, _, cx| {
                let text = field.read(cx).text().to_owned();
                view.checkpoint_field(id, *event, &text);
                cx.notify();
            });
            (field, events)
        });
        let field = field.clone();
        let is_typed = field.read(cx).focus_handle(cx).is_focused(window) && matches!(id, FieldId::LaneColor(_));
        field.update(cx, |field, cx| {
            if matches!(id, FieldId::ListSearch | FieldId::TimelineSearch) {
                field.set_placeholder(name.clone(), cx);
            }
            field.options.label = name;
            field.set_style(FieldStyle::of(ui, SIZE), cx);
            if !is_typed && !field.is_composing() {
                field.set_text(value, cx);
            }
        });
        field
    }

    pub(super) fn has(&self, id: FieldId) -> bool {
        self.fields.contains_key(&id)
    }

    /// Gives it the keyboard after this frame: a dialog that opens takes it first.
    pub(super) fn focus(&self, id: FieldId, window: &Window, cx: &mut gpui::App) {
        if let Some((field, _)) = self.fields.get(&id) {
            let focus = field.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
    }
}

impl KnoxView {
    fn checkpoint_field(&mut self, id: FieldId, event: FieldEvent, text: &str) {
        let controller = self.controller().clone();
        match (id, event) {
            // What Escape closes is for the page to say.
            (_, FieldEvent::Escape) => {
                controller.checkpoint_key_down(KeyPress { key: Key::Escape, shift: false, alt: false, meta: false }, true);
            }
            (FieldId::Find, FieldEvent::Changed) => controller.find_in_graph(text),
            (FieldId::Find, FieldEvent::Enter) => controller.step_graph_find(false),
            (FieldId::Prompt, FieldEvent::Changed) => controller.set_prompt_value(text),
            (FieldId::Prompt, FieldEvent::Enter) => _ = controller.run(|this| async move { this.confirm_graph_prompt().await }),
            (FieldId::LaneColor(index), FieldEvent::Enter | FieldEvent::Blurred) => {
                let is_new = controller.store.read(|state| state.checkpoints.graph.ui.lane_colors.get(index).is_some_and(|color| color != text));
                if is_new {
                    controller.change_graph_ui(|ui| ui.lane_colors[index] = text.into());
                }
            }
            (FieldId::ListSearch, FieldEvent::Changed) => controller.search_checkpoints(text),
            (FieldId::TimelineSearch, FieldEvent::Changed) => controller.search_timeline(text),
            (FieldId::BranchName, FieldEvent::Changed) => controller.set_timeline_branch_name(text),
            (FieldId::BranchName, FieldEvent::Enter) => _ = controller.run(|this| async move { this.create_timeline_branch().await }),
            (FieldId::Setting(field), FieldEvent::Changed) => controller.type_checkpoint_setting(field, text),
            (FieldId::Setting(field), FieldEvent::Blurred) => controller.leave_checkpoint_setting(field),
            _ => {}
        }
    }
}
