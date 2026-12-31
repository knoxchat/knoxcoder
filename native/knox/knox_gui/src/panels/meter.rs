// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent does in this turn: the clock, how many steps, the time and the tokens, and all steps in a list.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, InteractiveElement, IntoElement, ListSizingBehavior, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    UniformListScrollHandle, Window, div, px, relative, uniform_list,
};
use knox_types::AgentProfile;
use knox_util::clock::now_ms;
use knox_view::panels::meter::{AutonomousBanner, Meter};
use knox_view::state::State;
use knox_view::state::chat::{Autonomous, AutonomousStatus};
use knox_view::transcript::last_user;

use super::parts::{self, Follow};
use crate::icons::Icon;
use crate::look::{show, tooltip};
use crate::transcript::activity::draw_step;
use crate::ui::Ui;
use crate::widgets::{Said, label, loading, row, scrolls_rows, spacer, spinner};

/// Everything that the meter depends on. The text of a reply grows many times a second and changes nothing here.
#[derive(PartialEq)]
struct Input {
    session: String,
    turn: Option<usize>,
    /// Of the parts of the turn that make steps.
    steps: u64,
    is_live: (bool, bool),
    rounds: u32,
    autonomous: Option<Autonomous>,
    is_open: bool,
    limit: u32,
    profile: AgentProfile,
}

impl Input {
    fn of(state: &State) -> Self {
        let (chat, settings) = (&state.chat, &state.settings);
        let turn = last_user(&chat.history);
        let mut steps = DefaultHasher::new();
        for item in &chat.history[turn.unwrap_or(0)..] {
            let has_thought = item.thinking.as_ref().is_some_and(|thinking| !thinking.is_empty());
            (&item.id, item.content.is_empty(), has_thought, item.thinking_active, item.thinking_end_at, item.prompt_logs.len()).hash(&mut steps);
            for call in &item.tool_calls {
                let output = call.output.as_ref().map(String::len);
                (&call.id, std::mem::discriminant(&call.status), call.arguments.len(), call.parsed_args.len(), output, call.output_items.len())
                    .hash(&mut steps);
            }
        }
        Self {
            session: chat.session_id.clone(),
            turn,
            steps: steps.finish(),
            is_live: (chat.is_streaming, chat.is_gathering_context),
            rounds: chat.tool_loop_steps,
            autonomous: chat.autonomous.clone(),
            is_open: state.panels.activity_open,
            limit: settings.agent_max_steps,
            profile: settings.agent_profile,
        }
    }
}

#[derive(Default)]
pub struct MeterView {
    kept: Option<(Input, Option<Rc<Meter>>)>,
    scroll: UniformListScrollHandle,
    follow: Follow,
}

impl MeterView {
    pub fn draw(&mut self, ui: &Ui, window: &Window) -> Option<AnyElement> {
        let input = Input::of(&ui.state);
        if self.kept.as_ref().is_none_or(|(kept, _)| *kept != input) {
            let begins = |kept: &Input| kept.session != input.session || kept.turn != input.turn || kept.is_open != input.is_open;
            if self.kept.as_ref().is_none_or(|(kept, _)| begins(kept)) {
                self.follow.restart();
            }
            self.kept = Some((input, Meter::new(&ui.state, now_ms()).map(Rc::new)));
        }
        let meter = self.kept.as_ref()?.1.clone()?;
        let progress = meter.progress.map(|progress| parts::limit_bar(ui, meter.used.show(ui.language).into(), progress));
        let steps = meter.is_open.then(|| self.steps(ui, &meter, window));
        let size = ui.size() - 3.;
        let meter = parts::panel(ui, "meter")
            .text_size(px(size))
            .line_height(relative(1.4))
            .children(meter.banner.as_ref().map(|banner| draw_banner(ui, banner)))
            .child(head(ui, &meter))
            .children(progress)
            .children(steps);
        Some(meter.into_any_element())
    }

    fn steps(&self, ui: &Ui, meter: &Rc<Meter>, window: &Window) -> impl IntoElement + use<> {
        let scroll = self.scroll.0.borrow().base_handle.clone();
        if self.follow.follows(&scroll) && meter.loading.is_some() {
            self.scroll.scroll_to_bottom();
        }
        let height = px((ui.size() * 1.5).round());
        let rows = {
            let (ui, meter) = (ui.clone(), meter.clone());
            move |range: std::ops::Range<usize>, _: &mut Window, _: &mut gpui::App| {
                range.filter_map(|index| Some(div().h(height).w_full().overflow_hidden().child(draw_step(&ui, meter.steps.get(index)?)))).collect::<Vec<_>>()
            }
        };
        let list = uniform_list("steps", meter.steps.len(), rows)
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .track_scroll(&self.scroll)
            .max_h(parts::room(window));
        let list = scrolls_rows(ui, "steps-area", list, &self.scroll).on_scroll(self.follow.on_wheel());
        div().id("timeline").role(Role::List).aria_label(ui.text("activityTimeline")).px(px(10.)).py(px(4.)).border_t_1().border_color(ui.border()).child(list)
    }
}

/// Everything about the turn in one row, which wraps.
fn head(ui: &Ui, meter: &Meter) -> AnyElement {
    let is_near = meter.progress.is_some_and(|progress| progress.is_near_limit);
    let used = show(ui, &meter.used);
    let facts: Vec<SharedString> =
        [meter.profile_key.map(|key| ui.text(key)), meter.choice.as_ref().map(|text| show(ui, text)), meter.autonomous.as_ref().map(|text| show(ui, text))]
            .into_iter()
            .flatten()
            .collect();
    let tokens = meter.tokens.as_ref().map(|(text, exact)| (show(ui, text), format!("{exact} — {}", ui.text("activityTokensEstimate"))));
    let elapsed = meter.elapsed.clone().map(SharedString::from);
    let count = meter.count.as_ref().map(|text| show(ui, text));
    let all = [&used].into_iter().chain(&facts).chain(tokens.as_ref().map(|(text, _)| text)).chain(&elapsed).chain(&count);
    let name = format!("{}: {}", ui.text("activityTimeline"), all.map(SharedString::as_ref).collect::<Vec<_>>().join(", "));

    let live = meter.loading.as_ref().map(|live| loading(ui, "live", ui.text(live.label_key), live.pattern, live.started_at));
    let warning = ui.first(&["charts.orange"], 0xfd7e14);
    let meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .flex_1()
        .min_w_0()
        .gap_x(px(8.))
        .text_color(ui.muted())
        .child(div().when(is_near, |used| used.text_color(warning)).child(used))
        .children(facts)
        .children(tokens.map(|(text, hint)| div().id("tokens").tooltip(tooltip(hint)).child(text)))
        .children(elapsed);
    let count = count.map(|count| div().flex_none().text_color(ui.muted()).opacity(0.8).child(count));
    let inside = [live.map(IntoElement::into_any_element), Some(meta.into_any_element()), count.map(IntoElement::into_any_element)].into_iter().flatten();
    if meter.count.is_some() {
        return parts::head(ui, meter.is_open, name, inside, |controller, is_open| controller.set_activity_open(is_open)).into_any_element();
    }
    row(6.).said("head", name).min_h(px(28.)).px(px(10.)).children(inside.collect::<Vec<_>>()).into_any_element()
}

/// The loop of `/autonomous` and its goal.
fn draw_banner(ui: &Ui, banner: &AutonomousBanner) -> impl IntoElement + use<> {
    let color = parts::icon_color(ui);
    let icon = match banner.status {
        AutonomousStatus::Completed => Icon::Check.draw(12., color).into_any_element(),
        AutonomousStatus::Cancelled => Icon::X.draw(12., color).into_any_element(),
        AutonomousStatus::Running | AutonomousStatus::Idle => spinner(ui, "loop", 12.),
    };
    let text = show(ui, &banner.label);
    let hint = banner.goal.clone().map_or_else(|| text.clone(), SharedString::from);
    let is_near = banner.progress.is_some_and(|progress| progress.is_near_limit);
    let line = row(6.)
        .id("autonomous")
        .role(Role::Status)
        .aria_label([Some(text.as_ref()), banner.goal.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(": "))
        .text_color(ui.muted())
        .tooltip(tooltip(hint))
        .child(icon)
        .child(Icon::Bot.draw(12., color))
        .child(label(text.clone()).flex_none().font_weight(gpui::FontWeight::MEDIUM).when(is_near, |label| label.text_color(ui.warning())))
        .children(banner.goal.clone().map(|goal| label(goal).opacity(0.8)))
        .child(spacer());
    let bar = banner.progress.map(|progress| parts::limit_bar(ui, text, progress).mx_0().mt(px(4.)));
    // The turn has a bar too.
    div().id("banner").px(px(10.)).pt(px(6.)).pb(px(4.)).child(line).children(bar)
}
