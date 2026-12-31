// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent did for a question, one line for each step.

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_view::activity::{ActivityKind, ActivityStatus, Step, steps, summary, visible_steps};
use knox_view::state::HistoryItem;

use super::Drawing;
use super::rows::Part;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::widgets::{Button, column, focus_ring, label, row, spinner};

pub fn icon_of(kind: ActivityKind) -> Icon {
    match kind {
        ActivityKind::Thinking => Icon::Sparkles,
        ActivityKind::Read => Icon::FileText,
        ActivityKind::Search => Icon::Search,
        ActivityKind::Edit => Icon::FilePenLine,
        ActivityKind::Test => Icon::TestTube,
        ActivityKind::Shell => Icon::Terminal,
        ActivityKind::Git => Icon::GitBranch,
        ActivityKind::Task => Icon::Bot,
        ActivityKind::Ask => Icon::MessageCircleQuestion,
        ActivityKind::Reply => Icon::MessageSquare,
        ActivityKind::Other => Icon::Wrench,
    }
}

/// The part of the message that a step belongs to.
fn part_of(step: &Step, item: &HistoryItem) -> Part {
    match step.id.split_once(':') {
        Some(("tool", id)) => item.tool_calls.iter().position(|call| call.id == id).map_or(Part::Reply, Part::Tool),
        Some(("reply", _)) => Part::Reply,
        _ => Part::Thoughts,
    }
}

impl Drawing<'_, '_> {
    pub(super) fn activity(&mut self) -> AnyElement {
        let ui = self.ui;
        let all = steps(&ui.state.chat.history, self.index, false);
        let name = format!("activity:{}", self.item.id);
        let is_open = self.chat.is_open(&name).unwrap_or(false);
        let (visible, hidden) = visible_steps(&all, is_open);
        let count = ui.count_text("activityRowCount", all.len());
        let text: SharedString = summary(&all, ui.language).into();
        let set = |is_open: bool| {
            let name = name.clone();
            ui.change(move |view, _, _| view.transcript.set_open(name.clone(), is_open))
        };
        let foreground = ui.foreground();
        let head = focus_ring(&ui.look, row(8.).id("summary"))
            .role(Role::Button)
            .aria_label(format!("{}: {text}, {count}", ui.text("activityTimeline")))
            .aria_expanded(is_open)
            .tab_index(0)
            .tooltip(tooltip(ui.text("activityTimeline")))
            .w_full()
            .justify_between()
            .py(px(2.))
            .border_1()
            .border_color(fade(foreground, 0.))
            .text_color(ui.muted())
            .hover(move |style| style.text_color(foreground))
            .cursor_pointer()
            .on_click(set(!is_open))
            .child(label(text))
            .child(div().flex_none().child(count));
        let earlier = (hidden > 0).then(|| {
            let text = ui.text_with("activityShowEarlier", &[("count", &hidden)]);
            div().flex().child(Button::new(ui, "earlier").label(text).text_size(ui.size() - 2.).on_click(set(true)))
        });
        let lines: Vec<_> = visible.iter().map(|step| self.step(step)).collect();
        column(2.).pt(px(4.)).px(px(2.)).text_size(px(ui.size() - 2.)).child(head).children(earlier).children(lines).into_any_element()
    }

    fn step(&self, step: &Step) -> AnyElement {
        let ui = self.ui;
        let name = ui.text(step.kind.label_key());
        let orange = ui.first(&["charts.orange"], 0xfd7e14);
        let status = match step.status {
            ActivityStatus::Running => spinner(ui, "running", 12.).into_any_element(),
            ActivityStatus::Done => Icon::Check.draw(12., ui.accent()).into_any_element(),
            ActivityStatus::Canceled => Icon::Cancel.draw(12., orange).into_any_element(),
            _ => div().size(px(6.)).rounded_full().bg(ui.muted()).opacity(0.6).into_any_element(),
        };
        let hover = fade(ui.muted(), 0.1);
        let show = {
            let (index, step) = (step.index, step.clone());
            ui.change(move |view, _, _| {
                let chat = &mut view.transcript;
                let row = chat.rows.message(index).and_then(|message| chat.rows.index_of(index, part_of(&step, &message.item)));
                match row {
                    Some(row) => chat.scroll_to_row(row),
                    None => chat.scroll_to_message(index),
                }
            })
        };
        let line = focus_ring(&ui.look, row(6.).id("step"))
            .role(Role::Button)
            .aria_label([name.as_ref(), step.detail.as_deref().unwrap_or_default()].join(" ").trim().to_owned())
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .py(px(1.))
            .border_1()
            .border_color(fade(hover, 0.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(show)
            .child(div().flex_none().size(px(14.)).flex().items_center().justify_center().child(status))
            .child(icon_of(step.kind).draw(12., ui.muted()))
            .child(div().flex_none().child(name))
            .children(step.detail.clone().map(|detail| label(detail).text_color(ui.muted()).font(ui.code_font.clone())));
        let restore = step.checkpoint_id.clone().map(|id| {
            let short: String = id.chars().take(8).collect();
            Button::new(ui, "checkpoint")
                .label(format!("cp {short}"))
                .title(ui.text_with("activityCheckpointRestore", &[("id", &id)]))
                .text_size(ui.size() - 2.)
                .on_click({
                    let controller = ui.controller.clone();
                    move |event, _, _| controller.restore_checkpoint(&id, event.modifiers().shift)
                })
        });
        row(6.).id(SharedString::from(step.id.clone())).child(line).children(restore).into_any_element()
    }
}
