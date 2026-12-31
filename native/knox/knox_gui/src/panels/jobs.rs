// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands, subagents and seats of the Department that work in the background, and what they print.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    div, px, rgb,
};
use knox_types::protocol::jobs::JobAction;
use knox_util::clock::now_ms;
use knox_view::panels::jobs::{JobIcon, JobRow, JobsPanel, action_texts};
use knox_view::state::State;

use super::parts::{self, Follow};
use crate::icons::Icon;
use crate::look::{show, tooltip};
use crate::rich_text::{Keys, selectable};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Scroll, column, focus_ring, label, row, shrinks_first, spinner};

const LOG_HEIGHT: f32 = 128.;

/// The output that is open. It stays at its end while the job prints.
#[derive(Default)]
pub struct Logs {
    /// The job that it is of.
    of: String,
    scroll: Scroll,
    follow: Follow,
    kept: Option<Kept>,
}

/// To find the subagents takes a look through the whole chat.
struct Kept {
    of: Arc<State>,
    /// The texts tell how long something runs.
    second: i64,
    panel: Option<Rc<JobsPanel>>,
}

/// Draws the view again each second, as long as what calls this is drawn.
fn tick(window: &mut Window, cx: &mut App) {
    window.use_keyed_state("jobs-clock", cx, |_, cx| {
        cx.spawn(async move |clock, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if clock.update(cx, |_: &mut Task<()>, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
    });
}

impl Logs {
    fn panel(&mut self, ui: &Ui) -> Option<Rc<JobsPanel>> {
        let state = &ui.state;
        // Subagents are jobs only while they run.
        if state.panels.jobs.is_empty() && ui.busy().running_jobs == 0 {
            return None;
        }
        let now = now_ms();
        let kept = self.kept.take().filter(|kept| Arc::ptr_eq(&kept.of, state) && kept.second == now / 1000);
        let kept = kept.unwrap_or_else(|| Kept { of: state.clone(), second: now / 1000, panel: JobsPanel::new(state, now).map(Rc::new) });
        self.kept.insert(kept).panel.clone()
    }

    pub fn draw(&mut self, ui: &Ui, room: Pixels, keys: &mut Keys, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let panel = self.panel(ui)?;
        if panel.has_clock && panel.is_open {
            tick(window, cx);
        }
        let title = show(ui, &panel.title);
        let (running, failed) = (panel.running.as_ref().map(|text| show(ui, text)), panel.failed.as_ref().map(|text| show(ui, text)));
        let name = [Some(&title), running.as_ref(), failed.as_ref()].into_iter().flatten().map(SharedString::as_ref).collect::<Vec<_>>().join(", ");
        let stats = parts::stats()
            .flex_none()
            .children(running.map(|running| div().text_color(parts::bright(ui)).child(running)))
            .children(failed.map(|failed| div().text_color(parts::removed(ui)).child(failed)));
        let inside = [parts::title(ui, title.clone()).into_any_element(), stats.into_any_element()];
        let head = parts::head(ui, panel.is_open, name, inside, |controller, is_open| controller.set_jobs_open(is_open));
        let clear = panel.can_clear.then(|| job_button(ui, JobAction::Clear, None).map(|button| button.color(ui.muted()).text_size(10.))).flatten();
        let list = panel.is_open.then(|| {
            let rows: Vec<_> = panel.rows.iter().map(|job| self.job(ui, job, keys)).collect();
            parts::body(ui, room).p_0().child(div().id("jobs").role(Role::List).aria_label(title).pb(px(4.)).children(rows))
        });
        Some(parts::panel(ui, "background").child(parts::head_row(head, clear)).children(list).into_any_element())
    }

    fn job(&mut self, ui: &Ui, job: &JobRow, keys: &mut Keys) -> AnyElement {
        let failed = rgb(if ui.kind.is_light() { 0xb91c1c } else { 0xf87171 });
        let icon = |icon: Icon| icon.draw(12., if job.is_failed { failed } else { parts::icon_color(ui) }).into_any_element();
        let icon = match job.icon {
            JobIcon::Spinner => spinner(ui, "runs", 12.),
            JobIcon::Terminal => icon(Icon::Terminal),
            JobIcon::Bot => icon(Icon::Bot),
            JobIcon::Person => icon(Icon::User),
        };
        let toggle = {
            let id = job.id.clone();
            ui.act(move |controller| controller.toggle_job_log(&id))
        };
        let status = job.status.show(ui.language);
        let detail = job.detail.clone();
        let title = focus_ring(&ui.look, row(8.).id("title"))
            .role(Role::Button)
            .aria_label([Some(job.title.as_str()), detail.as_deref(), Some(status.as_str())].into_iter().flatten().collect::<Vec<_>>().join(", "))
            .aria_expanded(job.is_open)
            .tab_index(0)
            .flex_1()
            .border_1()
            .border_color(crate::look::fade(ui.primary(), 0.))
            .text_size(px(parts::HEAD))
            .cursor_pointer()
            .tooltip(tooltip(ui.text("jobsOutputHint")))
            .on_click(toggle)
            .child(label(job.title.clone()))
            .children(detail.map(|detail| shrinks_first(format!("· {detail}")).text_color(ui.muted())));
        let line = row(6.)
            .px(px(8.))
            .py(px(4.))
            .child(div().flex_none().child(icon))
            .child(title)
            .child(div().flex_none().text_size(px(10.)).text_color(if job.is_failed { failed } else { ui.muted() }).child(status))
            .children(job.actions.iter().filter_map(|action| job_button(ui, *action, Some(job))).collect::<Vec<_>>());
        let log = job.is_open.then(|| self.log(ui, job, keys));
        column(0.).id(SharedString::from(job.id.clone())).role(Role::ListItem).aria_label(job.title.clone()).child(line).children(log).into_any_element()
    }

    fn log(&mut self, ui: &Ui, job: &JobRow, keys: &mut Keys) -> impl IntoElement + use<> {
        if self.of != job.id {
            (self.of, self.scroll) = (job.id.clone(), Scroll::default());
            self.follow.restart();
        }
        if self.follow.follows(&self.scroll) {
            self.scroll.scroll_to_bottom();
        }
        let text = if job.log.is_empty() { ui.text("jobsNoOutput").to_string() } else { job.log.clone() };
        parts::text_box(ui, self.scroll.area(ui, "log"))
            .w_auto()
            .mx(px(8.))
            .mb(px(4.))
            .max_h(px(LOG_HEIGHT))
            .on_scroll(self.follow.on_wheel())
            .child(selectable(keys.next(), text, ui.code_font.clone(), 10., 14., ui.muted(), &ui.selection))
    }
}

/// `None`: the action has no button.
fn job_button(ui: &Ui, action: JobAction, job: Option<&JobRow>) -> Option<Button> {
    let (text, hint) = action_texts(action)?;
    let (text, hint) = (ui.text(text), ui.text(hint));
    let name = job.map_or_else(|| hint.clone(), |job| format!("{text} {}", job.title).into());
    let button = Button::new(ui, text.clone());
    let button = match action {
        JobAction::Dismiss => button.color(ui.muted()).icon(Icon::X, 12.),
        JobAction::Kill => button.color(ui.first(&["editorWarning.foreground"], 0xfd7e14)).text_size(10.).label(text),
        _ => button.color(parts::bright(ui)).text_size(parts::HEAD).label(text),
    };
    let id = job.map(|job| job.id.clone());
    Some(button.title(hint).name(name).on_click(ui.act(move |controller| {
        let id = id.clone();
        controller.run(|this| async move { this.run_job(action, id.as_deref()).await });
    })))
}
