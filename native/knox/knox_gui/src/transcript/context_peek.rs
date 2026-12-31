// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What was attached to a message, and what tools gave to the model: a line that opens a list.

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use knox_util::js;
use knox_view::state::{AttachedContext, HistoryItem};
use knox_view::task_plan::shows_output;

use super::Drawing;
use super::message::{arrow, opener};
use crate::attached;
use crate::widgets::column;

/// The outputs in a message of the tools, without the plan, which has its own panel.
pub fn results(item: &HistoryItem) -> Vec<AttachedContext> {
    let outputs: Vec<_> = item.tool_calls.iter().flat_map(|call| &call.output_items).collect();
    if outputs.is_empty() {
        let is_shown = !js::trim(&item.content).is_empty();
        return is_shown.then(|| AttachedContext { name: "Tool".into(), content: item.content.clone(), ..Default::default() }).into_iter().collect();
    }
    let shown = outputs.into_iter().filter(|output| shows_output(output)).map(|output| AttachedContext {
        name: output.name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| "Tool".into()),
        content: output.content.clone(),
        description: output.description.clone(),
        ..Default::default()
    });
    shown.collect()
}

impl Drawing<'_, '_> {
    pub(super) fn context(&mut self) -> AnyElement {
        let item = self.item.clone();
        self.peek(&item.context_items)
    }

    pub(super) fn results(&mut self) -> AnyElement {
        let item = self.item.clone();
        let results = self.made.get(0, "results", || results(&item));
        self.peek(&results)
    }

    fn peek(&mut self, items: &[AttachedContext]) -> AnyElement {
        let ui = self.ui;
        let items: Vec<_> = items.iter().filter(|item| !item.hidden).collect();
        let name = format!("peek:{}", self.item.id);
        let is_open = self.chat.is_open(&name).unwrap_or(false);
        let title = ui.text_with("relatedContextItems", &[("count", &items.len())]);
        let head = opener(ui, "context", title.clone(), is_open)
            .gap(px(4.))
            .text_size(px(11.))
            .text_color(ui.accent())
            .on_click(ui.change(move |view, _, _| view.transcript.set_open(name.clone(), !is_open)))
            .child(arrow(ui, is_open))
            .child(div().truncate().child(title));
        let frame = column(4.).py(px(4.)).child(div().flex().child(head));
        if !is_open {
            return frame.into_any_element();
        }
        let list = attached::draw(ui, &items, self.cx);
        let height = self.window.viewport_size().height * 0.5;
        frame.child(div().id("items").max_h(height).overflow_y_scroll().children(list)).into_any_element()
    }
}
