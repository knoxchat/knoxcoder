// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panels above the composer: the meter of the turn, changed files, what waits for the user, the plan, memories and jobs.

mod changes;
mod jobs;
mod memories;
mod meter;
mod parts;
mod plan;
#[cfg(test)]
mod tests;

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px};

use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;

/// The texts of the panels come after those of the transcript, and before those of the composer.
const ROW: usize = usize::MAX / 2 - 1;

#[derive(Default)]
pub struct Panels {
    meter: meter::MeterView,
    files: changes::Files,
    jobs: jobs::Logs,
}

impl Panels {
    /// The steps, tokens and time of the turn, and the autonomous loop.
    pub fn draw_meter(&mut self, ui: &Ui, window: &mut Window, _: &mut Context<KnoxView>) -> Option<AnyElement> {
        self.meter.draw(ui, window)
    }

    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let mut keys = Keys::of_row(ROW);
        let room = parts::room(window);
        let panels = [
            self.files.draw(ui, room, window, cx),
            plan::compaction(ui, room, &mut keys),
            changes::worktree(ui),
            changes::review(ui, room, &mut keys, cx),
            plan::hooks(ui, room, &mut keys),
            plan::plan(ui, room),
            memories::draw(ui, room),
            self.jobs.draw(ui, room, &mut keys, window, cx),
        ];
        let mut panels = panels.into_iter().flatten().peekable();
        panels.peek()?;
        let panels: Vec<_> = panels.collect();
        Some(
            div()
                .id("panels")
                .min_h_0()
                .overflow_y_scroll()
                .role(Role::Region)
                .aria_label(ui.text("attachedPanelsLabel"))
                .w_full()
                .text_size(px(parts::TEXT))
                .children(panels)
                .into_any_element(),
        )
    }
}
