// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's settings: a part of them above the composer, all of them on a page of their own.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_types::AgentProfile;
use knox_util::i18n::Language;
use knox_view::controller::Controller;
use knox_view::settings::PROFILES;
use knox_view::state::State;
use knox_view::state::settings::{JevModel, SettingsState, SettingsTab};
use serde_json::{Map, Value, json};

use super::parts::{Width, heading, hover_fill};
use super::{Overlays, prompts, rules};
use crate::department::Department;
use crate::icons::Icon;
use crate::look::fade;
use crate::pages::Pages;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Said, column, focus_ring, label, number_field, row, select, switch};

/// In a view that is narrower, the tabs are above the page and not beside it.
const WIDE: f32 = 600.;

#[derive(Default)]
pub struct SettingsView {
    width: Width,
}

/// Changes a setting here at once, and in the configuration.
fn change(controller: &Arc<Controller>, key: &str, value: Value, change: impl FnOnce(&mut State)) {
    controller.store.update(change);
    controller.update_shared_config(Map::from_iter([(key.to_owned(), value)]));
}

/// A setting with its name at the left, and below it when there is no room.
fn setting(ui: &Ui, name: &str, hint: Option<&str>, control: impl IntoElement) -> Div {
    let name = ui.text(name);
    let hint = hint.map(|hint| {
        let hint = ui.text(hint);
        div().said("hint", hint.clone()).text_size(px(12.)).text_color(ui.muted()).child(hint)
    });
    row(8.)
        .flex_wrap()
        .when(hint.is_some(), Styled::items_start)
        .child(column(2.).id(name.clone()).flex_1().min_w(px(if hint.is_some() { 150. } else { 100. })).child(div().child(name)).children(hint))
        .child(div().flex_none().max_w_full().child(control))
}

fn toggle(ui: &Ui, name: &'static str, hint: Option<&str>, is_on: bool, set: fn(&Arc<Controller>, bool)) -> Div {
    let switch = switch(ui, name, ui.text(name), is_on, 16.).on_click(ui.act(move |controller| set(controller, !is_on)));
    setting(ui, name, hint, switch)
}

/// A whole number that has the same name in the configuration.
fn number(ui: &Ui, name: &'static str, hint: Option<&str>, value: f64, range: (f64, f64), set: fn(&mut SettingsState, f64)) -> Div {
    let controller = ui.controller.clone();
    let field = number_field(ui, name, ui.text(name), value, range, move |value, _, _| {
        let value = value.round();
        change(&controller, name, json!(value as u64), |state| set(&mut state.settings, value));
    });
    setting(ui, name, hint, field)
}

fn card(ui: &Ui, title: &str, is_compact: bool) -> Div {
    let card = column(if is_compact { 12. } else { 24. }).w_full().border_1().border_color(ui.border()).rounded(px(6.));
    let card = if is_compact { card.px(px(12.)).py(px(16.)) } else { card.p(px(24.)) };
    card.child(heading(SharedString::from(title.to_owned()), ui.text(title), 3).text_size(px(13.)).text_color(ui.accent()))
}

fn profile_key(profile: AgentProfile) -> &'static str {
    match profile {
        AgentProfile::Default => "agentProfileDefault",
        AgentProfile::Rust => "agentProfileRust",
        AgentProfile::Systems => "agentProfileSystems",
        AgentProfile::Auto => "agentProfileAuto",
    }
}

/// The language, how things look, and how the agent works.
pub fn draw_general(ui: &Ui, is_compact: bool) -> Div {
    let settings = &ui.state.settings;
    let languages = vec![(Language::English, ui.text("english")), (Language::Chinese, ui.text("chinese"))];
    let language = select(ui, "language", ui.text("language"), languages, &ui.state.language, {
        let controller = ui.controller.clone();
        move |language, _, _| controller.set_language(language)
    });
    let appearance = card(ui, "appearanceSettings", is_compact)
        .child(setting(ui, "language", None, language))
        .child(number(ui, "fontSize", None, settings.font_size, (7., 50.), |settings, size| settings.font_size = size))
        .child(toggle(ui, "showSessionTabs", None, settings.show_session_tabs, |controller, is_on| {
            change(controller, "showSessionTabs", json!(is_on), |state| {
                state.sessions.tabs = state.sessions.pruned_tabs(&state.chat.session_id);
                state.settings.show_session_tabs = is_on;
            });
        }))
        .child(toggle(ui, "codeBlockAutoWrap", None, settings.code_wrap, |controller, is_on| {
            change(controller, "codeWrap", json!(is_on), |state| state.settings.code_wrap = is_on);
        }))
        .child(toggle(ui, "showChatScrollbar", None, settings.show_chat_scrollbar, |controller, is_on| {
            change(controller, "showChatScrollbar", json!(is_on), |state| state.settings.show_chat_scrollbar = is_on);
        }))
        .child(toggle(ui, "autoNameSessionTitles", None, settings.auto_name_sessions, |controller, is_on| {
            change(controller, "disableSessionTitles", json!(!is_on), |state| state.settings.auto_name_sessions = is_on);
        }))
        .child(toggle(ui, "markdownFormatting", None, settings.render_markdown, |controller, is_on| {
            change(controller, "displayRawMarkdown", json!(!is_on), |state| state.settings.render_markdown = is_on);
        }));

    let profiles = PROFILES.map(|profile| (profile, ui.text(profile_key(profile)))).to_vec();
    let profile = select(ui, "agentProfile", ui.text("agentProfile"), profiles, &settings.agent_profile, {
        let controller = ui.controller.clone();
        move |profile, _, _| controller.set_agent_profile(profile)
    });
    let model = settings.jev_enabled.then(|| {
        let models = JevModel::ALL.map(|model| (model, ui.text(model.label_key()))).to_vec();
        let model = select(ui, "jevModel", ui.text("jevModel"), models, &settings.jev_model, {
            let controller = ui.controller.clone();
            move |model: JevModel, _, _| change(&controller, "jevModel", json!(model.id()), |state| state.settings.jev_model = model)
        });
        setting(ui, "jevModel", Some("jevModelHint"), model)
    });
    let policy = ui.text("agentPolicyHint");
    let (steps, loops, files) = (settings.agent_max_steps, settings.agent_doom_loop_threshold, settings.agent_view_subdirectory_max_files);
    let agent = card(ui, "agentSettings", is_compact)
        .child(setting(ui, "agentProfile", Some("agentProfileHint"), profile))
        .child(number(ui, "agentMaxSteps", Some("agentMaxStepsHint"), f64::from(steps), (0., 1000.), |settings, count| {
            settings.agent_max_steps = count as u32;
        }))
        .child(number(ui, "agentDoomLoopThreshold", Some("agentDoomLoopThresholdHint"), f64::from(loops), (0., 20.), |settings, count| {
            settings.agent_doom_loop_threshold = count as u32;
        }))
        .child(number(ui, "agentViewSubdirectoryMaxFiles", Some("agentViewSubdirectoryMaxFilesHint"), f64::from(files), (50., 20_000.), |settings, count| {
            settings.agent_view_subdirectory_max_files = count as u32
        }))
        .child(toggle(ui, "jevEnabled", Some("jevEnabledHint"), settings.jev_enabled, |controller, is_on| {
            change(controller, "jevEnabled", json!(is_on), |state| state.settings.jev_enabled = is_on);
        }))
        .children(model)
        .child(div().said("policy", policy.clone()).text_size(px(12.)).text_color(ui.muted()).child(policy));
    column(12.).text_size(px(13.)).child(appearance).child(agent)
}

impl Overlays {
    /// The settings as a page, with tabs.
    pub fn draw_settings(&mut self, ui: &Ui, pages: &mut Pages, department: &mut Department, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let tab = ui.state.settings.tab;
        let is_wide = self.settings.width.get() >= WIDE;
        let texts = match tab {
            SettingsTab::General => Some(("generalSettings", "generalSettingsHint")),
            SettingsTab::Models => None,
            SettingsTab::Tools => Some(("tools", "toolsHint")),
            SettingsTab::Prompts => Some(("prompts", "promptsHint")),
            SettingsTab::Rules => Some(("rules", "rulesHint")),
            SettingsTab::Department => Some(("orgTitle", "orgSetHint")),
        };
        let head = texts.map(|(title, hint)| {
            let hint = ui.text(hint);
            column(6.)
                .flex_none()
                .pb(px(16.))
                .border_b_1()
                .border_color(ui.border())
                .child(heading("title", ui.text(title), 2).text_size(px(20.)))
                .child(div().said("hint", hint.clone()).text_color(ui.muted()).child(hint))
        });
        let part = match tab {
            SettingsTab::General => draw_general(ui, false).into_any_element(),
            SettingsTab::Models => pages.draw_add_model_form(ui, window, cx),
            SettingsTab::Tools => self.draw_tools(ui, window, cx).into_any_element(),
            SettingsTab::Prompts => prompts::draw(ui).into_any_element(),
            SettingsTab::Rules => rules::draw(ui).into_any_element(),
            SettingsTab::Department => department.draw_settings(ui, window, cx),
        };
        let page = column(16.).id(tab.label_key()).role(Role::TabPanel).aria_label(ui.text(tab.label_key())).flex_1().min_h_0();
        // The list of models scrolls by itself.
        let page = if tab == SettingsTab::Models {
            page.px(px(16.)).py(px(12.)).child(part)
        } else {
            let sides = if is_wide { 28. } else { 12. };
            page.overflow_y_scroll()
                .track_scroll(self.tools.scroll.handle())
                .px(px(sides))
                .pt(px(if is_wide { 24. } else { 16. }))
                .pb(px(32.))
                .children(head)
                .child(part)
                .child(self.tools.scroll.follow())
        };
        let settings = div().id("settings").relative().size_full().flex().child(self.settings.width.measure(ui, &[WIDE]));
        settings.when(!is_wide, Styled::flex_col).child(draw_tabs(ui, tab, is_wide)).child(page).into_any_element()
    }
}

fn draw_tabs(ui: &Ui, current: SettingsTab, is_wide: bool) -> impl IntoElement + use<> {
    let hover = hover_fill(ui);
    let tab = |tab: SettingsTab| {
        let is_current = tab == current;
        let name = ui.text(tab.label_key());
        let color = if is_current { ui.accent() } else { ui.foreground() };
        let icon = Icon::lucide(tab.icon()).map(|icon| icon.draw(16., color));
        let item = focus_ring(ui, row(10.).id(SharedString::new_static(tab.label_key())))
            .role(Role::Tab)
            .aria_label(name.clone())
            .aria_selected(is_current)
            // The arrows go to the other ones.
            .tab_stop(is_current)
            .tab_index(0)
            .border_1()
            .border_color(ui.contrast_border().filter(|_| is_current).unwrap_or(fade(hover, 0.)))
            .rounded_full()
            .text_color(color)
            .cursor_pointer()
            .on_click(ui.act(move |controller| controller.set_settings_tab(tab)));
        let item = if is_wide { item.px(px(14.)).py(px(9.)) } else { item.px(px(10.)).py(px(4.)).gap(px(6.)) };
        let item = if is_current { item.bg(fade(ui.primary(), 0.16)) } else { item.hover(move |style| style.bg(hover)) };
        item.children(icon).child(label(name))
    };
    let press = ui.view.clone();
    let tabs = div().id("tabs").role(Role::TabList).aria_label(ui.text("settings")).flex().flex_none().gap(px(4.)).text_size(px(13.));
    let tabs = if is_wide {
        tabs.flex_col().w(px(220.)).h_full().overflow_y_scroll().px(px(12.)).py(px(16.)).border_r_1()
    } else {
        tabs.flex_wrap().w_full().p(px(8.)).border_b_1()
    };
    tabs.border_color(ui.border())
        .on_key_down(move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let count = SettingsTab::ALL.len();
            let at = SettingsTab::ALL.iter().position(|tab| *tab == current).unwrap_or(0);
            let next = match event.keystroke.key.as_str() {
                "down" | "right" => (at + 1) % count,
                "up" | "left" => (at + count - 1) % count,
                "home" => 0,
                "end" => count - 1,
                _ => return,
            };
            cx.stop_propagation();
            // An error means that the view has closed.
            _ = press.update(cx, |view, cx| {
                view.controller().set_settings_tab(SettingsTab::ALL[next]);
                cx.notify();
            });
            window.refresh();
        })
        .children(SettingsTab::ALL.map(tab))
}
