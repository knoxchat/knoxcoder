// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What opens above the composer: the models, rules, prompts, context, tools, history and settings. The page of the settings shows the
//! same parts.

pub(crate) mod history;
pub(crate) mod parts;
mod policy;
mod prompts;
mod rules;
mod settings;
#[cfg(test)]
mod tests;
mod tools;

use std::sync::Arc;

use gpui::{AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px};
use knox_view::controller::Controller;
use knox_view::state::Overlay;

use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, column, focus_ring, label, row};

#[derive(Default)]
pub struct Overlays {
    pub(crate) history: history::HistoryView,
    /// The rule that is open in full.
    rule: Option<usize>,
    prompt: Option<prompts::PromptForm>,
    policy: Option<policy::PolicyForm>,
    tools: tools::ToolsView,
    settings: settings::SettingsView,
}

impl Overlays {
    pub fn draw(&mut self, ui: &Ui, overlay: Overlay, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let parts = match overlay {
            Overlay::History => return self.history.draw(ui, window, cx),
            Overlay::Models => open_profile(ui),
            Overlay::Rules => rules::draw(ui),
            Overlay::Prompts => prompts::draw(ui),
            Overlay::Context => context(ui),
            Overlay::Tools => self.draw_tools(ui, window, cx),
            Overlay::Settings => settings::draw_general(ui, true),
        };
        let room = window.viewport_size().height * 0.7;
        let overlay = column(8.).id("overlay").w_full().max_h(room).overflow_y_scroll().track_scroll(self.tools.scroll.handle());
        overlay.px(px(8.)).pt(px(4.)).pb(px(8.)).child(parts).into_any_element()
    }

    fn draw_tools(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let policy = policy::PolicyForm::draw(&mut self.policy, ui, window, cx);
        self.tools.draw(ui, policy)
    }

    /// The dialogs of these parts, over the whole view.
    pub fn draw_dialogs(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        if let Some(rule) = self.rule.and_then(|index| ui.state.settings.rules.get(index)) {
            return Some(rules::dialog(ui, rule));
        }
        self.rule = None;
        prompts::PromptForm::draw(&mut self.prompt, ui, window, cx).or_else(|| history::delete_dialog(ui))
    }

    /// Closes the dialog that is open, for Escape. `false`: there is none.
    pub fn close_dialog(&mut self, controller: &Arc<Controller>) -> bool {
        self.rule.take().is_some() || prompts::close(controller)
    }
}

/// A wide button below a list.
fn wide_button(ui: &Ui, id: &'static str, icon: Icon, text: impl Into<SharedString>) -> Button {
    Button::new(ui, id).text_size(ui.size() - 3.).icon(icon, 12.).label(text)
}

/// The models are in the configuration file.
fn open_profile(ui: &Ui) -> Div {
    let open = wide_button(ui, "open-config", Icon::Settings, ui.text("openConfigFile"));
    row(0.).justify_center().child(open.on_click(ui.act(|controller| controller.open_profile())))
}

/// What can be added to a message with `@`.
fn context(ui: &Ui) -> Div {
    let title = ui.text("contextContent");
    let head = parts::heading("title", title, 3).font_weight(gpui::FontWeight::NORMAL).text_size(px(12.)).text_color(ui.muted());
    let providers = &ui.state.settings.context_providers;
    if providers.is_empty() {
        return column(8.).child(head).child(parts::empty(ui.text("noResources")));
    }
    let hover = fade(ui.primary(), 0.08);
    let provider = |provider: &knox_types::ContextProviderDescription| {
        let id = provider.title.clone();
        let name = SharedString::from(provider.display_title.clone());
        let about = provider.description.clone();
        focus_ring(ui, row(8.).id(SharedString::from(id.clone())))
            .role(gpui::Role::Button)
            .aria_label([name.as_ref(), &about].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(", "))
            .tab_index(0)
            .flex_wrap()
            .gap_y(px(0.))
            .px(px(8.))
            .py(px(6.))
            .border_1()
            .border_color(fade(hover, 0.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .tooltip(tooltip(format!("@{id}")))
            .on_click(ui.act(move |controller| controller.insert_context(Some(&id))))
            .child(label(name).max_w_full())
            .child(div().min_w_0().text_size(px(12.)).text_color(ui.muted()).child(about))
    };
    column(8.).child(head).child(column(0.).children(providers.iter().map(provider).collect::<Vec<_>>()))
}
