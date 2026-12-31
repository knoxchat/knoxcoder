// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The row above the text: a new chat, the button that hides the composer, and the mode with its menu. And what is left while the composer
//! is hidden.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Rgba, Role, StatefulInteractiveElement, Styled, div, px, rgb};
use knox_types::PermissionMode;
use knox_util::js;
use knox_view::chrome::{permission_mode_hint_key, permission_mode_key, running_jobs, turn_is_active};
use knox_view::org::board::BoardStatus;
use knox_view::state::ChatMode;
use knox_view::state::panels::{ReviewAction, WorktreeAction};

use super::input_bar::NARROW;
use super::palette::Palette;
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, Choice, MenuItem, menu, row, spacer};

/// Marks that something is written while the composer is hidden, and the buttons that hide and show it.
const GREEN: u32 = 0x20c997;

/// `scroll`: the buttons that go through the transcript.
pub fn draw(ui: &Ui, palette: &Palette, width: f32, scroll: Option<AnyElement>) -> AnyElement {
    let new_chat = (width >= NARROW).then(|| {
        Button::new(ui, "new-chat")
            .color(palette.icon)
            .icon(Icon::SquarePlus, 14.)
            .title(ui.text("newChat"))
            .on_click(ui.act(|controller| _ = controller.run(|this| async move { this.new_session(true, true).await })))
    });
    let hide = Button::new(ui, "hide-composer")
        .color(palette.fold)
        .icon(Icon::ListChevronsDownUp, 14.)
        .title(ui.text("hideInput"))
        .expanded(true)
        .on_click(ui.change(|view, window, cx| view.fold_composer(true, window, cx)));
    row(2.)
        .flex_none()
        .w_full()
        .pt(px(4.))
        .pb(px(2.))
        .pr(px(6.))
        .children(new_chat)
        .child(spacer())
        .child(row(2.).flex_none().child(hide).children(scroll))
        .child(spacer())
        .child(mode(ui))
        .into_any_element()
}

/// Of the button that shows the mode: chosen, not chosen, and when the agent cannot work.
fn mode_colors(look: &Look) -> [Rgba; 3] {
    if look.kind.is_light() { [0x0f7a76, 0x6b6e7c, 0xc2570a].map(rgb) } else { [0x159994, 0x636674, 0xfd7e14].map(rgb) }
}

fn mode(ui: &Ui) -> AnyElement {
    let state = &ui.state;
    let is_edit = state.chat.mode == ChatMode::Edit;
    let running = running_jobs(state);
    let [active, inactive, warning] = mode_colors(ui);
    let supports_tools = state.models.tools_supported;
    let cannot_work = !supports_tools || (!is_edit && state.models.choices().is_empty());
    let color = if cannot_work { warning } else { if is_edit { inactive } else { active } };
    let hint = match (supports_tools, state.settings.jev_enabled) {
        (false, _) => "agentModeNotSupported",
        (true, true) => "permissionModeTriggerHint",
        (true, false) => "permissionModeTriggerHintNoJev",
    };
    let mode = state.chat.permission_mode;
    let title = format!("{} ({}, Shift+Tab)", ui.text(hint), ui.text(permission_mode_hint_key(mode)));
    let size = (ui.size() * 0.9).round();
    let name = ui.text(permission_mode_key(mode));
    let trigger = Button::new(ui, "mode")
        .color(color)
        .label(name.clone())
        .name(name)
        .title(title)
        .text_size(size)
        .selected(!is_edit)
        .disabled(state.chat.is_streaming)
        .when(running > 0, |button| button.end(div().text_size(px(size * 0.7)).child(running.to_string())))
        .end(Icon::ChevronDown.draw(10., fade(color, 0.8)));
    let list = ui.clone();
    let controller = ui.controller.clone();
    let agent = menu(ui, "agent-menu", trigger, move || items(&list, running)).above().at_end().min_width(192.).starts_on_choice().on_open(move |_, _| {
        if controller.store.read(|state| state.org.board.is_none() && !state.org.is_loading) {
            controller.run(|this| async move { this.load_org_board().await });
        }
    });
    let edit = is_edit.then(|| {
        let text = ui.text("edit");
        div()
            .id("edit-mode")
            .role(Role::Label)
            .aria_label(text.clone())
            .flex_none()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .bg(fade(rgb(0x6e6e77), 0.2))
            .text_size(px(size))
            .text_color(active)
            .child(text)
    });
    row(2.).flex_none().child(agent).children(edit).into_any_element()
}

fn items(ui: &Ui, running: usize) -> Vec<MenuItem> {
    let state = &ui.state;
    let is_streaming = state.chat.is_streaming;
    let (on, auto) = if ui.kind.is_light() { (rgb(0x0f766e), rgb(0xb45309)) } else { (rgb(0x1fb5ae), rgb(0xf0a04b)) };
    let toggle = |key: &str, hint: &str, is_on: bool, is_disabled: bool| (ui.text(key), ui.text(hint), is_on, is_disabled);
    let choice = |(name, hint, is_on, is_disabled): (gpui::SharedString, gpui::SharedString, bool, bool), run: Box<dyn Fn()>| {
        let choice = Choice::new(name, move |_, _| run()).toggle(is_on).tooltip(hint).disabled(is_disabled);
        if is_on { choice.color(on) } else { choice }
    };
    let mut items = vec![MenuItem::Header(ui.text("permissionModeGroup"))];
    for mode in [PermissionMode::AcceptEdits, PermissionMode::FullAuto] {
        let controller = ui.controller.clone();
        let is_current = state.chat.permission_mode == mode;
        let mut choice = Choice::new(ui.text(permission_mode_key(mode)), move |_, _| controller.set_permission_mode(mode))
            .checked(is_current)
            .tooltip(format!("{} (Shift+Tab)", ui.text(permission_mode_hint_key(mode))))
            .disabled(is_streaming);
        if is_current {
            choice = choice.color(if mode == PermissionMode::FullAuto { auto } else { on });
        }
        items.push(choice.into());
    }
    let controller = ui.controller.clone();
    let plans = state.chat.plan_mode;
    items.push(choice(toggle("planMode", "planModeHint", plans, is_streaming), Box::new(move || controller.set_plan_mode(!plans))).into());
    items.push(MenuItem::Separator);
    let controller = ui.controller.clone();
    let reviews = state.panels.review.enabled;
    let hint = if reviews { "reviewLeaveHint" } else { "reviewEnterHint" };
    items.push(
        choice(
            toggle("reviewChip", hint, reviews, is_streaming || state.panels.review.busy),
            Box::new(move || {
                let action = if reviews { ReviewAction::Disable } else { ReviewAction::Enable };
                controller.run(|this| async move { this.run_review(action, None).await });
            }),
        )
        .into(),
    );
    let controller = ui.controller.clone();
    let worktree = state.panels.worktree.state.enabled;
    let hint = if worktree { "worktreeLeaveHint" } else { "worktreeEnterHint" };
    items.push(
        choice(
            toggle("worktreeChip", hint, worktree, is_streaming || state.panels.worktree.busy),
            Box::new(move || {
                let action = if worktree { WorktreeAction::Discard } else { WorktreeAction::Enter };
                controller.run(|this| async move { this.run_worktree(action).await });
            }),
        )
        .into(),
    );
    let controller = ui.controller.clone();
    let shows_jobs = state.panels.jobs_open;
    let name = if running > 0 { ui.text_with("jobsChipCount", &[("count", &running)]) } else { ui.text("jobsChip") };
    let mut jobs = Choice::new(name, move |_, _| controller.set_jobs_open(!shows_jobs)).toggle(shows_jobs).tooltip(ui.text(if shows_jobs {
        "jobsChipHintOpen"
    } else {
        "jobsChipHint"
    }));
    if running > 0 {
        jobs = jobs.color(on);
    }
    items.push(jobs.into());
    if state.org.board.as_ref().is_some_and(|board| board.status != BoardStatus::Off) {
        let controller = ui.controller.clone();
        items.push(
            choice(
                toggle("orgDepartmentMode", "orgDepartmentModeHint", state.org.department_mode, is_streaming),
                Box::new(move || controller.toggle_department_mode()),
            )
            .into(),
        );
    }
    let controller = ui.controller.clone();
    let has_task = !js::trim(&state.composer.doc.to_text()).is_empty();
    items.push(
        Choice::new(ui.text("runInBackground"), move |_, _| _ = controller.run(|this| async move { this.start_background_job().await }))
            .tooltip(ui.text("runInBackgroundHint"))
            .disabled(is_streaming || !has_task)
            .into(),
    );
    items
}

/// A round button of the row that stays while the composer is hidden.
pub fn round_button(ui: &Ui, id: &'static str, icon: Icon, title: impl Into<gpui::SharedString>) -> gpui::Stateful<gpui::Div> {
    let title = title.into();
    let color = if ui.kind.is_light() { rgb(0x0f766e) } else { rgb(GREEN) };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(title.clone())
        .tab_index(0)
        .relative()
        .flex_none()
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(ui.contrast_border().unwrap_or(fade(ui.primary(), 0.55)))
        .bg(ui.color("sideBar.background"))
        .cursor_pointer()
        .hover(|style| style.border_color(rgb(GREEN)))
        .focus_visible(|style| style.border_color(rgb(GREEN)))
        .tooltip(tooltip(title))
        .child(icon.draw(12., color))
}

/// What is left of the composer while it is hidden.
pub fn dock(ui: &Ui, scroll: Option<AnyElement>) -> AnyElement {
    let has_draft = !ui.state.composer.doc.is_empty() || !ui.state.composer.images.is_empty();
    let title = if has_draft { format!("{} · {}", ui.text("showInput"), ui.text("draftKept")).into() } else { ui.text("showInput") };
    let badge = div().absolute().top(px(-3.)).right(px(-3.)).size(px(8.)).rounded_full().border_2().border_color(ui.color("sideBar.background")).bg(rgb(GREEN));
    let show = round_button(ui, "show-composer", Icon::ListChevronsUpDown, title)
        .aria_expanded(false)
        .on_click(ui.change(|view, window, cx| view.fold_composer(false, window, cx)))
        .when(has_draft, |button| button.child(badge));
    let orange = rgb(0xfd7e14);
    let cancel = turn_is_active(&ui.state).then(|| {
        let title = ui.text("cancelGeneration");
        div()
            .id("dock-cancel")
            .role(Role::Button)
            .aria_label(title.clone())
            .tab_index(0)
            .flex_none()
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(orange)
            .bg(orange)
            .cursor_pointer()
            .hover(|style| style.opacity(0.85))
            .focus_visible(|style| style.border_color(rgb(0xffffff)))
            .tooltip(tooltip(title))
            .on_click(ui.act(|controller| controller.cancel()))
            .child(Icon::Cancel.draw(12., rgb(0x1e1e1e)))
    });
    row(8.)
        .id("dock")
        .w_full()
        .px(px(8.))
        .py(px(2.))
        .children(cancel)
        .child(spacer())
        .child(row(6.).flex_none().children(scroll).child(show))
        .into_any_element()
}
