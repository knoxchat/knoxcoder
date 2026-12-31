// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A task that another agent does, its last step, and what became of its changes.

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_util::js;
use knox_view::state::ToolCall;
use knox_view::tools::output;
use knox_view::tools::subagents::{MergeStatus, SubagentMerge, parse_merges};
use knox_view::transcript::cap_output;

use super::super::Drawing;
use super::file::is_running;
use crate::widgets::{column, link, row};

struct Task {
    about: String,
    /// The newest line of what it says.
    step: String,
    output: String,
    merges: Vec<SubagentMerge>,
}

impl Task {
    fn new(call: &ToolCall) -> Self {
        let args = &call.parsed_args;
        let text = |name: &str| args.get(name).and_then(|value| value.as_str());
        let several = args.get("explores").and_then(|value| value.as_array()).map(Vec::len).filter(|count| *count > 1);
        let mut about = text("profile").unwrap_or("explore").to_owned();
        about.extend(several.map(|count| format!(" ×{count}")));
        if let Some(prompt) = text("prompt").filter(|prompt| !prompt.is_empty()) {
            let short = js::truncate(prompt, 160);
            about = format!("{about} — {short}{}", if short.len() < prompt.len() { "…" } else { "" });
        }
        let output = call.output_items.first().map_or_else(|| output::text(call), |item| item.content.clone());
        let step = output.lines().rfind(|line| !js::trim(line).is_empty()).map(|line| js::truncate(line, 300).to_owned()).unwrap_or_default();
        Self { about, step, merges: parse_merges(&output), output: cap_output(&output).to_owned() }
    }
}

impl Drawing<'_, '_> {
    pub(super) fn subagent(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let ui = self.ui;
        let task = self.made.get(slot, "subagent", || Task::new(call));
        let passed = ui.first(&["testing.iconPassed"], if ui.kind.is_light() { 0x388a34 } else { 0x73c991 });
        let merge = |(index, merge): (usize, &SubagentMerge)| {
            let files = merge.files.join(", ");
            let (key, color) = match merge.status {
                MergeStatus::Applied => ("subagentMergeApplied", passed),
                MergeStatus::Conflict => ("subagentMergeConflict", ui.error()),
                MergeStatus::NoChanges => ("subagentMergeNone", ui.muted()),
                MergeStatus::Skipped => ("subagentMergeSkipped", ui.muted()),
                MergeStatus::Error => ("subagentMergeError", ui.error()),
            };
            let text = ui.text_with(key, &[("files", &files)]);
            let text = if merge.label.is_empty() { text } else { format!("{} — {text}", merge.label).into() };
            let open = merge.patch_path.clone().map(|path| {
                link(ui, ("patch", index), ui.text("subagentMergeOpenPatch")).flex_none().on_click(ui.act(move |controller| controller.show_file(&path, None)))
            });
            row(8.).flex_wrap().text_size(px(12.)).text_color(color).child(div().min_w_0().child(text)).children(open)
        };
        let merges: Vec<_> = task.merges.iter().enumerate().map(merge).collect();
        let about = self.plain(&task.about, false, 12.5, ui.muted());
        let step = (is_running(call) && !task.step.is_empty()).then(|| {
            let step = SharedString::from(task.step.clone());
            div().id("step").role(Role::Status).aria_label(step.clone()).truncate().text_color(ui.muted()).child(step)
        });
        let output = (!task.output.is_empty()).then(|| {
            let scroll = self.scroll_of(format!("subagent:{}", call.id), is_running(call));
            let text = self.plain(&task.output, true, 11., ui.foreground());
            div().id("subagent-output").w_full().max_h(px(256.)).overflow_y_scroll().track_scroll(&scroll).py(px(4.)).child(text)
        });
        let time = (call.status == knox_types::ToolStatus::Calling).then(|| self.running_for(&call.id));
        let about = row(8.).items_start().text_color(ui.muted()).child(div().flex_1().min_w_0().child(about));
        let about = about.children(time.map(|time| div().flex_none().child(time)));
        column(6.)
            .id("subagent")
            .px(px(6.))
            .text_size(px(12.5))
            .child(about)
            .children(step)
            .children((!merges.is_empty()).then(|| column(4.).children(merges)))
            .children(output)
            .into_any_element()
    }
}
