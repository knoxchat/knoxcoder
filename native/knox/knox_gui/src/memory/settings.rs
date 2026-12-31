// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Settings tab: what recipes and the memory do, the upkeep of the memory, its backups, and what cannot be undone.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, rgb,
};
use knox_util::log::Logger;
use knox_view::controller::Controller;
use knox_view::memory::format::RED;
use knox_view::memory::recipes::{AutoReplay, auto_replay};
use knox_view::memory::settings::{Config, Control, EXPERT, Field, Group, NumberFormat, PRODUCT, Shown};
use knox_view::state::memory::{Maintenance, MemoryTask, TaskResult};

use super::Memory;
use super::fields::{FieldId, Holds, with_steps};
use super::form::labelled;
use super::kit::{SMALL, Tone, banner, between, card, choice, close_button, ink, loading, note, pale, said, section};
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, column, dialog, focus_ring, input_box, row, spinner, switch};

const LOG: Logger = Logger("knox-gui");

impl Memory {
    pub(super) fn draw_settings(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let settings = &ui.state.memory.settings;
        let page = column(16.).w_full().child(recipe_settings(ui));
        if settings.is_loading && settings.config.is_none() {
            return page.child(loading(ui, "settings-loading", 24., None).py(px(32.))).into_any_element();
        }
        let defaults = Config::new();
        let config = settings.config.as_ref().unwrap_or(&defaults);
        let result = settings.result.as_ref().map(|result| draw_result(ui, result));
        let product = section(ui, icon_of(&PRODUCT), PRODUCT.title_key).child(self.group(ui, &PRODUCT, config, Some(brain_switches(ui)), window, cx));
        page.children(result)
            .child(product)
            .child(self.expert(ui, config, window, cx))
            .child(self.maintenance(ui, window, cx))
            .child(danger(ui))
            .into_any_element()
    }

    fn expert(&mut self, ui: &Ui, config: &Config, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let is_open = ui.state.memory.settings.expert_open;
        let title = ui.text("memoryExpertRetrieval");
        let chevron = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
        let head = focus_ring(ui, div().id("expert").border_1().border_color(gpui::transparent_black()))
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_expanded(is_open)
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .rounded(px(4.))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .on_click(ui.act(|controller| controller.toggle_expert_memory_config()))
            .child(row(6.).child(Icon::SlidersHorizontal.draw(14., ui.foreground())).child(title))
            .child(chevron.draw(14., pale(ui, 0.7)));
        let content = is_open.then(|| {
            let reset = Button::new(ui, "reset-expert").kind(ButtonKind::Outlined).icon(Icon::RefreshCw, 14.).label(ui.text("memoryResetExpertDefaults"));
            let reset = reset.wide().on_click(ui.act(|controller| controller.reset_expert_memory_config()));
            let content = column(12.).mt(px(12.)).child(note(ui, "expert-about", ui.text("memoryExpertRetrievalDesc"))).child(reset);
            EXPERT.iter().fold(content, |content, group| {
                content.child(section(ui, icon_of(group), group.title_key).child(self.group(ui, group, config, None, window, cx)))
            })
        });
        card(ui).child(head).children(content)
    }

    fn group(
        &mut self,
        ui: &Ui,
        group: &'static Group,
        config: &Config,
        first: Option<Div>,
        window: &mut Window,
        cx: &mut Context<KnoxView>,
    ) -> impl IntoElement + use<> {
        let about = group.description_key.map(|key| note(ui, key, ui.text(key)));
        let mut rows = column(12.).id(group.title_key).w_full().children(about).children(first);
        let mut section = None;
        for field in group.fields {
            if let Some(key) = field.section_key.filter(|key| section != Some(*key)) {
                let title = said(key, ui.text(key)).role(Role::Heading).text_size(px(SMALL)).font_weight(FontWeight::MEDIUM).text_color(pale(ui, 0.8));
                rows = rows.child(if section.is_some() { title.pt(px(8.)) } else { title });
                section = Some(key);
            }
            rows = rows.child(self.setting(ui, field, config, window, cx));
        }
        rows
    }

    fn setting(&mut self, ui: &Ui, field: &'static Field, config: &Config, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let name = ui.text(field.label_key);
        let control = match (&field.control, field.shown(config)) {
            (Control::Choice(choices), Shown::Text(current)) => {
                let choices = choices.iter().map(|(value, key)| ((*value).to_owned(), ui.text(key))).collect();
                choice(ui, field.key, name, choices, &current, false, move |controller, value| controller.set_memory_config(field, &Shown::Text(value)))
                    .into_any_element()
            }
            (control, Shown::Text(value)) => {
                let input = self.fields.show(ui, FieldId::Setting(field.key), Holds::new(name, &value), window, cx);
                let input = input_box(ui, &input, window, cx);
                match control {
                    Control::Number(number) => {
                        let (width, unit) = match number.format {
                            NumberFormat::Percent => (80., Some("%".into())),
                            NumberFormat::Whole => (80., number.unit_key.map(|key| ui.text(key))),
                            NumberFormat::Decimal { .. } => (96., None),
                        };
                        let unit = unit.map(|unit: SharedString| div().text_size(px(SMALL)).text_color(pale(ui, 0.6)).child(unit));
                        row(4.).flex_none().child(with_steps(ui, field, *number, input.w(px(width)))).children(unit).into_any_element()
                    }
                    _ => input.w(px(192.)).flex_shrink_0().into_any_element(),
                }
            }
            (_, Shown::On(is_on)) => switch(ui, field.key, name, is_on, 16.)
                .on_click(ui.act(move |controller| controller.set_memory_config(field, &Shown::On(!is_on))))
                .into_any_element(),
        };
        let is_saved = ui.state.memory.settings.saved.as_deref() == Some(field.key);
        setting_row(ui, field.key, field.label_key, field.hint_key, is_saved, control)
    }

    fn maintenance(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let settings = &ui.state.memory.settings;
        let upkeep = |task: Maintenance, icon: Icon, key: &'static str| {
            task_button(ui, MemoryTask::Maintenance(task), icon, key).on_click(ui.act(move |controller| controller.start_maintenance(task)))
        };
        let export = task_button(ui, MemoryTask::Export, Icon::FileDown, "memoryExportData").on_click(ui.act(|controller| {
            controller.run(|this| async move { this.export_memory().await });
        }));
        let import = task_button(ui, MemoryTask::Import, Icon::Upload, "memoryImportData");
        let import = import.on_click(ui.change(|view, _, cx| view.pick_memory_backup(cx)));
        let buttons = [
            upkeep(Maintenance::Optimize, Icon::Zap, "memoryOptimizeDb"),
            upkeep(Maintenance::Consolidate, Icon::RefreshCw, "memoryConsolidateNow"),
            export,
            import,
            upkeep(Maintenance::Heal, Icon::HeartPulse, "memoryHealSystem"),
        ];
        let columns = if self.width.get() < super::overview::WIDE { 1 } else { 2 };
        let buttons = div().grid().grid_cols(columns).gap(px(8.)).w_full().children(buttons);
        let mut password = |id: FieldId, key: &'static str, placeholder: &'static str, value: &str| {
            let input = self.fields.show(ui, id, Holds::new(ui.text(key), value).placeholder(ui.text(placeholder)), window, cx);
            labelled(ui, ui.text(key), input_box(ui, &input, window, cx)).into_any_element()
        };
        let passwords = [
            password(FieldId::ExportPassword, "memoryExportPasswordOptional", "memoryExportPasswordPlaceholder", &settings.export_password),
            password(FieldId::ImportPassword, "memoryImportPasswordOptional", "memoryImportPasswordPlaceholder", &settings.import_password),
        ];
        let passwords = div().grid().grid_cols(columns).gap(px(8.)).w_full().children(passwords);
        section(ui, Icon::Wrench, "memoryMaintenanceActions").child(column(12.).w_full().child(buttons).child(passwords).child(note(
            ui,
            "local-only",
            ui.text("memoryBackupLocalOnly"),
        )))
    }

    /// The question before what is not undone.
    pub(super) fn draw_maintenance_question(&self, ui: &Ui) -> Option<AnyElement> {
        let (question, confirm) = ui.state.memory.settings.asking?.question()?;
        let answer = |is_confirmed: bool| ui.act(move |controller: &Arc<Controller>| controller.answer_maintenance(is_confirmed));
        let controller = ui.controller.clone();
        let card = dialog(ui, "maintenance", move |_, _| controller.answer_maintenance(false))
            .width(384.)
            .icon(Icon::AlertTriangle)
            .title(ui.text("memoryConfirmAction"))
            .child(said("question", ui.text(question)).text_size(px(SMALL)).text_color(pale(ui, 0.8)))
            .button(Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("memoryCancel")).on_click(answer(false)))
            .button(Button::new(ui, "confirm").kind(ButtonKind::Danger).label(ui.text(confirm)).on_click(answer(true)));
        Some(card.into_any_element())
    }
}

impl KnoxView {
    fn pick_memory_backup(&mut self, cx: &mut Context<Self>) {
        let title = self.ui(cx).text("memoryImportData");
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(title) });
        let controller = self.controller().clone();
        cx.spawn(async move |_, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(error)) => return LOG.warn(format!("No backup could be picked: {error:#}")),
                // The user changed their mind, or the window closed.
                Ok(Ok(None)) | Err(_) => None,
            };
            let Some(path) = path else { return };
            let read = cx.background_executor().spawn(async move { std::fs::read(path) }).await;
            // The user is told that an empty text is no backup.
            let data = read.inspect_err(|error| LOG.warn(format!("The backup could not be read: {error}"))).unwrap_or_default();
            controller.run(move |this| async move { this.import_memory(String::from_utf8_lossy(&data).into_owned()).await });
        })
        .detach();
    }
}

fn icon_of(group: &Group) -> Icon {
    Icon::lucide(group.icon).unwrap_or(Icon::Settings)
}

/// `name` and `hint` are keys of texts.
fn setting_row(ui: &Ui, id: &'static str, name: &'static str, hint: &'static str, is_saved: bool, control: impl IntoElement) -> Stateful<Div> {
    let saved = is_saved.then(|| {
        let text = ui.text("memoryActionSuccess");
        div().id("saved").role(Role::Status).aria_label(text).flex_none().child(Icon::Check.draw(12., rgb(0x22c55e)))
    });
    let title = row(8.).child(div().min_w_0().child(ui.text(name))).children(saved);
    let hint = said(hint, ui.text(hint)).text_size(px(SMALL)).text_color(pale(ui, 0.6));
    between(12.).id(id).w_full().child(column(0.).flex_1().child(title).child(hint)).child(control)
}

fn draw_result(ui: &Ui, result: &TaskResult) -> impl IntoElement + use<> {
    let (icon, tone) = if result.is_error { (Icon::X, Tone::Bad) } else { (Icon::Check, Tone::Good) };
    let close = close_button(ui, "close-result").on_click(ui.act(|controller| controller.dismiss_memory_result()));
    banner(ui, "result", icon, result.text.clone().into(), tone).child(close)
}

fn brain_switches(ui: &Ui) -> Div {
    let brain = &ui.state.memory.settings.brain;
    let (is_enabled, is_here) = (brain.enabled, brain.workspace_enabled);
    let everywhere = switch(ui, "brain", ui.text("memoryBrainEnabled"), is_enabled, 16.).on_click(ui.act(move |controller| {
        controller.run(move |this| async move { this.set_memory_brain_settings(Some(!is_enabled), None).await });
    }));
    let here = switch(ui, "brain-here", ui.text("memoryBrainWorkspaceEnabled"), is_here, 16.).on_click(ui.act(move |controller| {
        controller.run(move |this| async move { this.set_memory_brain_settings(None, Some(!is_here)).await });
    }));
    column(12.).w_full().child(setting_row(ui, "memoryBrainEnabled", "memoryBrainEnabled", "memoryBrainEnabledDesc", false, everywhere)).child(setting_row(
        ui,
        "memoryBrainWorkspaceEnabled",
        "memoryBrainWorkspaceEnabled",
        "memoryBrainWorkspaceEnabledDesc",
        false,
        here,
    ))
}

fn recipe_settings(ui: &Ui) -> impl IntoElement + use<> {
    let settings = &ui.state.recipes.settings;
    let (is_enabled, improves) = (settings.enabled, settings.self_improve);
    let enabled = switch(ui, "recipes-enabled", ui.text("recipesEnabled"), is_enabled, 16.).on_click(ui.act(move |controller| {
        controller.run(move |this| async move { this.set_recipes_enabled(!is_enabled).await });
    }));
    let choices = AutoReplay::ALL.iter().map(|replay| (*replay, ui.text(replay.label_key()))).collect();
    let replay = choice(ui, "auto-replay", ui.text("recipesAutoReplay"), choices, &auto_replay(settings), !is_enabled, |controller, replay| {
        controller.run(move |this| async move { this.set_recipe_replay(replay).await });
    });
    let improve = switch(ui, "self-improve", ui.text("selfImproveEnabled"), improves, 16.).on_click(ui.act(move |controller| {
        controller.run(move |this| async move { this.set_recipe_improvement(!improves).await });
    }));
    let rows = column(12.)
        .w_full()
        .child(setting_row(ui, "recipesEnabled", "recipesEnabled", "recipesEnabledHint", false, enabled))
        .child(setting_row(ui, "recipesAutoReplay", "recipesAutoReplay", "recipesAutoReplayHint", false, replay))
        .child(setting_row(ui, "selfImproveEnabled", "selfImproveEnabled", "selfImproveEnabledHint", false, improve));
    section(ui, Icon::Zap, "recipeSettings").child(rows)
}

/// Turns while its task runs.
fn task_button(ui: &Ui, task: MemoryTask, icon: Icon, key: &'static str) -> Button {
    let is_running = ui.state.memory.settings.running == Some(task);
    let button = Button::new(ui, key).kind(ButtonKind::Outlined).wide().disabled(is_running);
    let button = if is_running { button.picture(spinner(ui, key, 14.)) } else { button.icon(icon, 14.) };
    button.label(ui.text(key))
}

fn danger(ui: &Ui) -> impl IntoElement + use<> {
    let purge = task_button(ui, MemoryTask::Maintenance(Maintenance::Purge), Icon::Trash2, "memoryPurgeExpired").color(ink(ui, RED));
    let purge = purge.on_click(ui.act(|controller| controller.start_maintenance(Maintenance::Purge)));
    section(ui, Icon::AlertTriangle, "memoryDangerZone").child(column(12.).w_full().child(note(ui, "danger", ui.text("memoryDangerZoneDesc"))).child(purge))
}
