// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department's page in the settings (`gui/widget/org/settings.ts`, ORG-170). The core refuses an edit that would leave no valid Department, and
//! its reason shows below the control that it came from.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use knox_view::controller::Controller;
use knox_view::org::Look;
use knox_view::org::settings::{self, BannerKind, Card, CardId, Control, Field, FieldRow, Item, ItemRow, Page, Row, SCORE_COLUMNS};
use knox_view::state::State;
use knox_view::text::Text;

use super::fields::{FieldId, Fields, Shown};
use super::kit::{Banner, MONO, SIZE, banner, button, chip, edge, empty, hint, icon, line, mono, note, show, status, text};
use super::ledger::Sheet;
use crate::field::FieldOptions;
use crate::icons::Icon;
use crate::overlays::parts::{heading, hover_fill};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, column, focus_ring, reveals, row, select, switch};

/// Of a setting: its name at the left and its control at the right, or below it when there is no room.
const NAME: f32 = 240.;
const CONTROL: f32 = 320.;

/// Fields that lost the keyboard to a press of the mouse. They are saved when it is over: the reason of a refused edit moves what is
/// below it, and the click would miss its button.
#[derive(Default)]
struct Held {
    is_pressed: bool,
    fields: Vec<Field>,
}

#[derive(Default)]
pub(super) struct Settings {
    /// The page, and the state that it was made of.
    page: Option<(Weak<State>, Rc<Page>)>,
    held: Rc<RefCell<Held>>,
}

impl Settings {
    fn page(&mut self, ui: &Ui) -> Rc<Page> {
        let made = self.page.as_ref().filter(|(of, _)| std::ptr::eq(of.as_ptr(), Arc::as_ptr(&ui.state)));
        if let Some((_, page)) = made {
            return page.clone();
        }
        let page = Rc::new(ui.state.org_settings_page());
        self.page = Some((Arc::downgrade(&ui.state), page.clone()));
        page
    }

    /// The field lost the keyboard.
    pub(super) fn leave(&self, controller: &Arc<Controller>, field: Field) {
        let mut held = self.held.borrow_mut();
        if held.is_pressed {
            held.fields.push(field);
        } else {
            controller.leave_org_setting(field);
        }
    }

    /// Sees each press of the mouse in the window before anything else does.
    fn watch_mouse(&self, ui: &Ui) -> impl IntoElement + use<> {
        let (held, controller) = (self.held.clone(), ui.controller.clone());
        let watch = move |_, (): (), window: &mut Window, _: &mut App| {
            let release = {
                let held = held.clone();
                move |window: &mut Window, cx: &mut App| {
                    let fields = {
                        let mut held = held.borrow_mut();
                        held.is_pressed = false;
                        std::mem::take(&mut held.fields)
                    };
                    if fields.is_empty() {
                        return;
                    }
                    let controller = controller.clone();
                    // After the click that this becomes.
                    window.defer(cx, move |_, _| fields.into_iter().for_each(|field| controller.leave_org_setting(field)));
                }
            };
            window.on_mouse_event({
                let held = held.clone();
                move |_: &MouseDownEvent, phase, _, _| held.borrow_mut().is_pressed |= phase.capture()
            });
            window.on_mouse_event({
                let release = release.clone();
                move |_: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() {
                        release(window, cx);
                    }
                }
            });
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                // It ended where this window did not see it.
                if phase.capture() && event.pressed_button.is_none() && held.borrow().is_pressed {
                    release(window, cx);
                }
            });
        };
        canvas(|_, _, _| (), watch).absolute().size(px(0.))
    }
}

pub(super) fn draw(ui: &Ui, settings: &mut Settings, fields: &mut Fields, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
    let page = settings.page(ui);
    let shown = column(16.).relative().w_full().max_w(px(960.)).text_size(px(SIZE)).child(settings.watch_mouse(ui));
    match &*page {
        Page::Empty => shown.into_any_element(),
        Page::Loading => shown.child(empty(ui, None, None).child(status(ui, ui.text("orgLoading")))).into_any_element(),
        Page::Failed(reason) => {
            let retry = button(ui, "retry", Look::Plain).label(ui.text("retry")).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.load_org_settings().await });
            }));
            shown.child(banner(ui, "failed", Banner::Error, show(ui, reason))).child(div().flex().child(retry)).into_any_element()
        }
        Page::Ready { banners, cards } => {
            let banner = |(index, (kind, words)): (usize, &(BannerKind, Text))| {
                let kind = match kind {
                    BannerKind::Error => Banner::Error,
                    BannerKind::Warning => Banner::Warning,
                    BannerKind::Notice => Banner::Notice,
                };
                banner(ui, ("banner", index), kind, show(ui, words))
            };
            let banners = (!banners.is_empty()).then(|| column(8.).w_full().children(banners.iter().enumerate().map(banner)));
            let mut form = Form { ui, fields, window, cx };
            let cards: Vec<_> = cards.iter().map(|card| form.card(card)).collect();
            shown.children(banners).children(cards).into_any_element()
        }
    }
}

/// How a text without a control looks.
#[derive(Clone, Copy, PartialEq)]
enum Voice {
    Plain,
    Pale,
    /// Names from org.yaml.
    Code,
}

struct Form<'a, 'b> {
    ui: &'a Ui,
    fields: &'a mut Fields,
    window: &'a mut Window,
    cx: &'a mut Context<'b, KnoxView>,
}

impl Form<'_, '_> {
    fn card(&mut self, card: &Card) -> Stateful<Div> {
        let ui = self.ui;
        let title = ui.text(card.id.title_key());
        let words = card.hint_key.map(|key| pale(ui, "hint", ui.text(key)));
        // The first words of a roadmap are what it is for.
        let rows = self.rows(&card.rows, |index| if card.id == CardId::Roadmap && index == 0 { Voice::Plain } else { Voice::Pale });
        let scores: Vec<&[String; SCORE_COLUMNS.len()]> =
            card.rows.iter().filter_map(|row| if let Row::Score(score) = row { Some(score) } else { None }).collect();
        let scores = (!scores.is_empty()).then(|| self.scores(title.clone(), &scores));
        column(16.)
            .id(card.id.title_key())
            .role(Role::Region)
            .aria_label(title.clone())
            .w_full()
            .p(px(24.))
            .rounded(px(6.))
            .border_1()
            .border_color(ui.border())
            .child(heading("title", title, 3).text_color(ui.accent()))
            .children(words)
            .children(rows)
            .children(scores)
    }

    /// Rows that are of the same kind stand closer together, as a list.
    fn rows(&mut self, rows: &[Row], voice: impl Fn(usize) -> Voice) -> Vec<AnyElement> {
        let (mut shown, mut listed) = (Vec::new(), Vec::new());
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| !matches!(row, Row::Score(_))) {
            let drawn = self.row(index, row, voice(index));
            if !matches!(row, Row::Item(_) | Row::Step(_)) {
                shown.push(drawn);
                continue;
            }
            listed.push(drawn);
            if !rows.get(index + 1).is_some_and(|next| std::mem::discriminant(next) == std::mem::discriminant(row)) {
                let list = column(4.).id(("list", index)).role(Role::List).w_full().children(listed.drain(..));
                shown.push(list.into_any_element());
            }
        }
        shown
    }

    fn row(&mut self, index: usize, row: &Row, voice: Voice) -> AnyElement {
        let ui = self.ui;
        match row {
            Row::Field(field) => self.field(field).into_any_element(),
            Row::Item(item) => self.item(item).into_any_element(),
            Row::Note { text: words, button, error } => {
                let words = show(ui, words);
                let words = match voice {
                    Voice::Plain => text("words", words),
                    Voice::Pale => pale(ui, "words", words),
                    Voice::Code => mono(ui, "words", words).text_color(ui.muted()),
                };
                let button = button.as_ref().map(|shown| draw_button(ui, 0, shown));
                column(6.).id(("note", index)).w_full().child(line().child(words).children(button)).children(draw_error(ui, error.as_ref())).into_any_element()
            }
            Row::Fact(key, value) => {
                let value = mono(ui, "value", show(ui, value));
                row_of(12., 4.).id(*key).child(div().flex_none().w(px(140.)).child(pale(ui, "name", ui.text(key)))).child(value).into_any_element()
            }
            Row::Chips(words) => {
                let chips = words.iter().enumerate().map(|(index, words)| chip(ui, ("chip", index), show(ui, words)));
                line().id(("chips", index)).children(chips).into_any_element()
            }
            Row::Buttons(buttons) => {
                let buttons = buttons.iter().enumerate().map(|(index, shown)| draw_button(ui, index, shown));
                line().id(("buttons", index)).children(buttons).into_any_element()
            }
            Row::Adder(fields, add) => {
                let fields: Vec<_> = fields.iter().map(|field| self.control(field, &field.control)).collect();
                line().id(("adder", index)).w_full().max_w(px(640.)).children(fields).child(draw_button(ui, 0, add)).into_any_element()
            }
            Row::Step([title, milestone, state]) => line()
                .id(("step", index))
                .role(Role::ListItem)
                .aria_label(title.clone())
                .child(text("title", title.clone()))
                .child(pale(ui, "milestone", milestone.clone()))
                .child(chip(ui, "state", state.clone()))
                .into_any_element(),
            // They are drawn together, as a table.
            Row::Score(_) => div().into_any_element(),
        }
    }

    fn field(&mut self, shown: &FieldRow) -> impl IntoElement + use<> {
        let ui = self.ui;
        let name = show(ui, &shown.label);
        let words = shown.hint.as_ref().map(|hint| pale(ui, "hint", show(ui, hint)));
        let names = column(2.).child(text("name", name.clone())).children(words);
        let error = draw_error(ui, shown.error.as_ref());
        let field = column(6.).id(id_of(&shown.field)).w_full();
        if let Control::List { entries, adder } = &shown.control {
            let entries = (!entries.is_empty()).then(|| draw_entries(ui, shown.field, name.clone(), entries));
            let add = matches!(**adder, Control::Input { .. }).then(|| {
                let field = shown.field;
                let name = ui.text_with("orgSetAddTo", &[("name", &name)]);
                let add = button(ui, "add", Look::Plain).icon(Icon::Plus, 12.).label(ui.text("orgSetAdd")).name(name);
                reveals(add.on_click(ui.act(move |controller| controller.enter_org_setting(field))))
            });
            let control = self.control(shown, adder);
            return field.child(names).children(entries).child(line().w_full().max_w(px(640.)).child(control).children(add)).children(error);
        }
        let button = shown.button.as_ref().map(|shown| draw_button(ui, 0, shown));
        let control = self.control(shown, &shown.control);
        let control = line().flex_shrink_1().flex_basis(px(CONTROL)).justify_end().child(control).children(button);
        let parts = row_of(16., 8.).items_start().justify_between().child(names.flex_grow(1.).flex_shrink_1().flex_basis(px(NAME))).child(control);
        field.child(parts).children(error)
    }

    fn control(&mut self, row: &FieldRow, control: &Control) -> AnyElement {
        let ui = self.ui;
        let (field, name) = (row.field, show(ui, &row.label));
        match control {
            Control::Switch(is_on) => {
                let switch = switch(ui, "switch", name, *is_on, 16.);
                reveals(switch.on_click(ui.act(move |controller| controller.toggle_org_setting(field)))).into_any_element()
            }
            Control::Select { choices, value, is_enabled } => {
                let choices = choices.iter().map(|choice| (choice.value.clone(), show(ui, &choice.label))).collect();
                let controller = ui.controller.clone();
                let list = select(ui, id_of(&field), name, choices, value, move |value, _, _| controller.choose_org_setting(field, &value));
                reveals(div().flex().min_w_0().child(list.disabled(!is_enabled))).into_any_element()
            }
            Control::Input { text, placeholder, .. } => {
                let placeholder = placeholder.as_ref().map(|words| show(ui, words)).unwrap_or_default();
                let shown = Shown { options: FieldOptions::line(name.clone()), name, placeholder, value: Some(text) };
                let input = self.fields.draw(ui, &FieldId::Setting(field), shown, self.window, self.cx);
                div().flex_1().flex_basis(px(140.)).min_w_0().child(input).into_any_element()
            }
            // A list is no control of a list.
            Control::List { .. } => div().into_any_element(),
        }
    }

    /// A row that opens. Its fields are below it.
    fn item(&mut self, shown: &ItemRow) -> impl IntoElement + use<> {
        let ui = self.ui;
        let hover = hover_fill(ui);
        let title = show(ui, &shown.title);
        let (summary, chips) = (shown.summary.iter().map(|words| show(ui, words)), shown.chips.iter().map(|(words, _)| show(ui, words)));
        let name: Vec<SharedString> = std::iter::once(title.clone()).chain(summary).chain(chips).collect();
        let summary = shown.summary.iter().enumerate().map(|(index, words)| {
            let words = show(ui, words);
            if index == 0 && shown.item != Item::RoleModels { text(("summary", index), words) } else { pale(ui, ("summary", index), words) }
        });
        let chips = shown.chips.iter().enumerate().map(|(index, (words, key))| {
            let chip = chip(ui, ("chip", index), show(ui, words));
            if let Some(key) = key { hint(chip, ui.text(key)) } else { chip }
        });
        let item = shown.item.clone();
        let head = row(8.)
            .id("head")
            .role(Role::Button)
            .aria_label(name.join(", "))
            .aria_expanded(shown.is_open)
            .tab_index(0)
            .w_full()
            .flex_wrap()
            .px(px(8.))
            .py(px(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(crate::look::fade(hover, 0.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(ui.act(move |controller| controller.toggle_org_item(&item)))
            .child(if shown.is_open { Icon::ChevronDown } else { Icon::ChevronRight }.draw(12., ui.foreground()))
            .child(mono(ui, "title", title.clone()).font_weight(FontWeight::SEMIBOLD))
            .children(summary)
            .children(chips);
        let voice = match shown.item {
            Item::BuiltinRiskyPaths | Item::BuiltinAllowedLicenses | Item::BuiltinDeniedLicenses => Voice::Code,
            Item::Role(_) => Voice::Plain,
            _ => Voice::Pale,
        };
        let body = shown.is_open.then(|| {
            let rows = self.rows(&shown.rows, |_| voice);
            column(12.).w_full().pt(px(8.)).pr(px(12.)).pb(px(12.)).pl(px(28.)).children(rows)
        });
        div().id(id_of(&shown.item)).w_full().rounded(px(4.)).border_1().border_color(edge(ui)).child(reveals(focus_ring(ui, head))).children(body)
    }

    fn scores(&mut self, name: SharedString, scores: &[&[String; SCORE_COLUMNS.len()]]) -> Div {
        const SEAT: f32 = 110.;
        let ui = self.ui;
        let columns = SCORE_COLUMNS.map(|key| ui.text(key)).to_vec();
        let sheet = Sheet::new("scores", name, columns, SEAT);
        let rows = scores.iter().enumerate().map(|(index, [seat, numbers @ ..])| sheet.widths.row(ui, index, seat, numbers, false));
        let rows = column(0.).w_full().children(rows);
        sheet.draw(ui, rows, self.window, self.cx)
    }
}

/// A row that goes on below, with this space between its parts and its lines.
fn row_of(gap: f32, lines: f32) -> Div {
    div().flex().flex_wrap().min_w_0().w_full().gap_x(px(gap)).gap_y(px(lines))
}

fn id_of(of: &impl std::fmt::Debug) -> SharedString {
    format!("{of:?}").into()
}

fn pale(ui: &Ui, id: impl Into<gpui::ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    note(ui, id, words).text_size(px(MONO))
}

fn draw_error(ui: &Ui, error: Option<&Text>) -> Option<Stateful<Div>> {
    error.map(|reason| banner(ui, "error", Banner::Error, show(ui, reason)))
}

fn draw_button(ui: &Ui, index: usize, shown: &settings::Button) -> impl IntoElement + use<> {
    let action = shown.action.clone();
    let label = show(ui, &shown.label);
    let button: Button = button(ui, ("action", index), shown.look);
    let button = shown.icon.and_then(icon).into_iter().fold(button, |button, icon| button.icon(icon, 12.));
    let button = shown.hint_key.into_iter().fold(button, |button, key| button.title(ui.text(key)));
    let button = button.name(label.clone()).label(label).shrinks().disabled(!shown.is_enabled);
    reveals(button.on_click(ui.act(move |controller| controller.press_org_setting(action.clone()))))
}

/// What is in a list, each with a button that takes it out.
fn draw_entries(ui: &Ui, field: Field, name: SharedString, entries: &[(String, Option<Text>)]) -> impl IntoElement + use<> {
    let entry = |(index, (entry, problem)): (usize, &(String, Option<Text>))| {
        let title = ui.text_with("orgSetRemove", &[("name", entry)]);
        let remove = Button::new(ui, "remove").color(ui.foreground()).icon(Icon::X, 12.).title(title);
        let problem = problem
            .iter()
            .flat_map(|problem| [Icon::AlertTriangle.draw(12., ui.foreground()).into_any_element(), pale(ui, "problem", show(ui, problem)).into_any_element()]);
        row(4.)
            .id(("entry", index))
            .role(Role::ListItem)
            .aria_label(entry.clone())
            .max_w_full()
            .pl(px(8.))
            .pr(px(2.))
            .py(px(1.))
            .rounded(px(4.))
            .border_1()
            .border_color(edge(ui))
            .child(mono(ui, "value", entry.clone()))
            .children(problem)
            .child(reveals(remove.on_click(ui.act(move |controller| controller.remove_org_entry(field, index)))))
    };
    line().id("entries").role(Role::List).aria_label(name).children(entries.iter().enumerate().map(entry))
}
