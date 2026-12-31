// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A new model: from a provider, from a list of models, or from the catalogs in the settings.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
    relative,
};
use indexmap::IndexMap;
use knox_view::models::add::{Field, PROVIDERS, Provider, provider};
use knox_view::state::Route;
use knox_view::state::models::CatalogProvider;

use super::catalog::CatalogView;
use super::parts::{COLUMNS, Card, DOCS, Segment, body, grid, header, logo, page, segments, tag};
use super::sign_in;
use crate::field::{FieldEvent, FieldOptions, FieldStyle};
use crate::icons::Icon;
use crate::markdown::{Markdown, draw_markdown};
use crate::overlays::parts::{Input, Width, heading};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Said, Scroll, column, focus_ring, input_box, link, row};

/// Its text can be selected; no other text of the view has this number.
const ROW: usize = usize::MAX / 2 - 3;

/// The settings of one provider that the user types.
struct Form {
    provider: &'static str,
    inputs: IndexMap<Field, Input>,
    shows_advanced: bool,
}

pub struct ModelsView {
    /// The page lists models, not providers.
    by_model: bool,
    form: Option<Form>,
    catalogs: [CatalogView; 2],
    width: Width,
    /// Of the page, that starts at its top for each provider.
    scroll: Scroll,
}

impl Default for ModelsView {
    fn default() -> Self {
        let catalogs = [CatalogProvider::KnoxChat, CatalogProvider::OpenRouter].map(CatalogView::new);
        Self { by_model: false, form: None, catalogs, width: Width::default(), scroll: Scroll::default() }
    }
}

impl ModelsView {
    pub fn catalog(&mut self, provider: CatalogProvider) -> &mut CatalogView {
        &mut self.catalogs[usize::from(provider == CatalogProvider::OpenRouter)]
    }

    /// Forgets what was typed for another provider, whose key would go to this one.
    fn start(&mut self, provider: &'static Provider, ui: &Ui) {
        if self.form.as_ref().is_none_or(|form| form.provider != provider.id) {
            ui.controller.store.update(|state| state.models.add.draft.clear());
            self.form = None;
        }
    }

    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state;
        match state.provider_name.as_deref().filter(|_| state.route == Route::AddModelProvider) {
            Some(id) => match provider(id) {
                Some(provider) => self.configure(ui, provider, window, cx),
                None => {
                    let name = SharedString::from(id.to_owned());
                    let unknown = div().said("unknown", name.clone()).opacity(0.8).child(name);
                    page("provider")
                        .child(header(ui, "configureProvider", Route::AddModel))
                        .child(body(self.scroll.area(ui, "body")).child(unknown))
                        .into_any_element()
                }
            },
            None => self.choose(ui),
        }
    }

    /// The first page: with what to start.
    fn choose(&self, ui: &Ui) -> AnyElement {
        let docs = {
            let shell = ui.shell.clone();
            link(ui, "docs", ui.text("visitSetupDocs")).on_click(move |_, window, cx| shell.open_link(DOCS, window, cx))
        };
        let line = |id: &'static str| div().said(id, ui.text(id)).child(ui.text(id));
        let option = |id: &'static str| row(8.).items_start().child(div().flex_none().child("•")).child(line(id).flex_1().min_w_0());
        let help = column(8.)
            .p(px(12.))
            .border_1()
            .border_color(ui.border())
            .rounded(px(6.))
            .child(line("addModelInstructions"))
            .child(column(2.).pl(px(8.)).child(option("addModelOption1")).child(option("addModelOption2")))
            .child(div().flex().flex_wrap().gap(px(4.)).child(docs).child(line("toLearnMore")));
        let way = |id: &'static str, by_model: bool| Segment {
            id,
            label: ui.text(id),
            picture: None,
            is_selected: self.by_model == by_model,
            choose: Box::new(ui.change(move |view, _, _| view.pages.models.by_model = by_model)),
        };
        let ways = [way("startWithProvider", false), way("selectSpecificModel", true)];
        let ways = row(0.).flex_none().justify_center().child(segments(ui, "ways", ui.text("addNewModel"), ways));
        let (title, hint) = if self.by_model { ("models", "selectModelBelow") } else { ("provider", "selectProviderBelow") };
        let intro = column(4.).pb(px(8.)).text_center().child(heading("intro", ui.text(title), 2).text_size(px(18.))).child(line(hint));
        let body =
            body(self.scroll.area(ui, "body")).text_size(px(13.)).relative().child(self.width.measure(ui, &COLUMNS)).child(help).child(ways).child(intro);
        let body = if self.by_model { body.children(self.models(ui)) } else { body.child(self.providers(ui)) };
        page("add-model").child(header(ui, "addNewModel", Route::Chat)).child(body).into_any_element()
    }

    fn providers(&self, ui: &Ui) -> impl IntoElement + use<> {
        let cards = PROVIDERS.iter().map(|provider| {
            let card = Card {
                id: provider.id,
                title: provider.title,
                description: ui.text(provider.description_key),
                logo: provider.logo,
                needs_key: true,
                has_docs: true,
                is_disabled: false,
            };
            let ui_of_click = ui.clone();
            card.draw(
                ui,
                ui.change(move |view, _, _| {
                    view.pages.models.start(provider, &ui_of_click);
                    view.pages.models.scroll = Scroll::default();
                    view.controller().store.update(|state| state.navigate(&format!("{}/provider/{}", Route::AddModel.path(), provider.id), false));
                }),
            )
        });
        grid(self.width.get()).children(cards.collect::<Vec<_>>())
    }

    fn models(&self, ui: &Ui) -> Vec<AnyElement> {
        let group = |provider: &'static Provider| {
            let presets: Vec<_> = provider.suggestions().collect();
            if presets.is_empty() {
                return None;
            }
            let cards = presets.into_iter().map(|preset| {
                let card = Card {
                    id: preset.model,
                    title: preset.title,
                    description: preset.description.into(),
                    logo: provider.logo,
                    needs_key: true,
                    has_docs: false,
                    is_disabled: false,
                };
                let ui_of_click = ui.clone();
                card.draw(
                    ui,
                    ui.change(move |view, _, _| {
                        view.pages.models.start(provider, &ui_of_click);
                        view.controller().run(|this| async move { this.add_model(provider, preset).await });
                    }),
                )
            });
            let rule = div().h(px(1.)).w_full().bg(ui.border());
            let title = heading(provider.id, provider.group_title, 3).text_size(px(14.));
            Some(
                column(8.).flex_none().pb(px(8.)).child(title).child(rule).child(grid(self.width.get()).children(cards.collect::<Vec<_>>())).into_any_element(),
            )
        };
        PROVIDERS.iter().filter_map(group).collect()
    }

    /// The page of one provider: the account or a key, more settings, and its models.
    fn configure(&mut self, ui: &Ui, provider: &'static Provider, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        if self.form.as_ref().is_none_or(|form| form.provider != provider.id) {
            let draft = &ui.state.models.add.draft;
            let input = |field: &Field| (*field, new_input(ui, provider, *field, draft.get(field), window, cx));
            let fields: Vec<_> = provider.required().iter().copied().chain(provider.optional()).collect();
            self.form = Some(Form { provider: provider.id, inputs: fields.iter().map(input).collect(), shows_advanced: false });
        }
        let is_signed_in = provider.catalog.is_some_and(|catalog| sign_in::is_signed_in(&ui.state, catalog));
        let is_ready = provider.is_ready(&ui.state.models.add.draft, is_signed_in);
        let title = |id: &'static str| heading(id, ui.text(id), 3).text_size(px(13.));
        let head = row(10.).flex_wrap().child(logo(ui, provider.logo, provider.title, 24.)).child(heading("provider", provider.title, 2).text_size(px(18.)));
        let description = ui.text(provider.long_description_key);
        let description = draw_markdown(ui, &mut Keys::of_row(ROW), &Markdown::new(provider.id, &description, 13.), cx);
        let account = provider.catalog.map(|catalog| sign_in::draw(ui, catalog, false));
        let width = self.width.get();
        let form = self.form.as_ref();
        let field = |field: Field, cx: &mut Context<KnoxView>| draw_input(ui, provider, field, form?.inputs.get(&field)?, window, cx).into();
        let required: Vec<AnyElement> = provider.required().iter().filter_map(|it| field(*it, cx)).collect();
        let shows_advanced = form.is_some_and(|form| form.shows_advanced);
        let optional: Vec<AnyElement> = if shows_advanced { provider.optional().filter_map(|it| field(it, cx)).collect() } else { Vec::new() };
        let toggle = ui.change(|view, _, _| {
            if let Some(form) = &mut view.pages.models.form {
                form.shows_advanced = !form.shows_advanced;
            }
        });
        let name = ui.text("advancedOptional");
        let arrow = if shows_advanced { Icon::ChevronDown } else { Icon::ChevronRight };
        let advanced = focus_ring(ui, row(6.).id("advanced"))
            .role(Role::Button)
            .aria_label(name.clone())
            .aria_expanded(shows_advanced)
            .tab_index(0)
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(crate::look::fade(ui.border(), 0.))
            .cursor_pointer()
            .on_click(toggle)
            .child(arrow.draw(12., ui.muted()))
            .child(div().font_weight(FontWeight::BOLD).child(name));
        let advanced = column(8.).flex_none().border_1().border_color(ui.border()).rounded(px(6.)).child(advanced);
        let advanced = if optional.is_empty() { advanced } else { advanced.child(column(12.).px(px(12.)).pb(px(12.)).children(optional)) };
        let key = {
            let shell = ui.shell.clone();
            let button = Button::new(ui, "key").icon(Icon::ExternalLink, 14.).label(ui.text("apiKeyLabel")).title(provider.api_key_url);
            button.name(ui.text("apiKeyLabel")).on_click(move |_, window, cx| shell.open_link(provider.api_key_url, window, cx))
        };
        let models = match provider.catalog {
            Some(catalog) => self.catalog(catalog).draw(ui, is_ready, false, window, cx),
            None => {
                let cards = provider.presets.iter().map(|preset| {
                    let card = Card {
                        id: preset.model,
                        title: preset.title,
                        description: preset.description.into(),
                        logo: provider.logo,
                        needs_key: true,
                        has_docs: false,
                        is_disabled: !is_ready,
                    };
                    card.draw(
                        ui,
                        ui.act(move |controller| {
                            controller.run(|this| async move { this.add_model(provider, preset).await });
                        }),
                    )
                });
                grid(width).children(cards.collect::<Vec<_>>()).into_any_element()
            }
        };
        let body = body(self.scroll.area(ui, "body"))
            .text_size(px(13.))
            .relative()
            .child(self.width.measure(ui, &COLUMNS))
            .child(column(6.).flex_none().items_start().child(head).child(tag(ui, "tagApiKeyRequired")))
            .child(description.flex_none().line_height(relative(1.5)))
            .children(account)
            .when(!required.is_empty(), |body| body.child(title("enterRequiredParams")).children(required))
            .child(advanced)
            .child(row(0.).flex_none().child(key))
            .child(title("selectModelPreset"))
            .child(div().flex_none().w_full().child(models));
        page("provider").child(header(ui, "configureProvider", Route::AddModel)).child(body).into_any_element()
    }

    /// The part of the settings: both catalogs, and the account that each needs.
    pub fn draw_form(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let current = ui.state.models.add.provider;
        let source = |provider: &'static Provider| {
            let catalog = provider.catalog?;
            let choose = ui.act(move |controller| controller.store.update(|state| state.models.add.provider = catalog));
            let picture = Some(logo(ui, provider.logo, provider.title, 14.));
            Some(Segment { id: provider.id, label: provider.title.into(), picture, is_selected: catalog == current, choose: Box::new(choose) })
        };
        let sources = segments(ui, "sources", ui.text("provider"), PROVIDERS.iter().filter_map(source));
        let account = div().flex_1().min_w(px(200.)).child(sign_in::draw(ui, current, true));
        let is_signed_in = sign_in::is_signed_in(&ui.state, current);
        let models = self.catalog(current).draw(ui, is_signed_in, true, window, cx);
        let bar = div().flex().flex_none().flex_wrap().items_center().gap_x(px(12.)).gap_y(px(8.)).child(sources).child(account);
        let name = ui.text("models");
        column(10.).id("add-model-form").role(Role::Group).aria_label(name).size_full().child(bar).child(models).into_any_element()
    }
}

fn new_input(ui: &Ui, provider: &'static Provider, field: Field, typed: Option<&String>, window: &mut Window, cx: &mut Context<KnoxView>) -> Input {
    let options = FieldOptions { is_password: field.is_secret(), ..FieldOptions::line(ui.text(field.label_key())) };
    let text = typed.cloned().or_else(|| provider.default_value(field)).unwrap_or_default();
    Input::new(options, ui, &text, window, cx, move |view, text, event, _, _| {
        if event == FieldEvent::Changed {
            view.controller().store.update(|state| _ = state.models.add.draft.insert(field, text.to_owned()));
        }
    })
}

/// Whether `text` can be the value of `field`: a number in its range, or nothing.
fn is_valid(field: Field, text: &str) -> bool {
    let (Some(range), text) = (field.range(), text.trim()) else { return true };
    let is_inside = |number: f64| number.is_finite() && range.min.is_none_or(|min| number >= min) && range.max.is_none_or(|max| number <= max);
    text.is_empty() || text.parse().is_ok_and(is_inside)
}

fn draw_input(ui: &Ui, provider: &Provider, field: Field, input: &Input, window: &Window, cx: &mut Context<KnoxView>) -> AnyElement {
    let label = ui.text(field.label_key());
    let placeholder = field.placeholder_key().map(|key| ui.text_with(key, &[("provider", &provider.title)])).unwrap_or_default();
    input.update(FieldStyle::of(&ui.look, 13.), label.clone(), placeholder, cx);
    let is_valid = field.is_secret() || is_valid(field, input.field.read(cx).text());
    let area = input_box(ui, &input.field, window, cx).when(!is_valid, |area| area.border_color(ui.error()));
    column(4.).id(field.label_key()).flex_none().child(label).child(area).into_any_element()
}
