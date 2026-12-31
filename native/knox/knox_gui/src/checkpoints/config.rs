// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of the checkpoints (`checkpoints/config.ts`). Nothing is saved until the user says so.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    px,
};
use knox_view::checkpoints::config::{ConfigForm, ConfigRow, ConfigStatus, Control, Field, INTERVALS, Switch};

use super::Checkpoints;
use super::fields::FieldId;
use super::kit::{Hue, callout, card, chip, heading, note, select_box, show};
use crate::icons::Icon;
use crate::look::fade;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, column, input_box, row, scrolls, select, spinner, switch};

/// Below this the control of a setting is below its text.
const WIDE: f32 = 460.;

impl Checkpoints {
    pub(super) fn draw_config(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let form = &ui.state.checkpoints.config;
        let is_wide = self.width - 24. >= WIDE;
        let unsaved = form.is_dirty().then(|| {
            let text = ui.text("unsavedChanges");
            chip(ui, text.clone(), Hue::Yellow).said("unsaved", text)
        });
        let title = row(8.)
            .flex_none()
            .child(Icon::Settings.draw(16., ui.accent()))
            .child(heading("config-title", ui.text("checkpointConfiguration"), 14.))
            .children(unsaved);
        let status = form.status.as_ref().map(|status| {
            let hue = match status {
                ConfigStatus::Saved => Hue::Green,
                status if status.is_error() => Hue::Red,
                _ => Hue::Blue,
            };
            callout(ui, "config-status", status.show(ui.language), hue, status.is_error())
        });
        let mut page = scrolls(ui, "config").flex().flex_col().gap(px(10.)).size_full().p(px(12.)).child(title).children(status);
        for (index, section) in form.sections().into_iter().enumerate() {
            let head = row(8.)
                .px(px(12.))
                .py(px(8.))
                .border_b_1()
                .border_color(fade(ui.border(), 0.6))
                .children(Icon::lucide(section.icon).map(|icon| icon.draw(16., ui.accent())))
                .child(heading("section", ui.text(section.title_key), 13.));
            let rows = section.rows.iter().enumerate().map(|(place, setting)| {
                let line = self.draw_setting(ui, form, setting, is_wide, window, cx);
                line.when(place > 0, |line| line.border_t_1().border_color(fade(ui.border(), 0.6))).into_any_element()
            });
            let rows: Vec<_> = rows.collect();
            page = page.child(card(ui).id(("section", index)).child(head).child(column(0.).px(px(12.)).children(rows)));
        }
        let page = page.child(actions(ui, form, self.width >= 330.));
        // While the host works, nothing can be changed.
        let guard = form.is_busy.then(|| div().id("busy").absolute().inset_0().occlude().cursor_not_allowed());
        div().relative().size_full().child(page.when(form.is_busy, |page| page.opacity(0.6))).children(guard).into_any_element()
    }

    fn draw_setting(&mut self, ui: &Ui, form: &ConfigForm, setting: &ConfigRow, is_wide: bool, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let name = ui.text(setting.label_key);
        let error = match setting.control {
            Control::Field(field) => form.error_key(field).map(|key| ui.text(key)),
            _ => None,
        };
        let text = column(4.)
            .flex_1()
            .min_w_0()
            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(name.clone()))
            .child(note(ui, setting.help_key, ui.text(setting.help_key)).text_size(px(12.)))
            .children(error.map(|error| div().said("error", error.clone()).text_size(px(12.)).text_color(Hue::Red.color(ui)).child(error)));
        let control = match setting.control {
            Control::Field(field) => {
                let input = self.fields.show(ui, FieldId::Setting(field), name, &form.text(field), window, cx);
                if let Some(placeholder) = field.placeholder() {
                    input.update(cx, |input, cx| input.set_placeholder(show(ui, &placeholder), cx));
                }
                let shown = input_box(ui, &input, window, cx);
                let shown = if form.error_key(field).is_some() { shown.border_color(Hue::Red.color(ui)) } else { shown };
                shown.capture_key_down(steps(ui, form, field)).into_any_element()
            }
            Control::Switch(of) => {
                let flip = ui.act(move |controller| controller.toggle_checkpoint_setting(of));
                switch(ui, id_of(of), name, form.is_on(of), 16.).on_click(flip).into_any_element()
            }
            Control::Interval => {
                let choices = INTERVALS.map(|(hours, key)| (hours, ui.text(key))).to_vec();
                let controller = ui.controller.clone();
                let interval = select(ui, "interval", name, choices, &form.interval(), move |hours, _, _| controller.set_cleanup_interval(hours));
                select_box(ui, 6., interval).into_any_element()
            }
        };
        let is_switch = matches!(setting.control, Control::Switch(_));
        let control =
            div().flex().flex_none().when(!is_switch && is_wide, |control| control.w(px(190.))).when(!is_wide && !is_switch, Styled::w_full).child(control);
        let line = div().id(setting.label_key).flex().gap(px(10.)).w_full().py(px(10.));
        div().w_full().child(if is_wide || is_switch { line.items_start() } else { line.flex_col() }.child(text).child(control))
    }
}

fn id_of(switch: Switch) -> &'static str {
    match switch {
        Switch::AutoCheckpoints => "auto-checkpoints",
        Switch::TimedAuto => "timed-auto",
        Switch::Notifications => "notifications",
        Switch::AutoCleanup => "auto-cleanup",
        Switch::Compression => "compression",
        Switch::Encryption => "encryption",
        Switch::BinaryFiles => "binary-files",
    }
}

/// The arrows change a number by one, as in a number field of HTML.
fn steps(ui: &Ui, form: &ConfigForm, field: Field) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    let (controller, now) = (ui.controller.clone(), form.text(field).trim().parse::<i64>().ok());
    move |event, _, cx| {
        let Some((least, most)) = field.range() else { return };
        let step = match event.keystroke.key.as_str() {
            "up" => 1,
            "down" => -1,
            _ => return,
        };
        cx.stop_propagation();
        let next = now.map_or(least, |now| now.saturating_add(step)).clamp(least, most);
        controller.type_checkpoint_setting(field, &next.to_string());
    }
}

fn actions(ui: &Ui, form: &ConfigForm, is_row: bool) -> Div {
    let button = |id: &'static str, kind: ButtonKind| Button::new(ui, id).kind(kind).wide();
    let reset = button("reset", ButtonKind::Outlined).icon(Icon::Clock, 14.).label(ui.text("reset")).disabled(form.is_busy);
    let cancel = button("cancel", ButtonKind::Outlined).icon(Icon::X, 14.).label(ui.text("cancel")).disabled(!form.can_cancel());
    let save = button("save", ButtonKind::Filled).label(ui.text(if form.is_busy { "saving" } else { "save" })).disabled(!form.can_save());
    let save = if form.is_busy { save.picture(spinner(ui, "saving", 14.)) } else { save.icon(Icon::Save, 14.) };
    let actions = div().flex().flex_none().w_full().gap(px(8.)).pt(px(12.)).border_t_1().border_color(fade(ui.border(), 0.6));
    let cell = |button: Button| div().flex_1().min_w_0().when(!is_row, |cell| cell.w_full().flex_none()).child(button);
    actions
        .when(!is_row, |actions| actions.flex_col())
        .child(cell(reset.on_click(ui.act(|controller| controller.reset_checkpoint_config()))))
        .child(cell(cancel.on_click(ui.act(|controller| controller.cancel_checkpoint_config()))))
        .child(cell(save.on_click(ui.act(|controller| _ = controller.run(|this| async move { this.save_checkpoint_config().await })))))
}
