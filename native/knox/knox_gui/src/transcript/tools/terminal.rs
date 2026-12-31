// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A command and the end of what it prints.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, Role, SharedString, StatefulInteractiveElement,
    Styled, div, px, rgb,
};
use knox_types::ToolStatus;
use knox_util::clock::now_ms;
use knox_view::activity::format_elapsed;
use knox_view::state::ToolCall;
use knox_view::tools::ansi::{Color, DARK, LIGHT, parse};
use knox_view::tools::output;
use knox_view::tools::terminal;
use knox_view::tools::terminal::{LINE_HEIGHT, body_height, command, log_path, tail};

use super::super::Drawing;
use super::file::is_running;
use super::lines::Lines;
use crate::icons::Icon;
use crate::rich_text::RichText;
use crate::widgets::{Button, Said, chevron, column, copy_button, label, row, tick};

/// What a command printed.
struct Printed {
    command: String,
    /// All of it, for a copy.
    raw: String,
    end: Lines,
    /// Lines before the end.
    hidden: usize,
    log: Option<String>,
}

impl Printed {
    fn new(call: &ToolCall, language: knox_util::i18n::Language) -> Self {
        let raw = match terminal::output(&call.output_items) {
            "" => output::text(call),
            text => text.to_owned(),
        };
        let (end, hidden) = tail(&raw);
        Self { command: command(&call.name, &call.parsed_args, language), end: Lines::new(parse(end)), hidden, log: log_path(&raw).map(str::to_owned), raw }
    }
}

impl Drawing<'_, '_> {
    pub(super) fn terminal(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let ui = self.ui;
        let printed = self.made.get(slot, "terminal", || Printed::new(call, ui.language));
        let is_running = is_running(call);
        let name = format!("card:{}", call.id);
        let is_open = self.chat.is_open(&name).unwrap_or(true);
        let green = ui.first(&["testing.iconPassed"], if ui.kind.is_light() { 0x22863a } else { 0x27c93f });
        let line = self.box_color();
        let has_labels = self.chat.width() >= 330.;

        let toggle = chevron(ui, "fold", is_open).on_click(ui.change(move |view, _, _| view.transcript.set_open(name.clone(), !is_open)));
        let hidden = (printed.hidden > 0).then(|| {
            let text = ui.text_with("truncatedTerminalOutput", &[("lines", &printed.hidden)]);
            label(text.clone()).said("hidden-lines", text).opacity(0.7)
        });
        // What stands at the right goes below it where there is no room.
        let left = row(6.)
            .flex_grow(1.)
            .flex_shrink_0()
            .max_w_full()
            .child(toggle)
            .child(Icon::SquareTerminal.draw(13., ui.first(&["terminal.ansiGreen"], 0x0dbc79)))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(ui.text("terminal")))
            .children(hidden);
        let action = |id: &'static str, icon: Icon, key: &str| {
            let button = Button::new(ui, id).icon(icon, 14.).title(ui.text(key));
            if has_labels { button.label(ui.text(key)) } else { button }
        };
        let stop = is_running.then(|| {
            let id = call.id.clone();
            action("stop", Icon::Cancel, "stopCommand").on_click(ui.act(move |controller| controller.cancel_tool(&id)))
        });
        let copy = (!printed.raw.is_empty()).then(|| {
            let printed = printed.clone();
            let copy = copy_button(ui, "copy-output", move || printed.raw.clone()).title(ui.text("copyOutput"));
            if has_labels { copy.label(ui.text("copy")) } else { copy }
        });
        let log =
            printed.log.clone().map(|path| action("log", Icon::FileText, "openFullLog").on_click(ui.act(move |controller| controller.show_file(&path, None))));
        let copy_command = (!printed.command.is_empty()).then(|| {
            let printed = printed.clone();
            copy_button(ui, "copy-command", move || printed.command.clone()).title(ui.text("copyCommand"))
        });
        let badge = self.badge(call, green);
        let right =
            row(4.).flex_none().max_w_full().flex_wrap().justify_end().children(badge).children(stop).children(copy).children(log).children(copy_command);
        let head = row(6.)
            .flex_wrap()
            .justify_between()
            .px(px(6.))
            .py(px(3.))
            .text_size(px(12.))
            .when(is_open, |head| head.border_b_1().border_color(line))
            .child(left)
            .child(right);
        let body = is_open.then(|| self.printed(call, &printed));
        div()
            .id("terminal")
            .role(Role::Group)
            .aria_label(ui.text("terminal"))
            .w_full()
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(if is_running { green } else { line })
            .bg(ui.color("editor.background"))
            .child(head)
            .children(body)
            .into_any_element()
    }

    /// What became of the command, and for how long it runs.
    fn badge(&mut self, call: &ToolCall, green: Rgba) -> Option<AnyElement> {
        let ui = self.ui;
        let (key, color) = match call.status {
            ToolStatus::Calling | ToolStatus::Generating => ("running", green),
            ToolStatus::Done => ("toolUsed", green),
            ToolStatus::Canceled => ("toolCanceled", ui.error()),
            _ => return None,
        };
        let badge = |picture: AnyElement, text: SharedString| {
            let badge = row(4.).flex_none().px(px(7.)).rounded(px(10.)).border_1().border_color(ui.contrast_border().unwrap_or(crate::look::fade(color, 0.)));
            badge.bg(crate::look::fade(color, 0.12)).text_size(px(11.)).text_color(color).child(picture).child(text.clone()).said("state", text)
        };
        if call.status == ToolStatus::Canceled || call.status == ToolStatus::Done {
            let icon = if call.status == ToolStatus::Done { Icon::Check } else { Icon::Cancel };
            return Some(badge(icon.draw(12., color).into_any_element(), ui.text(key)).into_any_element());
        }
        let dot = div().size(px(6.)).rounded_full().bg(color);
        let dot = if ui.reduces_motion {
            dot.into_any_element()
        } else {
            let pulse = Animation::new(Duration::from_millis(1400)).repeat();
            dot.with_animation("pulse", pulse, |dot, at| dot.opacity(0.65 + 0.35 * (at * std::f32::consts::TAU).cos())).into_any_element()
        };
        let time = (call.status == ToolStatus::Calling).then(|| self.running_for(&call.id));
        Some(badge(dot, ui.text(key)).children(time).into_any_element())
    }

    /// Since the chat shows the call as running.
    pub(super) fn running_for(&mut self, id: &str) -> SharedString {
        let since = *self.chat.running.entry(id.to_owned()).or_insert_with(now_ms);
        tick(SharedString::from(format!("time:{id}")), self.window, self.cx);
        format_elapsed(now_ms() - since).into()
    }

    fn printed(&mut self, call: &ToolCall, printed: &Printed) -> AnyElement {
        let ui = self.ui;
        let palette = if ui.kind.is_light() { &LIGHT } else { &DARK };
        let (size, wraps) = (ui.code_size, ui.state.settings.code_wrap);
        let row_height = (size * 1.4).round();
        let text = || if wraps { RichText::new(size, row_height) } else { RichText::new(size, row_height).without_wrapping() };
        let has_command = !printed.command.is_empty();
        let command = has_command.then(|| {
            let mut command = text();
            let font = gpui::Font { weight: FontWeight::MEDIUM, ..ui.code_font.clone() };
            command.push(&printed.command, font, rgb(palette.foreground));
            let prompt = div().flex_none().font_weight(FontWeight::BOLD).text_color(rgb(palette.rgb(Color::GREEN))).child("❯");
            let command = div().min_w_0().when(wraps, |place| place.flex_1()).child(Rc::new(command).draw(self.keys.next(), &ui.selection));
            row(8.).items_start().pb(px(3.)).child(prompt).child(command)
        });
        let has_output = !printed.end.text().is_empty();
        let out = has_output.then(|| {
            let mut out = text();
            printed.end.push(ui, 0..printed.end.count(), rgb(palette.foreground), &mut out);
            Rc::new(out).draw(self.keys.next(), &ui.selection)
        });
        let cursor = (!has_output && is_running(call)).then(|| {
            let cursor = div().text_color(ui.first(&["terminalCursor.foreground"], 0xaeafad)).child("▋");
            if ui.reduces_motion {
                return cursor.into_any_element();
            }
            let blink = Animation::new(Duration::from_secs(1)).repeat();
            cursor.with_animation("cursor", blink, |cursor, at| cursor.opacity(if at < 0.5 { 1. } else { 0. })).into_any_element()
        });
        let lines = usize::from(has_command) + if has_output { printed.end.count() } else { 0 };
        let height = body_height(lines) * (row_height / LINE_HEIGHT).max(1.);
        let scroll = self.scroll_of(format!("terminal:{}", call.id), true);
        let content = column(0.).px(px(14.)).py(px(10.)).children(command).children(out).children(cursor);
        let body = div()
            .id("output")
            .w_full()
            .h(px(height))
            .track_scroll(&scroll)
            .font(ui.code_font.clone())
            .text_size(px(size))
            .line_height(px(row_height))
            .text_color(rgb(palette.foreground));
        if wraps {
            return body.overflow_y_scroll().child(content).into_any_element();
        }
        body.overflow_scroll().child(div().flex().min_w_full().child(content.flex_none())).into_any_element()
    }
}
