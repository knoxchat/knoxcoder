// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Recipes tab: work that Knox verified and can do again, what may be done with it, and what a replay would change.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_util::clock::now_ms;
use knox_view::controller::Controller;
use knox_view::memory::recipes::{self, Kind, Oracle, PreconditionKind, Recipe, Scope, SlotKind, SortBy, Status, families, precondition_label};
use knox_view::recipe_card::{RecipeCard, Replayed};
use knox_view::state::State;
use knox_view::state::recipes::{OpenRecipe, RecipeQuestion, RecipeSource, RecipesState};

use super::Memory;
use super::fields::{FieldId, Holds};
use super::form::labelled;
use super::kit::{
    Kept, Mark, SMALL, TINY, Tone, banner, capitals, choice, divided, edge, heading, loading, marked_card, note, or_all, pale, said, show, tinted,
};
use crate::icons::Icon;
use crate::recipe_card::{self, Answers, Slots};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Rows, check, column, dialog, focus_ring, input_box, label, row};

/// Of a closed row, as far as the scrollbar knows.
const ROW_HEIGHT: f32 = 120.;
/// How much of a preview shows before it is opened: of the card, and in a row.
const CARD_PREVIEW: f32 = 360.;
const ROW_PREVIEW: f32 = 280.;
/// The texts of the card come before those of the rows.
const CARD_ROW: usize = 0;

/// A line of the page, which scrolls as a whole.
#[derive(Clone, Debug, PartialEq)]
enum Line {
    /// Everything above the recipes.
    Head,
    /// Above recipes that only differ in a value.
    Family(String),
    /// Its place in the state, and what tells it from the others of its family.
    Recipe(usize, Option<String>),
}

#[derive(Default)]
struct List {
    lines: Arc<Vec<Line>>,
    count: usize,
    /// The line of the open recipe.
    open: Option<usize>,
}

pub(super) struct RecipesTab {
    list: Kept<List>,
    rows: Rows,
    /// Of what is above the recipes and of the open one, for their fields.
    focus: Option<(FocusHandle, FocusHandle)>,
    slots: Slots,
}

impl Default for RecipesTab {
    fn default() -> Self {
        Self { list: Kept::default(), rows: Rows::of_height(ROW_HEIGHT), focus: None, slots: Slots::new() }
    }
}

impl RecipesTab {
    /// The card of another recipe has other fields.
    pub fn forget_card(&mut self) {
        self.slots.clear();
    }
}

fn opened(state: &State) -> Option<&str> {
    state.recipes.open.as_ref().map(|open| open.id.as_str())
}

fn is_same(before: &State, now: &State) -> bool {
    opened(before) == opened(now) && before.recipes.filter == now.recipes.filter && before.recipes.list == now.recipes.list
}

impl List {
    fn new(ui: &Ui) -> Self {
        let recipes = &ui.state.recipes;
        let shown = recipes.filter.apply(&recipes.list);
        let mut lines = vec![Line::Head];
        for family in families(&shown) {
            let is_family = family.recipes.len() > 1;
            if is_family {
                let count = ui.text_with("memoryRecipeFamily", &[("count", &family.recipes.len())]);
                lines.push(Line::Family(format!("{} · {count}", family.title)));
            }
            for recipe in family.recipes {
                let variant = recipe.variant(family.slot.filter(|_| is_family)).map(|variant| variant.show(ui.language));
                let place = recipes.list.iter().position(|it| std::ptr::eq(it, recipe));
                lines.extend(place.map(|place| Line::Recipe(place, variant)));
            }
        }
        let is_open = |line: &Line| matches!(line, Line::Recipe(place, _) if Some(recipes.list[*place].item.id.as_str()) == opened(&ui.state));
        let open = lines.iter().position(is_open);
        Self { lines: Arc::new(lines), count: shown.len(), open }
    }
}

impl Memory {
    pub(super) fn draw_recipes(&mut self, ui: &Ui, cx: &mut Context<KnoxView>) -> AnyElement {
        let list = self.recipes.list.get(ui, is_same, |_| List::new(ui));
        let (head_focus, open_focus) = self.recipes.focus.get_or_insert_with(|| (cx.focus_handle(), cx.focus_handle())).clone();
        if self.recipes.rows.set(&list.lines, 0, false) {
            self.recipes.rows.keep(0, &head_focus);
            if let Some(open) = list.open {
                self.recipes.rows.keep(open, &open_focus);
            }
        }
        let ui_of_row = ui.clone();
        let draw = cx.processor(move |view: &mut KnoxView, index: usize, window, cx| {
            let ui = &ui_of_row;
            let content = match list.lines.get(index) {
                Some(Line::Head) => {
                    let head = view.memory.recipes_head(ui, list.count, window, cx);
                    return div().track_focus(&head_focus).w_full().px(px(16.)).pt(px(16.)).pb(px(8.)).child(head).into_any_element();
                }
                Some(Line::Family(title)) => heading(("family", index), title.clone(), SMALL).pt(px(4.)).text_color(pale(ui, 0.7)).into_any_element(),
                Some(Line::Recipe(place, variant)) => match ui.state.recipes.list.get(*place) {
                    Some(recipe) => {
                        let open = ui.state.recipes.open.as_ref().filter(|open| open.id == recipe.item.id);
                        let details = open.map(|open| view.memory.recipe_details(ui, index, recipe, open, window, cx));
                        let row = draw_recipe(ui, index, recipe, variant.as_deref(), details);
                        if open.is_some() { row.track_focus(&open_focus).into_any_element() } else { row.into_any_element() }
                    }
                    None => div().into_any_element(),
                },
                None => div().into_any_element(),
            };
            div().w_full().px(px(16.)).pb(px(8.)).child(content).into_any_element()
        });
        self.recipes.rows.draw(ui, "recipes", draw).size_full().into_any_element()
    }

    fn recipes_head(&mut self, ui: &Ui, count: usize, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let recipes = &ui.state.recipes;
        let is_enabled = recipes.settings.enabled;
        let refresh = quiet(ui, "refresh", Icon::RefreshCw, "memoryRefresh").on_click(ui.act(|controller| {
            controller.run(|this| async move { this.load_recipes().await });
        }));
        let save = is_enabled.then(|| {
            let save = quiet(ui, "save-recipe", Icon::Plus, "memoryRecipeSave").name(ui.text("memoryRecipeSave")).title(ui.text("memoryRecipeSaveHint"));
            save.disabled(recipes.running.is_some()).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.save_recipe().await });
            }))
        });
        let title = row(6.).child(Icon::Zap.draw(14., ui.accent())).child(heading("title", ui.text("memoryRecipesTitle"), 14.));
        let title = row(8.).flex_wrap().justify_between().w_full().child(title).child(row(8.).flex_wrap().child(refresh).children(save));
        let off = (!is_enabled).then(|| banner(ui, "recipes-off", Icon::Info, ui.text("memoryRecipesDisabled"), Tone::Bad).role(Role::Status));
        let error = recipes.error.as_ref().map(|error| banner(ui, "recipe-error", Icon::X, show(ui, error), Tone::Bad));
        let card = self.recipe_card(ui, window, cx);
        let skill = recipes.skill_result.as_ref().map(|text| banner(ui, "skill", Icon::Zap, text.clone().into(), Tone::Info));
        let query = &recipes.filter.query;
        let search = self.fields.search(ui, FieldId::Recipes, "memoryRecipeSearchPlaceholder", query, window, cx);
        let found = heading("count", ui.text_with("memoryRecipesCount", &[("count", &count)]), SMALL).text_color(pale(ui, 0.7));
        let rest = if recipes.is_loading && recipes.list.is_empty() {
            Some(loading(ui, "recipes-loading", 20., None).into_any_element())
        } else if count == 0 {
            let hint = |key: &'static str| note(ui, key, ui.text(key));
            Some(column(6.).child(hint("memoryRecipesEmpty")).child(hint("memoryRecipesHowTo")).child(hint("memoryRecipesHowToReuse")).into_any_element())
        } else {
            None
        };
        column(12.)
            .w_full()
            .child(title)
            .child(note(ui, "intro", ui.text("memoryRecipesIntro")))
            .children(off)
            .children(captured(ui, recipes))
            .children(recipes.last_match.as_ref().and_then(recipes::match_notice).map(|text| note(ui, "last-match", show(ui, &text))))
            .children(card)
            .children(skill)
            .children(error)
            .child(search)
            .child(filters(ui, recipes))
            .child(column(8.).w_full().pt(px(4.)).border_t_1().border_color(edge(ui)).child(found).children(rest))
            .into_any_element()
    }

    /// What Preview or Replay asks, or what became of it.
    fn recipe_card(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let recipes = &ui.state.recipes;
        let Some(current) = recipes.current.as_ref().filter(|current| current.source == RecipeSource::Tab) else {
            self.recipes.forget_card();
            return None;
        };
        if let Some(card) = RecipeCard::new(current) {
            let mut keys = Keys::of_row(CARD_ROW);
            let preview = card.preview.as_ref().map(|preview| self.draw_folded(ui, "recipe-card", preview, CARD_PREVIEW, &mut keys, cx));
            let answers = Answers { cancel_key: "cancel", apply_icon: Some(Icon::Check), is_busy: recipes.running.is_some() };
            return Some(recipe_card::draw_recipe_card(ui, &card, &mut self.recipes.slots, preview, answers, window, cx));
        }
        Some(match Replayed::new(current)? {
            Replayed::Applied { text, what_if, undo } => {
                let undo = undo.map(|id| {
                    let id = id.to_owned();
                    quiet(ui, "undo", Icon::RotateCcw, "recipeUndo").on_click(ui.act(move |controller| controller.restore_checkpoint(&id, false)))
                });
                let what_if = what_if.map(|text| note(ui, "what-if", show(ui, &text)));
                column(4.).child(banner(ui, "replayed", Icon::Check, show(ui, &text), Tone::Info).children(undo)).children(what_if).into_any_element()
            }
            Replayed::Failed(text) => banner(ui, "replay-failed", Icon::X, show(ui, &text), Tone::Bad).into_any_element(),
        })
    }

    /// The open row: what the recipe holds, and what the user may write into it.
    fn recipe_details(&mut self, ui: &Ui, index: usize, recipe: &Recipe, open: &OpenRecipe, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let (item, edits) = (&recipe.item, &open.edits);
        let mut text = |id: FieldId, holds: Holds, window: &mut Window| {
            let field = self.fields.show(ui, id, holds, window, cx);
            input_box(ui, &field, window, cx)
        };
        let title = text(FieldId::RecipeTitle, Holds::new(ui.text("memoryRecipeRename"), &edits.title), window);
        let hint = ui.text("memoryRecipeNotesHint");
        let notes = text(FieldId::RecipeNotes, Holds::new(ui.text("memoryRecipeNotes"), &edits.notes).placeholder(hint), window);
        let slot = Holds::new(ui.text("memoryRecipeSlots"), &edits.slot_name).placeholder("componentName".into());
        let slot = text(FieldId::SlotName, slot, window);
        let condition = Holds::new(ui.text("memoryRecipePreconditions"), &edits.precondition_value).placeholder("src/Button.tsx".into());
        let condition = text(FieldId::PreconditionValue, condition, window);
        let line = |id: &'static str, at: usize, text: String| said((id, at), text).w_full().text_size(px(SMALL));
        let lines = |id: &'static str, lines: Vec<String>| lines.into_iter().enumerate().map(move |(at, text)| line(id, at, text)).collect::<Vec<_>>();
        let named = |key: &'static str, value: &str| note(ui, key, format!("{}: {value}", ui.text(key)));
        let title_of = |key: &'static str| note(ui, key, ui.text(key));
        let kinds = SlotKind::ALL.iter().map(|kind| (*kind, ui.text(kind.label_key()))).collect();
        let kind = choice(ui, "slot-kind", ui.text("memoryRecipeSlots"), kinds, &edits.slot_kind, false, |controller, kind| {
            controller.edit_recipe(|edits| edits.slot_kind = kind);
        });
        let checks = PreconditionKind::ALL.iter().map(|kind| (*kind, show(ui, &precondition_label(kind.as_str())))).collect();
        let check = choice(ui, "condition-kind", ui.text("memoryRecipePreconditions"), checks, &edits.precondition_kind, false, |controller, kind| {
            controller.edit_recipe(|edits| edits.precondition_kind = kind);
        });
        let pair = |first: Div, second: Div| row(4.).flex_wrap().w_full().child(first).child(second);
        let grows = |field: Div| div().flex_1().min_w(px(120.)).child(field);
        let slots = column(4.).child(title_of("memoryRecipeSlots")).children(lines("slot", recipe.slot_lines(ui.language))).child(pair(grows(slot), kind));
        let conditions = column(4.)
            .child(title_of("memoryRecipePreconditions"))
            .children(lines("condition", recipe.precondition_lines(ui.language)))
            .child(pair(check, grows(condition)));
        let steps = recipe.step_lines(ui.language);
        let steps = (!steps.is_empty()).then(|| {
            let steps: Vec<_> = lines("step", steps).into_iter().map(|step| step.font(ui.code_font.clone())).collect();
            column(2.).child(title_of("memoryRecipeSteps")).children(steps)
        });
        let fingerprint = item.intent_fingerprint.as_ref().filter(|text| !text.is_empty());
        let id = item.id.clone();
        let memory = item.memory_id.map(|_| {
            let id = id.clone();
            let open = Button::new(ui, "open-memory").kind(ButtonKind::Outlined).label(ui.text("memoryRecipeOpenMemory"));
            div().flex().child(open.on_click(ui.act(move |controller| controller.open_recipe_memory(&id))))
        });
        let mut keys = Keys::of_row(index);
        let preview = match &open.preview {
            _ if open.is_loading => note(ui, "preview-loading", ui.text("memoryRecipePreviewLoading")).role(Role::Status).into_any_element(),
            Some(preview) => self.draw_folded(ui, &format!("recipe:{id}"), preview, ROW_PREVIEW, &mut keys, cx),
            None => note(ui, "no-preview", ui.text("memoryRecipeNoPreview")).into_any_element(),
        };
        let recipes = &ui.state.recipes;
        let save = (recipe.status != Status::Retired).then(|| {
            let save = Button::new(ui, "save-edits").kind(ButtonKind::Filled).label(ui.text("memoryRecipeSaveEdits")).disabled(recipes.is_busy(&id));
            div().flex().child(save.on_click(ui.act(|controller| {
                controller.run(|this| async move { this.save_recipe_edits().await });
            })))
        });
        let near_miss = recipes.last_match.as_ref().filter(|found| !found.replayable && found.title.as_ref() == Some(&item.title));
        divided(ui, 10.)
            .child(labelled(ui, ui.text("memoryRecipeRename"), title))
            .children(item.intent_text.as_ref().filter(|text| !text.is_empty()).map(|text| named("memoryRecipeIntent", text)))
            .children(fingerprint.map(|text| named("memoryRecipeFingerprint", text).font(ui.code_font.clone())))
            .child(labelled(ui, ui.text("memoryRecipeNotes"), notes))
            .child(slots)
            .child(conditions)
            .children(steps)
            .children(recipe.oracle_line(ui.language).map(|line| named("memoryRecipeOracle", &line)))
            .children(memory)
            .child(column(4.).child(title_of("memoryRecipePreviewInline")).child(preview))
            .children(save)
            .children(near_miss.and_then(recipes::match_notice).map(|text| note(ui, "near-miss", show(ui, &text))))
            .into_any_element()
    }

    /// The question before a recipe retires for good, or before other projects may use it.
    pub(super) fn draw_recipe_question(&self, ui: &Ui) -> Option<AnyElement> {
        let question = ui.state.recipes.question.as_ref()?;
        let recipe = ui.state.recipes.get(question.id())?;
        let answer = |is_confirmed: bool| ui.act(move |controller: &Arc<Controller>| controller.answer_recipe_question(is_confirmed));
        let (title, body, confirm, kind) = match question {
            RecipeQuestion::Retire { .. } => {
                let title = ui.text_with("memoryRecipeRetireConfirmTitle", &[("title", &recipe.item.title)]);
                (title, ui.text("memoryRecipeRetireConfirmBody"), "memoryRecipeRetire", ButtonKind::Danger)
            }
            RecipeQuestion::Share { .. } => {
                let body = ui.text_with("memoryRecipePromoteScopeHint", &[("checks", &recipe.checks())]);
                (ui.text("memoryRecipePromoteScope"), body, "memoryRecipePromoteScope", ButtonKind::Filled)
            }
        };
        let consent = match question {
            RecipeQuestion::Share { has_consent, .. } => {
                let (text, has_consent) = (ui.text("memoryRecipePromoteConsent"), *has_consent);
                let consent = check(ui, "consent", text.clone(), has_consent, false).text_size(px(SMALL));
                Some(consent.on_click(ui.act(move |controller| controller.consent_to_share(!has_consent))).child(div().min_w_0().child(text)))
            }
            RecipeQuestion::Retire { .. } => None,
        };
        let controller = ui.controller.clone();
        let is_busy = ui.state.recipes.running.is_some();
        let cancel = Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancel")).disabled(is_busy).on_click(answer(false));
        let confirm = Button::new(ui, "confirm").kind(kind).label(ui.text(confirm)).disabled(is_busy || !question.can_confirm()).on_click(answer(true));
        let mut card = dialog(ui, "recipe-question", move |_, _| controller.answer_recipe_question(false))
            .width(384.)
            .icon(Icon::AlertTriangle)
            .title(title)
            .child(said("body", body).text_size(px(SMALL)).text_color(pale(ui, 0.8)));
        if let Some(consent) = consent {
            card = card.child(consent);
        }
        Some(card.button(cancel).button(confirm).into_any_element())
    }
}

fn quiet(ui: &Ui, id: impl Into<gpui::ElementId>, icon: Icon, key: &'static str) -> Button {
    Button::new(ui, id).color(ui.foreground()).icon(icon, 12.).label(ui.text(key))
}

/// What the last turn left as a recipe, or why it left none.
fn captured(ui: &Ui, recipes: &RecipesState) -> Option<AnyElement> {
    let capture = recipes.capture.as_ref()?;
    let text = SharedString::from(recipes::capture_notice(capture, ui.language));
    let notice = if capture.captured {
        banner(ui, "capture", Icon::Check, text, Tone::Info)
    } else {
        said("capture", text).role(Role::Status).w_full().px(px(12.)).py(px(8.)).rounded(px(4.)).border_1().border_color(edge(ui)).text_size(px(SMALL))
    };
    let earlier = recipes::earlier_skips(capture, &recipes.captures).map(|text| note(ui, "earlier", show(ui, &text)));
    let refuse = capture.captured.then(|| {
        let refuse = Button::new(ui, "refuse").kind(ButtonKind::Outlined).label(ui.text("memoryRecipeRefuse")).name(ui.text("memoryRecipeRefuse"));
        let refuse = refuse.title(ui.text("memoryRecipeRefuseHint")).disabled(recipes.running.is_some()).on_click(ui.act(|controller| {
            controller.run(|this| async move { this.refuse_recipe().await });
        }));
        div().flex().child(refuse)
    });
    Some(column(6.).w_full().child(notice).children(earlier).children(refuse).into_any_element())
}

fn filters(ui: &Ui, recipes: &RecipesState) -> impl IntoElement + use<> {
    let filter = &recipes.filter;
    let statuses = or_all(ui, "memoryRecipeAllStatuses", Status::ALL.iter().map(|it| (*it, ui.text(it.label_key()))));
    let scopes = or_all(ui, "memoryRecipeAllScopes", Scope::ALL.iter().map(|it| (*it, ui.text(it.label_key()))));
    let oracles = or_all(ui, "memoryRecipeAllOracles", Oracle::ALL.iter().map(|it| (*it, ui.text(it.label_key()))));
    let kinds = or_all(ui, "memoryRecipeAllKinds", Kind::ALL.iter().map(|it| (*it, ui.text(it.label_key()))));
    let sorts = SortBy::ALL.iter().map(|it| (*it, ui.text(it.label_key()))).collect();
    row(8.)
        .flex_wrap()
        .w_full()
        .child(choice(ui, "status", ui.text("memoryRecipeAllStatuses"), statuses, &filter.status, false, |controller, status| {
            controller.filter_recipes(|filter| filter.status = status);
        }))
        .child(choice(ui, "scope", ui.text("memoryRecipeAllScopes"), scopes, &filter.scope, false, |controller, scope| {
            controller.filter_recipes(|filter| filter.scope = scope);
        }))
        .child(choice(ui, "oracle", ui.text("memoryRecipeAllOracles"), oracles, &filter.oracle, false, |controller, oracle| {
            controller.filter_recipes(|filter| filter.oracle = oracle);
        }))
        .child(choice(ui, "kind", ui.text("memoryRecipeAllKinds"), kinds, &filter.kind, false, |controller, kind| {
            controller.filter_recipes(|filter| filter.kind = kind);
        }))
        .child(choice(ui, "sort", ui.text("memoryRecipeSortRecent"), sorts, &filter.sort, false, |controller, sort| {
            controller.filter_recipes(|filter| filter.sort = sort);
        }))
}

fn status_mark(status: Status) -> Mark {
    match status {
        Status::Candidate => Mark(0xf59e0b, 0x92400e),
        Status::Verified => Mark(0x2fc4bd, 0x0f766e),
        Status::Quarantined => Mark(0xe5c07b, 0x92400e),
        Status::Retired => Mark(0x9ca3af, 0x4b5563),
    }
}

/// `details`: of the open row.
fn draw_recipe(ui: &Ui, index: usize, recipe: &Recipe, variant: Option<&str>, details: Option<AnyElement>) -> gpui::Stateful<Div> {
    let (id, title) = (recipe.item.id.clone(), recipe.item.title.clone());
    let is_open = details.is_some();
    let color = status_mark(recipe.status).color(ui);
    let toggle = || {
        let id = id.clone();
        ui.act(move |controller| {
            let id = id.clone();
            controller.run(move |this| async move { this.open_recipe(&id).await });
        })
    };
    let arrow = if is_open { Icon::ChevronDown.draw(14., ui.accent()) } else { Icon::ChevronRight.draw(14., pale(ui, 0.7)) };
    let teal = |text: SharedString| tinted(ui, text, ui.accent()).text_size(px(TINY));
    let name = ui.text_with(if is_open { "memoryRecipeCollapse" } else { "memoryRecipeExpand" }, &[("title", &title)]);
    let head = focus_ring(ui, div().id("toggle").border_1().border_color(gpui::transparent_black()))
        .role(Role::Button)
        .aria_label(name)
        .aria_expanded(is_open)
        .tab_index(0)
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .w_full()
        .rounded(px(4.))
        .cursor_pointer()
        .on_click(toggle())
        .child(arrow)
        .child(capitals(ui, &ui.text(recipe.status.label_key()), color))
        .children(recipe.is_pinned().then(|| Icon::Pin.draw(11., ui.accent())))
        .child(div().min_w_0().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
        .children(variant.map(|variant| teal(variant.to_owned().into())))
        .children((recipe.scope == Scope::Global).then(|| teal(ui.text("memoryRecipeGlobal"))));
    let checkpoint = |(at, (id, short)): (usize, (&str, &str))| -> Button {
        let id = id.to_owned();
        let button = Button::new(ui, ("checkpoint", at)).color(ui.foreground()).icon(Icon::GitCommit, 12.).label(short.to_owned());
        let button = button.name(format!("{}: {short}", ui.text("memoryRecipeCopyCheckpoint"))).title(ui.text("memoryRecipeCopyCheckpoint"));
        button.on_click(ui.act(move |controller| controller.open_recipe_checkpoint(&id)))
    };
    let checkpoints: Vec<_> = recipe.checkpoints().enumerate().map(checkpoint).collect();
    let none = checkpoints.is_empty().then_some("-");
    let source = row(4.).flex_wrap().text_color(pale(ui, 0.6)).child(label(ui.text("memoryRecipeSource"))).children(checkpoints).children(none);
    let is_busy = ui.state.recipes.is_busy(&recipe.item.id);
    let action = |button: recipes::Button| {
        let (id, action) = (recipe.item.id.clone(), button.action);
        let text = ui.text(action.label_key());
        let drawn = Button::new(ui, action.label_key()).color(ui.foreground()).label(text.clone()).name(text).disabled(is_busy || !button.is_enabled);
        let drawn = if let Some(icon) = action.icon().and_then(Icon::lucide) { drawn.icon(icon, 12.) } else { drawn };
        let drawn = if let Some(hint) = &button.hint { drawn.title(show(ui, hint)) } else { drawn };
        drawn.on_click(ui.act(move |controller| controller.run_recipe_action(&id, action)))
    };
    let actions = row(4.).flex_wrap().children(recipe.buttons().into_iter().map(action).collect::<Vec<_>>());
    let stats = note(ui, "stats", recipe.stats(now_ms(), ui.language));
    let content = column(4.).w_full().child(head).child(stats).child(source).child(actions).children(details);
    div()
        .id(("recipe", index))
        .role(Role::ListItem)
        .aria_label(title)
        .w_full()
        .when(recipe.status == Status::Retired, |row| row.opacity(0.75))
        // Around the buttons and the fields, too.
        .when(!is_open, |row| row.cursor_pointer().on_click(toggle()))
        .child(marked_card(ui, color, is_open, content))
}
