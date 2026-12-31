// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The models that a provider offers, hundreds of them, with a search.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListState, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, rgb,
};
use knox_view::context_meter::format_tokens;
use knox_view::controller::Controller;
use knox_view::models::add::{Provider, provider};
use knox_view::models::catalog::{UNLIMITED, grouped};
use knox_view::state::State;
use knox_view::state::models::{CatalogModel, CatalogProvider};

use crate::field::{FieldEvent, FieldOptions, FieldStyle};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::overlays::parts::{Input, heading, hover_fill, input_fill};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, LongList, column, focus_ring, input_box, label, row};

/// The name that `grouped` gives to models without a developer.
const OTHER: &str = "Other";
/// The least height of a model, and what is drawn above and below what shows.
const ROW_HEIGHT: f32 = 78.;
const MARGIN: f32 = 400.;
/// So many rows need no scrolling.
const SHORT: usize = 5;

enum Row {
    Developer(SharedString),
    Model(Rc<CatalogModel>),
}

pub struct CatalogView {
    provider: CatalogProvider,
    query: String,
    /// What the rows are made of.
    shown: Option<(Vec<CatalogModel>, String)>,
    rows: Rc<Vec<Row>>,
    list: LongList,
    search: Option<Input>,
    focus: Option<FocusHandle>,
}

/// `12,000`.
fn grouped_digits(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn select(state: &mut State, provider: CatalogProvider, model: &str) {
    state.models.add.selected = Some(model.into());
    if provider == CatalogProvider::OpenRouter {
        state.models.open_router_selected = Some(model.into());
    }
}

fn connect(controller: &Arc<Controller>, provider: &'static Provider, model: &Rc<CatalogModel>) {
    let Some(catalog) = provider.catalog else { return };
    if controller.store.read(|state| state.models.connected(provider.id, &model.model).is_some()) {
        return;
    }
    controller.store.update(|state| select(state, catalog, &model.model));
    let model = CatalogModel::clone(model);
    controller.run(|this| async move { this.add_catalog_model(provider, &model).await });
}

impl CatalogView {
    pub fn new(provider: CatalogProvider) -> Self {
        Self {
            provider,
            query: String::new(),
            shown: None,
            rows: Rc::default(),
            list: LongList::new(ListState::new(0, ListAlignment::Top, px(MARGIN)).with_uniform_item_height(px(ROW_HEIGHT))),
            search: None,
            focus: None,
        }
    }

    fn update(&mut self, models: &[CatalogModel]) {
        if self.shown.as_ref().is_some_and(|(shown, query)| shown == models && *query == self.query) {
            return;
        }
        let mut rows = Vec::new();
        for (developer, models) in grouped(models, &self.query) {
            rows.push(Row::Developer(developer.to_owned().into()));
            rows.extend(models.into_iter().map(|model| Row::Model(Rc::new(model.clone()))));
        }
        self.rows = Rc::new(rows);
        self.list.reset(self.rows.len());
        self.shown = Some((models.to_vec(), self.query.clone()));
    }

    /// `is_ready`: the user is signed in, or gave a key. `fills`: the list takes the height that is left, not one of its own.
    pub fn draw(&mut self, ui: &Ui, is_ready: bool, fills: bool, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.models;
        let catalog = state.catalog(self.provider);
        let text = |id: &'static str| {
            let text = ui.text(id);
            let line = div().id(id).role(Role::Status).aria_label(text.clone()).text_size(px(13.)).text_color(ui.muted());
            line.flex().items_center().justify_center().min_h(px(if fills { 60. } else { 160. })).child(text)
        };
        if catalog.loading && catalog.models.is_empty() {
            return text("loading").into_any_element();
        }
        if catalog.models.is_empty() {
            return text("cannotLoadModels").into_any_element();
        }
        self.update(&catalog.models);
        let selected = [state.open_router_selected.as_ref().filter(|_| self.provider == CatalogProvider::OpenRouter), state.add.selected.as_ref()];
        let selected = selected.into_iter().flatten().find(|id| catalog.models.iter().any(|model| model.model == **id));
        let selected = selected.cloned().unwrap_or_else(|| catalog.models[0].model.clone());
        let search = self.search(ui, window, cx);
        let models = if self.rows.is_empty() { text("noMatchingModelIds").into_any_element() } else { self.rows(ui, selected, is_ready, fills, window, cx) };
        column(8.).id(self.provider.id()).when(fills, |view| view.flex_1().min_h_0()).child(search).child(models).into_any_element()
    }

    fn search(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let provider = self.provider;
        let placeholder = ui.text("searchEllipsis");
        let search = self.search.get_or_insert_with(|| {
            Input::new(FieldOptions::line(placeholder.clone()), ui, &self.query, window, cx, move |view, text, event, window, cx| {
                let catalog = view.pages.models.catalog(provider);
                match event {
                    FieldEvent::Changed => catalog.query = text.to_owned(),
                    // On to what it found.
                    FieldEvent::Enter => {
                        if let Some(focus) = &catalog.focus {
                            window.focus(focus, cx);
                        }
                    }
                    FieldEvent::Escape if !text.is_empty() => {
                        catalog.query.clear();
                        if let Some(search) = &catalog.search {
                            search.field.update(cx, |field, cx| field.set_text("", cx));
                        }
                    }
                    _ => {}
                }
            })
        });
        search.update(FieldStyle::of(&ui.look, 13.), placeholder.clone(), placeholder, cx);
        let icon = div().absolute().left(px(10.)).top_0().bottom_0().flex().items_center().child(Icon::Search.draw(14., ui.muted()));
        div().relative().flex_none().child(input_box(ui, &search.field, window, cx).pl(px(30.))).child(icon)
    }

    fn rows(&mut self, ui: &Ui, selected: String, is_ready: bool, fills: bool, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let Some(provider) = provider(self.provider.id()) else { return div().into_any_element() };
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle().tab_stop(true)).clone();
        let source = self.provider;
        let press = cx.listener({
            let selected = selected.clone();
            move |view, event: &KeyDownEvent, _, cx| {
                let controller = view.controller().clone();
                let catalog = view.pages.models.catalog(source);
                let models = || catalog.rows.iter().enumerate().filter_map(|(at, row)| if let Row::Model(model) = row { Some((at, model)) } else { None });
                let at = models().position(|(_, model)| model.model == selected);
                let count = models().count();
                let next = match event.keystroke.key.as_str() {
                    "down" => at.map_or(0, |at| (at + 1).min(count.saturating_sub(1))),
                    "up" => at.map_or(0, |at| at.saturating_sub(1)),
                    "home" => 0,
                    "end" => count.saturating_sub(1),
                    "enter" => {
                        if let Some((_, model)) = at.and_then(|at| models().nth(at)).filter(|_| is_ready) {
                            connect(&controller, provider, model);
                        }
                        return cx.stop_propagation();
                    }
                    _ => return,
                };
                if let Some((row, model)) = models().nth(next) {
                    controller.store.update(|state| select(state, source, &model.model));
                    // The first one with the name of its developer.
                    catalog.list.scroll_to_reveal_item(if next == 0 { 0 } else { row });
                }
                cx.stop_propagation();
                cx.notify();
            }
        });
        let has_focus = focus.clone();
        let draw = {
            let (ui, rows) = (ui.clone(), self.rows.clone());
            move |index: usize, window: &mut Window, _: &mut App| {
                let row = match rows.get(index) {
                    Some(Row::Developer(name)) => {
                        let name = if name.as_ref() == OTHER { ui.text("otherModels") } else { name.clone() };
                        let space = if index == 0 { 0. } else { 10. };
                        heading(("developer", index), name, 3).pt(px(space)).pb(px(6.)).text_size(px(13.)).into_any_element()
                    }
                    Some(Row::Model(model)) => {
                        let is_selected = model.model == selected;
                        let is_at = is_selected && has_focus.is_focused(window) && window.last_input_was_keyboard();
                        draw_model(&ui, provider, index, model, is_selected, is_at, is_ready).into_any_element()
                    }
                    None => div().into_any_element(),
                };
                // The bar of the list is beside its rows.
                div().w_full().pr(px(8.)).child(row).into_any_element()
            }
        };
        // A few of them are as high as they are; more scroll.
        let is_short = self.rows.len() <= SHORT && !fills;
        let models = if is_short {
            column(0.).children((0..self.rows.len()).map(|index| draw(index, window, cx)).collect::<Vec<_>>()).into_any_element()
        } else {
            let models = self.list.draw(ui, "rows", draw);
            if fills { models.size_full() } else { models.w_full().h(px(384.)) }.into_any_element()
        };
        let area = focus_ring(ui, div().id("models"))
            .track_focus(&focus)
            .tab_index(0)
            .role(Role::ListBox)
            .aria_label(ui.text("models"))
            .on_key_down(press)
            .relative()
            .border_1()
            .border_color(fade(ui.foreground(), 0.))
            .rounded(px(6.))
            .p(px(2.))
            .when(fills, |area| area.flex_1().min_h_0())
            .child(models);
        area.into_any_element()
    }
}

fn badge(ui: &Ui, id: impl Into<gpui::ElementId>, text: String, hint: Option<String>) -> gpui::Stateful<Div> {
    let border = ui.contrast_border().unwrap_or(fade(ui.foreground(), 0.));
    let badge = div().id(id).flex_none().px(px(6.)).py(px(1.)).rounded(px(4.)).border_1().border_color(border).bg(ui.color("sideBar.background"));
    badge.text_size(px(11.)).text_color(ui.muted()).whitespace_nowrap().when_some(hint, |badge, hint| badge.tooltip(tooltip(hint))).child(text)
}

/// What a model can do, as the providers name it.
fn abilities(model: &CatalogModel) -> Vec<(String, Option<String>)> {
    let can = [
        (model.supports_tools, "tools"),
        (model.supports_reasoning, "reasoning"),
        (model.supports_web_search, "web"),
        (model.supports_image_output, "img-out"),
    ];
    let can = can.into_iter().filter(|(can, _)| *can).map(|(_, name)| (name.to_owned(), None));
    let price = model.pricing.map(|pricing| (pricing.badge(), Some(pricing.tooltip())));
    let inputs = model.modalities.iter().flatten().filter(|input| *input != "text").map(|input| (input.clone(), None));
    can.chain(price).chain(inputs).collect()
}

fn draw_model(
    ui: &Ui,
    provider: &'static Provider,
    index: usize,
    model: &Rc<CatalogModel>,
    is_selected: bool,
    is_at: bool,
    is_ready: bool,
) -> impl IntoElement + use<> {
    let is_connected = ui.state.models.connected(provider.id, &model.model).is_some();
    let context = if model.context_length == UNLIMITED {
        ("∞".to_owned(), None)
    } else {
        (format_tokens(model.context_length), Some(grouped_digits(model.context_length)))
    };
    let most = model.max_tokens.map(|most| {
        let hint = format!("Max completion tokens: {}", grouped_digits(most));
        badge(ui, "most", format!("↑{}", format_tokens(most)), Some(hint))
    });
    let sizes = row(4.).flex_none().child(badge(ui, "context", context.0, context.1)).children(most);
    let abilities = abilities(model);
    let mut name = format!("{}, {}", model.title, abilities.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(", "));
    if is_connected {
        name = format!("{name}, {}", ui.text("alreadyConnected"));
    }
    let abilities = abilities.into_iter().enumerate().map(|(index, (text, hint))| badge(ui, index, text, hint)).collect::<Vec<_>>();
    let button = {
        let (controller, model) = (ui.controller.clone(), model.clone());
        let button = Button::new(ui, "connect").kind(ButtonKind::Filled).text_size(11.).label(ui.text("connect")).disabled(!is_ready || is_connected);
        let button = if is_connected { button.title(ui.text("alreadyConnected")) } else { button };
        button.on_click(move |_, _, _| connect(&controller, provider, &model))
    };
    let group = SharedString::from(format!("model:{index}"));
    // The arrows choose a model and Enter connects it, so that Tab does not stop at each.
    let button = div().flex_none().ml_auto().child(button);
    let button = if is_selected { button } else { button.invisible().group_hover(group.clone(), |style| style.visible()) };
    let id = ui.text_with("idPrefix", &[("id", &model.model)]);
    let hover = hover_fill(ui);
    let (fill, color) = match (ui.theme)("list.activeSelectionBackground").filter(|_| is_selected) {
        Some(fill) => (fill, ui.first(&["list.activeSelectionForeground"], 0xffffff)),
        None if is_selected => (fade(ui.primary(), 0.25), ui.foreground()),
        None => (input_fill(ui), ui.foreground()),
    };
    let border = if is_at {
        ui.first(&["focusBorder"], 0x159994)
    } else if is_selected {
        rgb(0x6e6e77)
    } else {
        fade(hover, 0.)
    };
    let choose = {
        let id = model.model.clone();
        ui.act(move |controller| {
            if let Some(source) = provider.catalog {
                controller.store.update(|state| select(state, source, &id));
            }
        })
    };
    let item = column(3.)
        .id(("model", index))
        .group(group)
        .role(Role::ListBoxOption)
        .aria_label(name)
        .aria_selected(is_selected)
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(fill)
        .text_color(color)
        .cursor_pointer()
        .when(!is_selected, |item| item.hover(move |style| style.bg(hover)))
        .on_click(choose)
        .child(row(8.).justify_between().text_size(px(13.)).child(label(model.title.clone()).font_weight(FontWeight::MEDIUM)).child(sizes))
        .child(label(id).text_size(px(12.)).text_color(if is_selected { color } else { ui.muted() }))
        .child(row(8.).min_h(px(24.)).child(row(4.).flex_1().flex_wrap().children(abilities)).child(button));
    div().w_full().pb(px(4.)).child(item)
}
