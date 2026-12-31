// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The row below the text of a message: what goes with it, the model, and Send.

use std::f32::consts::TAU;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, InteractiveElement, IntoElement, ParentElement, PathBuilder, Rgba, Role, StatefulInteractiveElement, Styled, canvas, div, point, px,
};
use knox_view::chrome::{send_key, turn_is_active};
use knox_view::context_meter::{ContextLevel, ContextUsage, format_tokens};
use knox_view::input::submit::is_send_disabled;
use knox_view::models::add::effort_label_key;
use knox_view::models::names::{short_title, title};
use knox_view::state::{ChatMode, Target};
use knox_view::text::Text;

use super::palette::Palette;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, Choice, MenuItem, label, menu, row, spacer};

/// Below these widths of the view, some buttons and words hide.
pub const NARROW: f32 = 250.;
pub const COMPACT: f32 = 330.;
const WIDE: f32 = 460.;

pub fn draw(ui: &Ui, palette: &Palette, target: Target, width: f32) -> AnyElement {
    let state = &ui.state;
    let is_composer = target == Target::Composer;
    let text_size = (ui.size() - 2.).max(1.);
    let small = (ui.size() - 3.).max(1.);
    let is_narrow = width < NARROW;
    let attach = (state.models.images_supported && !is_narrow).then(|| {
        Button::new(ui, "attach")
            .color(palette.icon)
            .icon(Icon::AttachImage, 14.)
            .title(ui.text("attachImage"))
            .on_click(ui.change(move |view, _, cx| view.pick_images(target, cx)))
    });
    let context = (!is_narrow).then(|| {
        let button = Button::new(ui, "add-context").color(palette.icon).icon(Icon::AddContext, 13.).title(ui.text("addContext"));
        button.on_click(ui.change(move |view, window, cx| {
            match target {
                Target::Composer => view.controller().insert_context(None),
                Target::EditedMessage => view.add_context_to_edited(),
            }
            view.focus_editor_of(target, window, cx);
        }))
    });
    let remember = (is_composer && !is_narrow).then(|| {
        Button::new(ui, "remember")
            .color(palette.icon)
            .icon(Icon::Bookmark, 13.)
            .name(ui.text("composerRemember"))
            .title(ui.text("composerRememberHint"))
            .on_click(ui.change(|view, _, cx| view.remember_selection(cx)))
    });
    let web = state.models.web_search_supported.then(|| {
        let is_on = state.models.web_search_enabled;
        Button::new(ui, "web-search")
            .color(if is_on { palette.main } else { palette.icon })
            .icon(Icon::Globe, 12.)
            .title(ui.text(if is_on { "webSearchTooltipActive" } else { "webSearchTooltipInactive" }))
            .selected(is_on)
            .disabled(is_composer && state.chat.is_streaming)
            .on_click(ui.act(|controller| controller.store.update(|state| state.models.web_search_enabled = !state.models.web_search_enabled)))
    });
    let exit = (state.chat.mode == ChatMode::Edit && width >= COMPACT).then(|| {
        let text = ui.text("exitEdit");
        div().underline().opacity(0.85).child(
            Button::new(ui, "exit-edit")
                .color(palette.icon)
                .text_size(small)
                .label(if width < WIDE { text.clone() } else { format!("Esc {text}").into() })
                .title(text)
                .on_click(ui.act(|controller| {
                    controller.run(|this| async move { this.exit_edit_mode(true).await });
                })),
        )
    });
    let usage = state.chat.context_usage.as_ref().filter(|usage| is_composer && usage.session_id == state.chat.session_id && !state.chat.history.is_empty());
    row(0.)
        .w_full()
        .pt(px(4.))
        .pb(px(4.))
        .text_size(px(text_size))
        .children(attach)
        .children(context)
        .children(remember)
        .child(models(ui, palette, target, text_size))
        .children(efforts(ui, palette, target, text_size))
        .children(web)
        .child(spacer())
        .child(row(4.).flex_none().text_size(px(small)).children(exit).children(usage.map(|usage| meter(ui, usage))).child(send(ui, palette, target, small)))
        .into_any_element()
}

fn send(ui: &Ui, palette: &Palette, target: Target, size: f32) -> Button {
    if target == Target::Composer && turn_is_active(&ui.state) {
        let icon = div().size(px(18.)).flex().items_center().justify_center().rounded(px(4.)).bg(palette.stop_fill).child(Icon::Cancel.draw(12., palette.stop));
        return Button::new(ui, "cancel")
            .color(palette.stop)
            .picture(icon)
            .title(ui.text("cancelGeneration"))
            .on_click(ui.act(|controller| controller.cancel()));
    }
    let controller = ui.controller.clone();
    Button::new(ui, "send")
        .color(palette.main)
        .icon(Icon::Send, 12.)
        .label(ui.text(send_key(&ui.state)))
        .title(ui.text("sendMessage"))
        .text_size(size)
        .disabled(target == Target::Composer && is_send_disabled(&ui.state))
        .on_click(move |event: &ClickEvent, _, _| {
            let alt = event.modifiers().alt;
            match target {
                Target::Composer => controller.send(alt),
                Target::EditedMessage => controller.submit_edit(alt),
            }
        })
}

fn id_of(name: &str, target: Target) -> gpui::SharedString {
    format!("{name}-{target:?}").into()
}

fn models(ui: &Ui, palette: &Palette, target: Target, size: f32) -> AnyElement {
    let models = &ui.state.models;
    let choices = models.choices();
    let current = models.selected_model().or(choices.first());
    let name = current.map(|model| short_title(model, choices)).filter(|name| !name.is_empty());
    let name = name.map_or_else(|| ui.text("selectModel"), Into::into);
    let trigger = Button::new(ui, "model")
        .color(palette.main)
        .name(format!("{}: {name}", ui.text("models")))
        .label(name)
        .title(ui.text("models"))
        .text_size(size)
        .end(Icon::ChevronsDown.draw(12., palette.main))
        .shrinks();
    if choices.is_empty() {
        return trigger.on_click(ui.act(|controller| controller.open_add_model())).into_any_element();
    }
    let list = ui.clone();
    let danger = gpui::rgb(if ui.kind.is_light() { 0xb91c1c } else { 0xf87171 });
    let items = move || {
        let models = &list.state.models;
        let current = models.selected_model().or(models.choices().first()).map(|model| model.title.clone());
        let mut items: Vec<MenuItem> = Vec::new();
        for model in models.sorted_choices() {
            let is_current = current.as_deref() == Some(&model.title);
            let lacks_key = model.api_key.as_deref() == Some("");
            let [selected, deleted] = [list.controller.clone(), list.controller.clone()];
            let opened = list.controller.clone();
            let (chosen, gone) = (model.title.clone(), model.title.clone());
            let mut choice = Choice::new(title(model, models.choices()), move |_, _| {
                if !is_current {
                    selected.select_model(Some(&chosen));
                }
            })
            .icon(Icon::Cpu.draw(14., list.accent()))
            .checked(is_current)
            .disabled(lacks_key)
            .action(Icon::Trash, list.text("deleteModel"), danger, move |_, _| deleted.delete_model(&gone))
            .action(Icon::Settings, list.text("configureModel"), list.foreground(), move |_, _| opened.open_profile());
            if lacks_key {
                choice = choice.detail(format!("({})", list.text("missingApiKey")));
            }
            items.push(choice.into());
        }
        let controller = list.controller.clone();
        items.push(
            Choice::new(list.text("addModel"), move |_, _| controller.open_add_model()).icon(Icon::Plus.draw(12., list.accent())).color(list.accent()).into(),
        );
        items
    };
    div().min_w_0().max_w(gpui::relative(0.5)).child(menu(ui, id_of("models", target), trigger, items).above().starts_on_choice()).into_any_element()
}

fn efforts(ui: &Ui, palette: &Palette, target: Target, size: f32) -> Option<AnyElement> {
    let models = &ui.state.models;
    if models.reasoning_efforts.is_empty() {
        return None;
    }
    let text = |ui: &Ui, effort: &str| effort_label_key(effort).map_or_else(|| effort.to_owned().into(), |key| ui.text(key));
    let current = models.reasoning_effort.as_deref().map_or_else(|| ui.text("reasoningEffortSelect"), |effort| text(ui, effort));
    let trigger = Button::new(ui, "effort")
        .name(format!("{}: {current}", ui.text("reasoningEffortTooltip")))
        .color(palette.effort)
        .icon(Icon::Brain, 12.)
        .label(current)
        .title(ui.text("reasoningEffortTooltip"))
        .text_size(size)
        .end(Icon::ChevronDown.draw(12., fade(palette.effort, 0.7)))
        .disabled(ui.state.chat.is_streaming);
    let list = ui.clone();
    let items = move || {
        let models = &list.state.models;
        let choice = |effort: &String| {
            let (controller, value) = (list.controller.clone(), effort.clone());
            Choice::new(text(&list, effort), move |_, _| controller.set_reasoning_effort(&value))
                .checked(models.reasoning_effort.as_ref() == Some(effort))
                .into()
        };
        models.reasoning_efforts.iter().map(choice).collect()
    };
    Some(menu(ui, id_of("efforts", target), trigger, items).above().min_width(104.).starts_on_choice().into_any_element())
}

/// How full the context of the model is.
fn meter(ui: &Ui, usage: &ContextUsage) -> AnyElement {
    let ratio = usage.ratio();
    let percent = (ratio * 100.).round();
    let color = match usage.level() {
        ContextLevel::Ok => ui.primary(),
        ContextLevel::Warn => ui.warning(),
        ContextLevel::High => ui.error(),
    };
    let guess = if usage.estimated { " (~)" } else { "" };
    let title = format!("{} {percent}%: {} / {}{guess}", ui.text("contextMeterTitle"), format_tokens(usage.used), format_tokens(usage.limit));
    row(4.)
        .id("context-meter")
        .role(Role::Label)
        .aria_label(title.clone())
        .flex_none()
        .text_color(fade(ui.foreground(), 0.85))
        .tooltip(tooltip(title))
        .child(ring(ratio as f32, color))
        .child(label(format!("{percent}%")))
        .into_any_element()
}

/// A ring that is filled up to `part` of 1, from the top on.
fn ring(part: f32, color: Rgba) -> AnyElement {
    const SIZE: f32 = 16.;
    let paint = move |bounds: gpui::Bounds<gpui::Pixels>, (), window: &mut gpui::Window, _: &mut gpui::App| {
        let radius = SIZE * 10. / 28.;
        let at = |turn: f32| bounds.center() + point(px(radius * (turn * TAU).sin()), px(-radius * (turn * TAU).cos()));
        let mut arc = |to: f32, color: Rgba| {
            const STEPS: usize = 48;
            let mut path = PathBuilder::stroke(px(SIZE * 3. / 28.));
            path.move_to(at(0.));
            (1..=STEPS).for_each(|step| path.line_to(at(to * step as f32 / STEPS as f32)));
            // A path that is no path is not drawn.
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        };
        arc(1., fade(color, 0.22));
        if part > 0. {
            arc(part, color);
        }
    };
    canvas(|_, _, _| (), paint).size(px(SIZE)).flex_none().into_any_element()
}

/// Says that what the user wanted to remember is in Knox's memory, or is not.
pub fn remember_notice(ui: &Ui) -> Option<AnyElement> {
    let browser = &ui.state.memory.browser;
    let notice = browser.notice.as_ref().or(browser.error.as_ref()).filter(|text| matches!(text, Text::Key("memoryCreated" | "memoryCreateFailed", _)))?;
    let text = gpui::SharedString::from(notice.show(ui.language));
    let notice = div()
        .id("remember-notice")
        .role(Role::Status)
        .aria_label(text.clone())
        .mx(px(8.))
        .mb(px(6.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .bg(fade(ui.fill(), 0.16))
        .text_size(px(12.))
        .line_height(gpui::relative(1.3))
        .when_some(ui.contrast_border(), |notice, color| notice.border_1().border_color(color))
        .child(text);
    Some(notice.into_any_element())
}
