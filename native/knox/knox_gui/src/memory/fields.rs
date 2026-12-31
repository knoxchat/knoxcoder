// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text fields of the Memory page. What they hold is in `knox_view`'s state; here are the elements that the user types in.

use std::collections::HashMap;

use gpui::{AppContext, Context, Div, Entity, Focusable, InteractiveElement, KeyDownEvent, ParentElement, SharedString, Styled, Subscription, Window, div, px};
use knox_util::js;
use knox_view::memory::settings::{EXPERT, Field, Number, NumberFormat, PRODUCT, Shown};

use super::kit::SMALL;
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, search_box};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldId {
    Memories,
    Sessions,
    Entities,
    Recipes,
    FormTitle,
    FormContent,
    RecipeTitle,
    RecipeNotes,
    SlotName,
    PreconditionValue,
    /// By its key.
    Setting(&'static str),
    ExportPassword,
    ImportPassword,
}

impl FieldId {
    fn options(self, name: SharedString) -> FieldOptions {
        match self {
            Self::FormContent => FieldOptions::lines(name, (5, 12)),
            Self::RecipeNotes => FieldOptions::lines(name, (2, 8)),
            Self::ExportPassword | Self::ImportPassword => FieldOptions { is_password: true, ..FieldOptions::line(name) },
            _ => FieldOptions::line(name),
        }
    }
}

/// The setting with this key.
pub(super) fn setting(key: &str) -> Option<&'static Field> {
    PRODUCT.fields.iter().chain(EXPERT.iter().flat_map(|group| group.fields)).find(|field| field.key == key)
}

#[derive(Default)]
pub(super) struct Fields {
    fields: HashMap<FieldId, (Entity<TextField>, Subscription)>,
    /// The setting that the user types and did not finish yet.
    typed: Option<&'static str>,
}

/// What a field holds and says.
pub(super) struct Holds<'a> {
    pub name: SharedString,
    pub placeholder: SharedString,
    pub value: &'a str,
    pub is_disabled: bool,
}

impl<'a> Holds<'a> {
    pub(super) fn new(name: SharedString, value: &'a str) -> Self {
        Self { name, placeholder: SharedString::default(), value, is_disabled: false }
    }

    pub(super) fn placeholder(self, placeholder: SharedString) -> Self {
        Self { placeholder, ..self }
    }

    pub(super) fn disabled(self, is_disabled: bool) -> Self {
        Self { is_disabled, ..self }
    }
}

impl Fields {
    /// The field, which holds this value from now on. A setting that the user types stays until it is finished.
    pub(super) fn show(&mut self, ui: &Ui, id: FieldId, holds: Holds, window: &mut Window, cx: &mut Context<KnoxView>) -> Entity<TextField> {
        let Holds { name, placeholder, value, is_disabled } = holds;
        let (field, _) = self.fields.entry(id).or_insert_with(|| {
            let field = cx.new(|cx| TextField::new(id.options(name.clone()), FieldStyle::of(ui, SMALL), window, cx));
            let events = cx.subscribe_in(&field, window, move |view, field, event, window, cx| {
                let text = field.read(cx).text().to_owned();
                view.memory_field(id, *event, &text, window, cx);
                cx.notify();
            });
            (field, events)
        });
        let field = field.clone();
        let is_typed = matches!(id, FieldId::Setting(key) if self.typed == Some(key));
        field.update(cx, |field, cx| {
            field.options.label = name;
            field.is_disabled = is_disabled;
            field.set_placeholder(placeholder, cx);
            field.set_style(FieldStyle::of(ui, SMALL), cx);
            if !is_typed && !field.is_composing() {
                field.set_text(value, cx);
            }
        });
        field
    }

    /// Gives it the keyboard after this frame: a dialog that opens takes it first.
    pub(super) fn focus(&self, id: FieldId, window: &Window, cx: &mut gpui::App) {
        if let Some((field, _)) = self.fields.get(&id) {
            let focus = field.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
    }

    /// A field that searches, with a button that empties it.
    pub(super) fn search(&mut self, ui: &Ui, id: FieldId, key: &'static str, query: &str, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let holds = Holds::new(ui.text(key), query).placeholder(ui.text(key));
        let field = self.show(ui, id, holds, window, cx);
        let clear = (!query.is_empty()).then(|| {
            let clear = Button::new(ui, "clear-search").color(ui.muted()).icon(Icon::X, 12.).title(ui.text("clearSearch"));
            let clear = clear.on_click(ui.change(move |view, window, cx| {
                view.memory_field(id, FieldEvent::Changed, "", window, cx);
                view.memory.fields.focus(id, window, cx);
            }));
            div().absolute().right(px(6.)).top_0().bottom_0().flex().items_center().child(clear)
        });
        div().relative().flex().flex_none().w_full().child(search_box(ui, &field, window, cx)).children(clear)
    }
}

/// The number after or before the typed one, as in the number fields of a web page.
fn stepped(number: &Number, text: &str, up: bool) -> Option<String> {
    let typed: f64 = js::trim(text).parse().ok()?;
    let (step, scale) = match number.format {
        NumberFormat::Whole => (1., 1.),
        NumberFormat::Percent => (1., 100.),
        NumberFormat::Decimal { step } => (step, 1.),
    };
    let next = if up { typed + step } else { typed - step };
    // Without the digits that adding fractions leaves.
    let next = (next * 1e9).round() / 1e9;
    Some(js::number_to_string(next.clamp(number.min * scale, number.max * scale)))
}

/// Around a field for a number: the arrows up and down change it by a step.
pub(super) fn with_steps(ui: &Ui, field: &'static Field, number: Number, input: Div) -> impl gpui::IntoElement + use<> {
    let view = ui.view.clone();
    div()
        .id(field.key)
        .capture_key_down(move |event: &KeyDownEvent, _, cx| {
            let up = match event.keystroke.key.as_str() {
                _ if event.keystroke.modifiers.modified() => return,
                "up" => true,
                "down" => false,
                _ => return,
            };
            // An error means that the view has closed.
            _ = view.update(cx, |view, cx| {
                let Some((input, _)) = view.memory.fields.fields.get(&FieldId::Setting(field.key)) else { return };
                let input = input.clone();
                if let Some(text) = stepped(&number, input.read(cx).text(), up) {
                    view.memory.fields.typed = Some(field.key);
                    input.update(cx, |input, cx| input.set_text(&text, cx));
                    cx.stop_propagation();
                }
            });
        })
        .child(input)
}

impl KnoxView {
    fn memory_field(&mut self, id: FieldId, event: FieldEvent, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        match (id, event) {
            // What Escape closes is for the view to say.
            (_, FieldEvent::Escape) => self.escape(window, cx),
            (FieldId::Memories, FieldEvent::Changed) => controller.search_memories(text),
            (FieldId::Sessions, FieldEvent::Changed) => controller.search_memory_sessions(text),
            (FieldId::Entities, FieldEvent::Changed) => controller.search_memory_graph(text),
            (FieldId::Recipes, FieldEvent::Changed) => controller.filter_recipes(|filter| filter.query = text.into()),
            (FieldId::FormTitle, FieldEvent::Changed) => controller.change_memory_form(|form| form.title = text.into()),
            (FieldId::FormContent, FieldEvent::Changed) => controller.change_memory_form(|form| form.content = text.into()),
            (FieldId::RecipeTitle, FieldEvent::Changed) => controller.edit_recipe(|edits| edits.title = text.into()),
            (FieldId::RecipeNotes, FieldEvent::Changed) => controller.edit_recipe(|edits| edits.notes = text.into()),
            (FieldId::SlotName, FieldEvent::Changed) => controller.edit_recipe(|edits| edits.slot_name = text.into()),
            (FieldId::PreconditionValue, FieldEvent::Changed) => controller.edit_recipe(|edits| edits.precondition_value = text.into()),
            (FieldId::ExportPassword, FieldEvent::Changed) => controller.set_memory_passwords(|export, _| *export = text.into()),
            (FieldId::ImportPassword, FieldEvent::Changed) => controller.set_memory_passwords(|_, import| *import = text.into()),
            (FieldId::Setting(key), FieldEvent::Changed) => self.memory.fields.typed = Some(key),
            // What is not valid goes back to what it was.
            (FieldId::Setting(key), FieldEvent::Enter | FieldEvent::Blurred) => {
                if self.memory.fields.typed.take_if(|typed| *typed == key).is_some()
                    && let Some(field) = setting(key)
                {
                    controller.set_memory_config(field, &Shown::Text(text.into()));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_view::memory::settings::Control;

    use super::*;

    #[test]
    fn the_arrows_change_a_number_by_a_step() {
        let number = |key| match setting(key).unwrap().control {
            Control::Number(number) => number,
            _ => panic!("{key} is no number"),
        };
        let up = |key, text| stepped(&number(key), text, true);
        assert_eq!(up("retrieval_top_k", "50").as_deref(), Some("51"));
        assert_eq!(up("retrieval_top_k", "100").as_deref(), Some("100"));
        assert_eq!(up("wm_inject_min_relevance", "35").as_deref(), Some("36"));
        assert_eq!(up("ppr_alpha", "0.15").as_deref(), Some("0.16"));
        assert_eq!(stepped(&number("context_procedure_limit"), "1", false).as_deref(), Some("1"));
        assert_eq!(up("retrieval_top_k", "many"), None);
    }
}
