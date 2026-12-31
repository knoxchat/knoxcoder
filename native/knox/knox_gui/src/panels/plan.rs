// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent has before it and behind it: its plan, the hooks that ran, and that the conversation was made shorter.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, div, px, rgb};
use knox_view::panels::{CompactionPanel, HooksPanel, PlanPanel, step_hint};
use knox_view::state::panels::HooksAction;
use knox_view::task_plan::{Step, StepStatus};

use super::parts;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::rich_text::{Keys, RichText, selectable};
use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, Said, label, row, spinner};

pub fn compaction(ui: &Ui, room: Pixels, keys: &mut Keys) -> Option<AnyElement> {
    let panel = CompactionPanel::new(&ui.state)?;
    let (title, method) = (ui.text("compactionAppliedTitle"), ui.text(panel.method_key));
    let name = format!("{title}, {method}");
    let inside = [parts::title(ui, title).into_any_element(), label(method).text_size(px(parts::HEAD)).text_color(ui.muted()).into_any_element()];
    let head = parts::head(ui, panel.is_open, name, inside, |controller, is_open| controller.set_compaction_open(is_open));
    let dismiss = parts::dismiss(ui, "compactionDismiss").on_click(ui.act(|controller| controller.dismiss_compaction()));
    let body = panel.is_open.then(|| {
        let stats = SharedString::from(panel.stats.iter().map(|text| text.show(ui.language)).collect::<Vec<_>>().join(" · "));
        let summary = match panel.summary {
            Some(summary) => {
                let text = selectable(keys.next(), summary, gpui::font(ui.font.clone()), parts::HEAD, 16., ui.muted(), &ui.selection);
                parts::text_box(ui).mt(px(6.)).child(text).into_any_element()
            }
            None => {
                let none = ui.text("compactionNoSummary");
                div().said("none", none.clone()).text_size(px(parts::HEAD)).text_color(ui.muted()).child(none).into_any_element()
            }
        };
        let stats = div().said("stats", stats.clone()).text_size(px(parts::HEAD)).text_color(ui.muted()).child(stats);
        parts::body(ui, room).child(stats).child(summary)
    });
    Some(parts::panel(ui, "compaction").child(parts::head_row(head, [dismiss])).children(body).into_any_element())
}

/// The configured hooks and their log (K-023).
pub fn hooks(ui: &Ui, room: Pixels, keys: &mut Keys) -> Option<AnyElement> {
    let panel = HooksPanel::new(&ui.state)?;
    let title = SharedString::from(panel.title.show(ui.language));
    let count = panel.lines.len();
    let inside = [
        Icon::ListChecks.draw(12., parts::icon_color(ui)).into_any_element(),
        parts::title(ui, title.clone()).into_any_element(),
        parts::stats().flex_none().text_color(ui.muted()).child(count.to_string()).into_any_element(),
    ];
    let head = parts::head(ui, panel.is_open, format!("{title}, {count}"), inside, |controller, is_open| controller.set_hooks_open(is_open));
    let run = |action: HooksAction| ui.act(move |controller| _ = controller.run(|this| async move { this.run_hooks(action).await }));
    let buttons = panel.is_open.then(|| {
        [parts::action(ui, "clear", "hooksClearLog").on_click(run(HooksAction::Clear)), parts::action(ui, "test", "hooksTest").on_click(run(HooksAction::Test))]
    });
    let body = panel.is_open.then(|| {
        let font = ui.code_font.clone();
        let mut log = RichText::new(parts::HEAD, 16.);
        for (index, line) in panel.lines.iter().enumerate() {
            let end = if index + 1 < count { "\n" } else { "" };
            log.push(&format!("{}{end}", line.text), font.clone(), if line.is_bad { ui.error() } else { ui.muted() });
        }
        if log.is_empty() {
            log.push(&ui.text("hooksEmptyLog"), font, ui.muted());
        }
        parts::body(ui, room).child(parts::text_box(ui).child(Rc::new(log).draw(keys.next(), &ui.selection)))
    });
    Some(parts::panel(ui, "hooks").child(parts::head_row(head, buttons.into_iter().flatten())).children(body).into_any_element())
}

pub fn plan(ui: &Ui, room: Pixels) -> Option<AnyElement> {
    let panel = PlanPanel::new(&ui.state)?;
    let title = ui.text("taskPlanTitle");
    let summary = SharedString::from(panel.summary.show(ui.language));
    let current = panel.current.and_then(|current| panel.steps.get(current)).map(|step| SharedString::from(step.title.clone()));
    let name = [Some(&title), Some(&summary), current.as_ref()].into_iter().flatten().map(SharedString::as_ref).collect::<Vec<_>>().join(", ");
    let icon = if panel.is_updating { spinner(ui, "updating", 12.) } else { Icon::ListChecks.draw(12., parts::icon_color(ui)).into_any_element() };
    let color = if panel.steps.is_empty() { ui.muted() } else { parts::bright(ui) };
    let stats = parts::stats()
        .flex_1()
        .child(div().flex_none().text_color(color).child(summary.clone()))
        .children(current.map(|current| label(current).flex_1().text_color(ui.muted())));
    let inside = [icon, parts::title(ui, title.clone()).flex_none().into_any_element(), stats.into_any_element()];
    let head = parts::head(ui, panel.is_open, name, inside, |controller, is_open| controller.set_plan_open(is_open));
    let dismiss = parts::dismiss(ui, "taskPlanDismiss").on_click(ui.act(|controller| controller.dismiss_plan()));
    let bar = parts::bar(ui, format!("{title} {summary}").into(), panel.progress as f32 / 100., false).mb(px(2.));
    let body = panel.is_open.then(|| {
        let execute = panel.can_execute.then(|| {
            let button = Button::new(ui, "execute").kind(ButtonKind::Filled).text_size(parts::HEAD).label(ui.text("executePlan"));
            button.on_click(ui.act(|controller| controller.execute_plan()))
        });
        let title = SharedString::from(panel.title.clone());
        let head = row(8.)
            .flex_wrap()
            .px(px(4.))
            .pb(px(4.))
            .text_size(px(parts::HEAD))
            .child(label(title.clone()).said("title", title).flex_1().min_w(px(80.)).font_weight(gpui::FontWeight::MEDIUM))
            .children(panel.remaining.as_ref().map(|remaining| div().flex_none().text_color(ui.muted()).child(remaining.show(ui.language))))
            .children(execute);
        let empty = panel.steps.is_empty().then(|| div().px(px(4.)).text_color(ui.muted()).child(ui.text("taskPlanEmpty")));
        let steps: Vec<_> = panel.steps.iter().enumerate().map(|(index, step)| draw_step(ui, index, step)).collect();
        parts::body(ui, room).child(head).children(empty).child(div().id("steps").role(Role::List).aria_label(ui.text("taskPlanTitle")).children(steps))
    });
    Some(parts::panel(ui, "plan").child(parts::head_row(head, [dismiss])).child(bar).children(body).into_any_element())
}

fn draw_step(ui: &Ui, index: usize, step: &Step) -> AnyElement {
    let hint = step_hint(step, ui.language);
    let title = format!("{}. {}", index + 1, step.title);
    let bright = parts::bright(ui);
    let (icon, color) = match step.status {
        StepStatus::Done => (Icon::CheckSquare, bright),
        StepStatus::InProgress => (Icon::Square, bright),
        StepStatus::Skipped => (Icon::Minus, ui.muted()),
        StepStatus::Pending => (Icon::Square, if ui.kind.is_light() { ui.muted() } else { rgb(0x8a8a94) }),
    };
    let is_current = step.status == StepStatus::InProgress;
    let is_over = matches!(step.status, StepStatus::Done | StepStatus::Skipped);
    row(6.)
        .id(("step", index))
        .role(Role::ListItem)
        .aria_label(format!("{title} ({hint})"))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .text_size(px(parts::HEAD))
        .line_height(px(16.))
        .when(is_current, |row| row.bg(fade(ui.primary(), 0.1)).text_color(bright))
        .when(is_over, |row| row.text_color(ui.muted()))
        .tooltip(tooltip(hint))
        .child(icon.draw(13., color))
        .child(label(title).flex_1().when(step.status == StepStatus::Skipped, |title| title.line_through()))
        .into_any_element()
}
