// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memories tab: search, filters, selecting several rows, and the rows themselves.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    accesskit::Toggled, div, px, relative,
};
use knox_types::protocol::brain::{MemoryRow, MemoryTier};
use knox_view::controller::Controller;
use knox_view::memory::browse::{self, ExportFormat, PinFilter, SortBy};
use knox_view::memory::format;
use knox_view::memory::recipes::Action;
use knox_view::state::State;
use knox_view::state::memory::Selected;

use super::Memory;
use super::fields::FieldId;
use super::kit::{
    Kept, SMALL, TEXT, TINY, Tone, badge, banner, between, choice, close_button, edge, heading, ink, loading, nothing, or_all, pale, said, show, tinted,
};
use super::overview::WIDE;
use crate::icons::Icon;
use crate::look::fade;
use crate::rich_text::{Keys, selectable};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Control, Rows, check, check_all, column, input_color, label, reveals, row, spinner};

/// Letters of a memory that a closed row shows.
const SNIPPET: usize = 96;
/// Of a closed row, as far as the scrollbar knows.
const ROW_HEIGHT: f32 = 66.;

const TIERS: [MemoryTier; 5] = [MemoryTier::Active, MemoryTier::Hot, MemoryTier::Warm, MemoryTier::Cold, MemoryTier::Frozen];

/// A line of the list.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    /// Above the memories of one age, with their number.
    Head(browse::Age, usize),
    /// By its place in the state.
    Memory(usize),
}

/// The list for what the user searches, filters and sorts.
#[derive(Default)]
struct List {
    lines: Arc<Vec<Line>>,
    count: usize,
    categories: Vec<String>,
}

pub(super) struct BrowserTab {
    list: Kept<List>,
    rows: Rows,
    /// What the list was searched and filtered for. Another one starts at its top.
    of: browse::MemoryFilter,
}

impl Default for BrowserTab {
    fn default() -> Self {
        Self { list: Kept::default(), rows: Rows::of_height(ROW_HEIGHT), of: browse::MemoryFilter::default() }
    }
}

fn is_same(before: &State, now: &State) -> bool {
    let (a, b) = (&before.memory.browser, &now.memory.browser);
    a.filter == b.filter && a.searched == b.searched && (Arc::ptr_eq(&a.memories, &b.memories) || a.memories == b.memories)
}

impl List {
    fn new(state: &State, now: i64) -> Self {
        let browser = &state.memory.browser;
        let places: HashMap<i64, usize> = browser.memories.iter().enumerate().map(|(place, row)| (row.id, place)).collect();
        let shown = browser.visible();
        let line = |row: &&MemoryRow| Line::Memory(places[&row.id]);
        let lines = if browser.filter.sort == SortBy::Recent {
            let groups = browse::by_age(&shown, now).into_iter();
            groups.flat_map(|(age, rows)| [Line::Head(age, rows.len())].into_iter().chain(rows.iter().map(line).collect::<Vec<_>>())).collect()
        } else {
            shown.iter().map(line).collect()
        };
        Self { lines: Arc::new(lines), count: shown.len(), categories: browse::categories(&browser.memories).into_iter().map(str::to_owned).collect() }
    }
}

impl Memory {
    pub(super) fn draw_browser(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.memory.browser;
        let list = self.browser.list.get(ui, is_same, |now| List::new(&ui.state, now));
        let error = state.error.as_ref().map(|error| {
            let close = close_button(ui, "close-error").on_click(ui.act(|controller| controller.dismiss_memory_error()));
            banner(ui, "memory-error", Icon::X, show(ui, error), Tone::Bad).child(close)
        });
        let notice = state.notice.as_ref().map(|notice| banner(ui, "memory-notice", Icon::Check, show(ui, notice), Tone::Info));
        let search = self.fields.search(ui, FieldId::Memories, "memorySearchPlaceholder", &state.filter.query, window, cx);
        let select_all = (state.selection.is_some() && list.count > 0).then(|| select_all(ui, state.selected()));
        let head = column(12.)
            .flex_none()
            .w_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(8.))
            .children(error)
            .children(notice)
            .child(search)
            .child(filters(ui, &list.categories))
            .child(toolbar(ui, list.count, self.width.get() >= WIDE))
            .children(select_all);
        let body = if state.is_loading {
            loading(ui, "memories-loading", 24., None).into_any_element()
        } else if list.count == 0 {
            let more = state.has_more.then(|| load_more(ui, "more", state.is_loading_more, load_more_memories));
            column(8.).items_center().child(nothing(ui, "no-memories", ui.text(state.filter.empty_key()))).children(more).into_any_element()
        } else {
            self.draw_memories(ui, &list, cx)
        };
        column(0.).size_full().child(head).child(body).into_any_element()
    }

    fn draw_memories(&mut self, ui: &Ui, list: &List, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.memory.browser;
        let starts_over = self.browser.of != state.filter;
        if starts_over {
            self.browser.of = state.filter.clone();
        }
        self.browser.rows.set(&list.lines, usize::from(state.has_more), starts_over);
        let (ui_of_row, lines) = (ui.clone(), list.lines.clone());
        let draw = cx.processor(move |_: &mut KnoxView, index: usize, window, cx| {
            let ui = &ui_of_row;
            let line = match lines.get(index) {
                Some(Line::Head(age, count)) => group_head(ui, *age, *count).into_any_element(),
                Some(Line::Memory(place)) => match ui.state.memory.browser.memories.get(*place) {
                    Some(memory) => draw_row(ui, index, memory, window, cx).into_any_element(),
                    None => div().into_any_element(),
                },
                None => {
                    let more = load_more(ui, "more", ui.state.memory.browser.is_loading_more, load_more_memories);
                    div().flex().justify_center().py(px(8.)).child(more).into_any_element()
                }
            };
            div().id(("line", index)).w_full().px(px(16.)).pb(px(8.)).child(line).into_any_element()
        });
        let name = format!("{} {}", list.count, ui.text("memoryMemoriesFound"));
        self.browser.rows.draw(ui, "memories", draw).role(Role::List).aria_label(name).into_any_element()
    }
}

fn load_more_memories(controller: &Arc<Controller>) {
    controller.run(|this| async move { this.load_memories(true).await });
}

/// The button below a list that has more.
pub(super) fn load_more(ui: &Ui, id: &'static str, is_loading: bool, load: impl Fn(&Arc<Controller>) + 'static) -> Button {
    let button = Button::new(ui, id).kind(ButtonKind::Outlined).label(ui.text("memoryLoadMore")).disabled(is_loading).on_click(ui.act(load));
    if is_loading { button.picture(spinner(ui, "loading-more", 12.)) } else { button.icon(Icon::ChevronDown, 14.) }
}

fn filters(ui: &Ui, categories: &[String]) -> impl IntoElement + use<> {
    let filter = &ui.state.memory.browser.filter;
    let categories = or_all(ui, "memoryAllCategories", categories.iter().map(|category| (category.clone(), category.clone().into())));
    let tiers = or_all(ui, "memoryAllTiers", TIERS.map(|tier| (tier, ui.text(format::tier_key(tier)))));
    let pins = PinFilter::ALL.map(|pin| (pin, ui.text(pin.label_key()))).into();
    let sorts = SortBy::ALL.map(|sort| (sort, ui.text(sort.label_key()))).into();
    row(8.)
        .flex_wrap()
        .w_full()
        .child(choice(ui, "category", ui.text("memoryAllCategories"), categories, &filter.category, false, |controller, category| {
            controller.filter_memories(|filter| filter.category = category);
        }))
        .child(choice(ui, "tier", ui.text("memoryAllTiers"), tiers, &filter.tier, false, |controller, tier| {
            controller.filter_memories(|filter| filter.tier = tier);
        }))
        .child(choice(ui, "pins", ui.text("memoryAllPins"), pins, &filter.pinned, false, |controller, pinned| {
            controller.filter_memories(|filter| filter.pinned = pinned);
        }))
        .child(choice(ui, "sort", ui.text("memorySortRecent"), sorts, &filter.sort, false, |controller, sort| {
            controller.filter_memories(|filter| filter.sort = sort);
        }))
}

fn toolbar(ui: &Ui, count: usize, is_wide: bool) -> impl IntoElement + use<> {
    let state = &ui.state.memory.browser;
    let selected = state.selection.as_ref().map_or(0, |selection| selection.len());
    let button = |id: &'static str, icon: Icon, text: SharedString, title: &'static str| {
        Button::new(ui, id).kind(ButtonKind::Outlined).icon(icon, 12.).label(text.clone()).name(text).title(ui.text(title))
    };
    // Without its text where there is little room.
    let short = |id: &'static str, icon: Icon, text: &'static str, title: &'static str| {
        let short = Button::new(ui, id).kind(ButtonKind::Outlined).icon(icon, 12.).title(ui.text(title));
        if is_wide { short.label(ui.text(text)).name(ui.text(text)) } else { short }
    };
    let (is_none, is_busy) = (selected == 0, state.is_busy);
    let tools = if state.selection.is_none() {
        vec![
            button("create", Icon::Plus, ui.text("memoryCreate"), "memoryCreateTitle").on_click(ui.act(|controller| controller.create_memory())),
            button("select", Icon::CheckSquare, ui.text("select"), "memorySelectMultiple").on_click(ui.act(|controller| controller.start_selecting_memories())),
        ]
    } else {
        let pin = |pinned: bool| {
            ui.act(move |controller| {
                controller.run(move |this| async move { this.pin_selected_memories(pinned).await });
            })
        };
        let export = |format: ExportFormat| ui.act(move |controller| controller.copy_selected_memories(format));
        let (red, count) = (ink(ui, format::RED), ui.text_with("deleteCount", &[("count", &selected)]));
        let delete = Button::new(ui, "delete-selected").kind(ButtonKind::Outlined).color(red).icon(Icon::Trash2, 12.);
        vec![
            button("select-all", Icon::CheckSquare, ui.text("selectAll"), "memorySelectAllMemories")
                .on_click(ui.act(|controller| controller.select_all_memories())),
            button("clear", Icon::Square, ui.text("clear"), "clearAllSelections").on_click(ui.act(|controller| controller.clear_memory_selection())),
            short("pin-selected", Icon::Pin, "memoryPin", "memoryPinSelected").disabled(is_none || is_busy).on_click(pin(true)),
            short("unpin-selected", Icon::PinOff, "memoryUnpin", "memoryUnpinSelected").disabled(is_none || is_busy).on_click(pin(false)),
            button("json", Icon::FileJson, "JSON".into(), "memoryExportSelectedJson")
                .name(ui.text("memoryExportSelectedJson"))
                .disabled(is_none)
                .on_click(export(ExportFormat::Json)),
            button("markdown", Icon::Copy, "MD".into(), "memoryExportSelectedMarkdown")
                .name(ui.text("memoryExportSelectedMarkdown"))
                .disabled(is_none)
                .on_click(export(ExportFormat::Markdown)),
            short("archive-selected", Icon::Archive, "memoryArchive", "memoryArchiveSelected").disabled(is_none || is_busy).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.archive_selected_memories().await });
            })),
            delete
                .label(count.clone())
                .name(count)
                .title(ui.text("memoryDeleteSelected"))
                .disabled(is_none || is_busy)
                .on_click(ui.act(|controller| controller.ask_to_delete_selected_memories())),
            button("exit", Icon::X, ui.text("exit"), "exitSelectionMode").on_click(ui.act(|controller| controller.stop_selecting_memories())),
        ]
    };
    let badge = (selected > 0).then(|| {
        let text = ui.text_with("selectedCount", &[("count", &selected)]);
        badge(ui, text.clone()).id("selected").role(Role::Status).aria_label(text)
    });
    let found = said("found", format!("{count} {}", ui.text("memoryMemoriesFound"))).text_color(pale(ui, 0.7));
    row(8.)
        .flex_wrap()
        .justify_between()
        .w_full()
        .pb(px(8.))
        .border_b_1()
        .border_color(edge(ui))
        .text_size(px(SMALL))
        .child(row(8.).flex_none().children(badge).child(found))
        .child(row(4.).flex_wrap().children(tools))
}

fn select_all(ui: &Ui, selected: Selected) -> impl IntoElement + use<> {
    let text = ui.text(if selected == Selected::All { "clear" } else { "selectAll" });
    let state = match selected {
        Selected::None => Toggled::False,
        Selected::Some => Toggled::Mixed,
        Selected::All => Toggled::True,
    };
    check_all(ui, "all", text.clone(), state)
        .flex_none()
        .w_full()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(4.))
        .border_color(edge(ui))
        .bg(input_color(ui))
        .text_size(px(SMALL))
        .on_click(ui.act(|controller| controller.toggle_all_memories()))
        .child(text)
}

fn group_head(ui: &Ui, age: browse::Age, count: usize) -> impl IntoElement + use<> {
    let count = ui.text_with("itemsCount", &[("count", &count)]);
    between(8.)
        .pt(px(4.))
        .text_color(pale(ui, 0.7))
        .child(heading("age", ui.text(age.label_key()), SMALL))
        .child(said("count", count).flex_none().text_size(px(TINY)))
}

fn row_actions(ui: &Ui, memory: &MemoryRow) -> Vec<Button> {
    let id = memory.id;
    let button = |name: &'static str, icon: Icon, title: &'static str| Button::new(ui, name).color(ui.foreground()).icon(icon, 12.).title(ui.text(title));
    let is_pinned = memory.pinned;
    let (icon, title) = if is_pinned { (Icon::PinOff, "memoryUnpin") } else { (Icon::Pin, "memoryPin") };
    let pin = if is_pinned { Button::new(ui, "pin").icon(icon, 12.).title(ui.text(title)) } else { button("pin", icon, title) };
    let replay = ui.state.recipes.linked(&memory.content).map(|recipe| {
        let recipe = recipe.item.id.clone();
        button("replay", Icon::RotateCw, "memoryRecipeReplayFromMemory")
            .on_click(ui.act(move |controller| controller.run_recipe_action(&recipe, Action::Replay)))
    });
    let mut buttons = vec![
        pin.on_click(ui.act(move |controller| {
            controller.run(move |this| async move { this.pin_memory(id, !is_pinned).await });
        })),
        button("edit", Icon::SquarePen, "memoryEdit").on_click(ui.act(move |controller| controller.edit_memory(id))),
        button("mismatch", Icon::ThumbsDown, "memoryNotRelevant").on_click(ui.act(move |controller| {
            controller.run(move |this| async move { this.mismatch_memory(id).await });
        })),
        button("archive", Icon::Archive, "memoryArchive").on_click(ui.act(move |controller| {
            controller.run(move |this| async move { this.archive_memory(id).await });
        })),
        button("forget", Icon::X, "memoryForget").color(ink(ui, format::RED)).on_click(ui.act(move |controller| controller.ask_to_delete_memory(id))),
    ];
    buttons.extend(replay);
    buttons
}

fn draw_row(ui: &Ui, index: usize, memory: &MemoryRow, window: &mut Window, cx: &mut App) -> Control {
    let state = &ui.state.memory.browser;
    let id = memory.id;
    let is_selecting = state.selection.is_some();
    let is_selected = state.is_selected(id);
    let is_open = state.expanded == Some(id) && !is_selecting;
    let title = SharedString::from(memory.title.clone());
    let category = memory.category.as_deref().filter(|category| !category.is_empty());
    // Here a context of the project is a folder, which it is not in the overview.
    let icon = if category == Some("project_context") {
        Icon::Folder
    } else {
        Icon::lucide(format::category_icon(category.unwrap_or_default())).unwrap_or(Icon::File)
    };
    let controller = ui.controller.clone();
    let tick = is_selecting.then(|| {
        let controller = controller.clone();
        check(ui, "tick", ui.text_with("memorySelectRow", &[("title", &title)]), is_selected, false).flex_none().on_click(move |event, _, cx| {
            cx.stop_propagation();
            controller.click_memory(id, event.modifiers().shift);
        })
    });
    let tier = memory.tier.map(|tier| tinted(ui, ui.text(format::tier_key(tier)), ink(ui, format::tier_color(tier))));
    let pin = memory.pinned.then(|| Icon::Pin.draw(11., ui.accent()));
    let head = row(8.)
        .w_full()
        .children(tick)
        .child(icon.draw(14., ui.foreground()))
        .children(category.map(|category| badge(ui, category.to_owned())))
        .children(tier)
        .children(pin)
        .child(label(title.clone()).flex_1().text_size(px(14.)).font_weight(FontWeight::MEDIUM));
    let injected = browse::injected_last_turn(id, &ui.state.memory.last_inject).map(|reason| {
        let reason = show(ui, &reason);
        said("injected", reason).mt(px(2.)).pl(px(24.)).text_size(px(SMALL)).text_color(pale(ui, 0.6))
    });
    let content = if is_open {
        details(ui, index, memory).into_any_element()
    } else {
        let text = if memory.content.is_empty() { &memory.title } else { &memory.content };
        label(format::snippet(text, SNIPPET)).mt(px(4.)).pl(px(24.)).text_size(px(SMALL)).text_color(pale(ui, 0.6)).into_any_element()
    };
    let actions = (!is_selecting).then(|| {
        // The buttons show under the mouse, and while the keyboard is on one of them.
        let focus = window.use_keyed_state(("actions", id as u64), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let is_near = focus.contains_focused(window, cx);
        row(2.)
            .id("actions")
            .track_focus(&focus)
            .absolute()
            .top(px(7.))
            .right(px(6.))
            .h(px(28.))
            .px(px(4.))
            .rounded(px(6.))
            .bg(ui.first(&["editorWidget.background", "editor.background"], 0x202020))
            .when(!is_near, |actions| actions.opacity(0.).group_hover("memory", |style| style.opacity(1.)))
            .children(row_actions(ui, memory))
    });
    let (hover, ring) = (fade(ui.foreground(), 0.03), ui.first(&["focusBorder"], 0x159994));
    let clicked = controller;
    reveals(div().id(("memory", id as u64)))
        .group("memory")
        .role(Role::ListItem)
        .aria_label(title)
        .when(!is_selecting, |row| row.aria_expanded(is_open))
        .when(is_selecting, |row| row.aria_selected(is_selected))
        .tab_index(0)
        .relative()
        .w_full()
        .p(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(if is_selected { ui.accent() } else { edge(ui) })
        .when(is_selected, |row| row.bg(fade(ui.primary(), 0.08)))
        .hover(move |style| style.bg(hover))
        .focus_visible(move |style| style.border_color(ring))
        .cursor_pointer()
        .on_click(move |event, _, cx| {
            cx.stop_propagation();
            clicked.click_memory(id, event.modifiers().shift);
        })
        .child(head)
        .children(injected)
        .child(content)
        .children(actions)
}

/// All of an opened memory, as it is stored.
fn details(ui: &Ui, index: usize, memory: &MemoryRow) -> Div {
    let mut keys = Keys::of_row(index);
    let content = selectable(keys.next(), memory.content.clone(), gpui::font(ui.font.clone()), SMALL, 18., pale(ui, 0.8), &ui.selection);
    let detail = |(key, value): (&'static str, knox_view::text::Text)| said(key, format!("{}: {}", ui.text(key), show(ui, &value))).flex_none();
    let facts = row(12.)
        .gap_y(px(2.))
        .flex_wrap()
        .text_size(px(SMALL))
        .text_color(pale(ui, 0.6))
        .children(browse::details(memory, ui.language).into_iter().map(detail));
    let words: Vec<_> = browse::keywords(memory).into_iter().filter(|word| !word.is_empty()).map(|word| badge(ui, word.to_owned())).collect();
    column(8.)
        .w_full()
        .mt(px(8.))
        .pt(px(8.))
        .border_t_1()
        .border_color(edge(ui))
        .text_size(px(TEXT))
        // A click on the text selects it, and does not close the row.
        .child(div().id("content").w_full().line_height(relative(1.5)).on_click(|_, _, cx| cx.stop_propagation()).child(content))
        .child(facts)
        .children((!words.is_empty()).then(|| row(4.).flex_wrap().children(words)))
}
