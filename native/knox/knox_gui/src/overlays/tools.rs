// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tools by group, and which of them run without a question.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Bounds, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Rgba, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, px, rgb,
};
use indexmap::IndexMap;
use knox_types::{Tool, ToolStatus};
use knox_view::state::tools::ToolPreset;
use knox_view::state::{State, ToolCall};
use knox_view::tools::names::is_ask_user;
use knox_view::tools::permission::{PermissionBadge, is_same_tool, permission_badge};
use knox_view::tools::status::categorized_title;
use knox_view::transcript::current_tool_call;

use super::parts::{heading, hover_fill};
use crate::composer::bars;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, Said, Scroll, column, focus_ring, label, row, switch};

/// The call that waits for the user, whose tool is marked in the list.
fn waiting(state: &State) -> Option<&ToolCall> {
    current_tool_call(&state.chat.history).filter(|call| call.status == ToolStatus::Generated && !is_ask_user(&call.name))
}

#[derive(Default)]
pub struct ToolsView {
    /// Of the box that the list is in.
    pub scroll: Scroll,
    /// The call that the list has scrolled to.
    revealed: Rc<RefCell<Option<String>>>,
}

impl ToolsView {
    pub fn draw(&self, ui: &Ui, policy: AnyElement) -> Div {
        let preset = |id: &'static str, preset: ToolPreset, text: &str, hint: &str| {
            let button = Button::new(ui, id).kind(ButtonKind::Outlined).text_size(11.).label(ui.text(text)).title(ui.text(hint)).name(ui.text(text));
            button.on_click(ui.act(move |controller| controller.apply_tool_preset(preset)))
        };
        let presets = row(6.).flex_wrap().px(px(4.)).child(preset("safe", ToolPreset::Safe, "askOnWrite", "askOnWriteHint")).child(preset(
            "yolo",
            ToolPreset::Yolo,
            "yoloPreset",
            "yoloPresetHint",
        ));
        let mut groups: IndexMap<&str, Vec<&Tool>> = IndexMap::new();
        let mut counts: IndexMap<&str, usize> = IndexMap::new();
        for tool in &ui.state.tools.tools {
            groups.entry(&tool.group).or_default().push(tool);
            *counts.entry(tool.name()).or_default() += 1;
        }
        let waiting = waiting(&ui.state);
        let groups: Vec<_> = groups.iter().map(|(name, tools)| self.group(ui, name, tools, &counts, waiting)).collect();
        column(8.).child(presets).child(policy).children(groups)
    }

    fn group(&self, ui: &Ui, name: &str, tools: &[&Tool], counts: &IndexMap<&str, usize>, waiting: Option<&ToolCall>) -> impl IntoElement + use<> {
        let is_on = !ui.state.tools.excluded_groups.iter().any(|group| group == name);
        let toggle = {
            let name = name.to_owned();
            ui.act(move |controller| controller.toggle_tool_group(&name))
        };
        let dot = div().flex_none().size(px(8.)).rounded_full().bg(if is_on { ui.primary() } else { ui.error() });
        let count = div().flex_none().text_size(px(10.)).text_color(ui.muted()).child(tools.len().to_string());
        let title = heading("title", name.to_owned(), 3).text_size(px(13.)).min_w_0().truncate();
        let head = row(8.)
            .px(px(12.))
            .py(px(4.))
            .bg(ui.color("sideBar.background"))
            .child(dot)
            .child(title)
            .child(count)
            .child(crate::widgets::spacer())
            .child(switch(ui, "offered", name.to_owned(), is_on, 12.).on_click(toggle));
        let rows: Vec<_> = tools
            .iter()
            .enumerate()
            .map(|(index, tool)| {
                let call = waiting.filter(|call| is_same_tool(&call.name, tool.name(), &ui.state.tools.tools));
                self.tool(ui, index, tool, counts.get(tool.name()).is_some_and(|count| *count > 1), is_on, call)
            })
            .collect();
        let veil = (!is_on).then(|| {
            let text = ui.text("groupDisabled");
            let text =
                div().said("off", text.clone()).px(px(12.)).py(px(4.)).rounded(px(4.)).border_1().border_color(ui.error()).text_color(ui.error()).child(text);
            div().absolute().inset_0().flex().items_center().justify_center().text_size(px(12.)).child(text.bg(ui.color("sideBar.background")))
        });
        column(0.)
            .id(SharedString::from(format!("group:{name}")))
            .role(Role::Group)
            .aria_label(name.to_owned())
            .border_1()
            .border_color(ui.border())
            .rounded(px(8.))
            .overflow_hidden()
            .child(head)
            .child(column(0.).relative().px(px(8.)).py(px(4.)).child(column(0.).when(!is_on, |rows| rows.opacity(0.5)).children(rows)).children(veil))
    }

    /// A click gives it the next setting, unless a call of it waits.
    fn tool(&self, ui: &Ui, index: usize, tool: &Tool, is_double: bool, is_on: bool, call: Option<&ToolCall>) -> impl IntoElement + use<> {
        let tools = &ui.state.tools;
        let badge = if is_on { permission_badge(tool.name(), &tools.settings, &tools.session_allowlist, &tools.tools) } else { PermissionBadge::Disabled };
        let title = categorized_title(tool.name(), Some(tool));
        let setting = ui.text(badge.text_key());
        let warning = is_double.then(|| {
            let hint = format!("{} {} {}", ui.text("duplicateToolName"), tool.name(), ui.text("duplicateToolWarning"));
            div().flex_none().said("double", hint.clone()).tooltip(tooltip(hint)).child(Icon::Info.draw(12., ui.warning()))
        });
        let name = format!("{title}, {setting}");
        let id_hint = format!("({})", ui.text("toolId"));
        let left = row(4.)
            .flex_1()
            .children(warning)
            .child(label(title).font_weight(FontWeight::MEDIUM))
            .child(div().id("id").flex_none().text_size(px(9.)).text_color(ui.muted()).tooltip(tooltip(tool.name().to_owned())).child(id_hint));
        let main = row(8.).id("tool").child(left).child(draw_badge(ui, badge, setting));
        let hover = hover_fill(ui);
        let main = if is_on && call.is_none() {
            let tool = tool.name().to_owned();
            focus_ring(ui, main)
                .role(Role::Button)
                .aria_label(name)
                .tab_index(0)
                .px(px(4.))
                .py(px(3.))
                .border_1()
                .border_color(fade(hover, 0.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(ui.act(move |controller| controller.cycle_tool_permission(&tool)))
                .into_any_element()
        } else {
            main.role(Role::Label).aria_label(name).px(px(4.)).py(px(3.)).into_any_element()
        };
        let row = column(4.).id(("row", index)).relative().text_size(px(11.)).child(main);
        let Some(call) = call else { return row };
        let answers = is_on.then(|| bars::permission(ui)).flatten();
        row.my(px(2.)).p(px(4.)).border_1().border_color(ui.primary()).rounded(px(6.)).child(self.reveal(ui, &call.id)).children(answers)
    }

    /// Scrolls to the box that it is a child of, once for each call.
    fn reveal(&self, ui: &Ui, call: &str) -> impl IntoElement + use<> {
        let (call, revealed, scroll, view) = (call.to_owned(), self.revealed.clone(), self.scroll.clone(), ui.view.clone());
        let reveal = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App| {
            if revealed.borrow().as_ref() == Some(&call) {
                return;
            }
            *revealed.borrow_mut() = Some(call);
            let shown = scroll.bounds();
            let by = if bounds.bottom() > shown.bottom() { bounds.bottom() - shown.bottom() } else { (bounds.top() - shown.top()).min(px(0.)) };
            scroll.set_offset(scroll.offset() - point(px(0.), by));
            // An error means that the view has closed.
            window.defer(cx, move |_, cx| _ = view.update(cx, |_, cx| cx.notify()));
        };
        canvas(reveal, |_, (), _, _| ()).absolute().inset_0()
    }
}

fn draw_badge(ui: &Ui, badge: PermissionBadge, text: SharedString) -> impl IntoElement + use<> {
    let (color, line, fill): (Rgba, f32, f32) = match badge {
        PermissionBadge::RequiresApproval => (rgb(if ui.kind.is_light() { 0xb45309 } else { 0xfd7e14 }), 0.3, 0.15),
        PermissionBadge::SessionAlways => (ui.accent(), 0.55, 0.22),
        PermissionBadge::AutoApprove => (ui.accent(), 0.3, 0.15),
        PermissionBadge::Disabled => (ui.muted(), 0.3, 0.),
    };
    let hint = (badge == PermissionBadge::SessionAlways).then(|| ui.text("toolAlwaysThisSessionHint"));
    div()
        .id("badge")
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(ui.contrast_border().unwrap_or(fade(color, line)))
        .bg(fade(color, fill))
        .text_color(color)
        .text_size(px(9.))
        .font_weight(FontWeight::MEDIUM)
        .when_some(hint, |badge, hint| badge.tooltip(tooltip(hint)))
        .child(text)
}
