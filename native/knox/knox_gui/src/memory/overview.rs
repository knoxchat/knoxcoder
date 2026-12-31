// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Overview tab: how healthy the memory is, how much it holds, and what it did last.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px, relative,
    rgb,
};
use knox_view::memory::format::{self, AMBER, TEAL};
use knox_view::memory::overview::{ContextCard, Counted, Cycle, Health, Injected, Level, Levels, Overview, Reviews, Stat, Trends};
use knox_view::state::State;

use super::kit::{
    Kept, SMALL, TEXT, TINY, badge, between, card, card_title, divided, dot, edge, heading, ink, loading, meter, note, pale, said, section, show, tinted,
};
use crate::icons::Icon;
use crate::look::{Look, fade, mix, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, column, input_color, label, row, spinner};

/// From this width on, more cards stand side by side.
pub(super) const WIDE: f32 = 330.;

#[derive(Default)]
pub(super) struct OverviewTab {
    cards: Kept<Option<Overview>>,
}

/// Whether [`Overview::new`] makes the same of both.
fn is_same(before: &State, now: &State) -> bool {
    let (a, b) = (&before.memory.overview, &now.memory.overview);
    a.dashboard == b.dashboard
        && a.context == b.context
        && a.trend == b.trend
        && a.cycle == b.cycle
        && a.reviews == b.reviews
        && a.retention == b.retention
        && before.memory.last_inject == now.memory.last_inject
        && before.memory.sessions.list == now.memory.sessions.list
}

impl OverviewTab {
    pub(super) fn draw(&mut self, ui: &Ui, width: f32) -> AnyElement {
        let memory = &ui.state.memory;
        if memory.overview.is_loading || memory.overview.dashboard.is_none() && memory.is_loading {
            return loading(ui, "overview-loading", 32., Some(ui.text("memoryLoadingDashboard"))).into_any_element();
        }
        let overview = self.cards.get(ui, is_same, |now| Overview::new(memory, now));
        let Some(overview) = overview.as_ref() else { return no_data(ui).into_any_element() };
        // Four words fit side by side only in a wide page.
        let (is_wide, has_room) = (width >= WIDE, width >= super::sessions::SIDE_BY_SIDE);
        let split = div().flex().w_full().gap(px(16.)).when(!is_wide, |split| split.flex_col());
        let half = |card: Stateful<Div>| div().flex_1().min_w_0().child(card);
        column(16.)
            .w_full()
            .child(health(ui, &overview.health, memory.overview.is_consolidating))
            .children(overview.context.as_ref().map(|context| context_card(ui, context, is_wide)))
            .child(stats(ui, "stats", &overview.stats, is_wide))
            .children((!overview.injected.is_empty()).then(|| last_inject(ui, &overview.injected)))
            .children(overview.reviews.as_ref().map(|reviews| review_card(ui, reviews)))
            .children(overview.cycle.as_ref().map(|cycle| cycle_card(ui, cycle, has_room)))
            .children((!overview.graph.is_empty()).then(|| {
                let hint = note(ui, "graph-hint", ui.text("memoryGraphCapLruHint")).mt(px(12.)).text_size(px(TINY));
                section(ui, Icon::Link, "memoryKnowledgeGraphCap").child(stats(ui, "graph", &overview.graph, is_wide)).child(hint)
            }))
            .children(overview.trends.as_ref().map(|trends| trend_card(ui, trends, has_room)))
            .child(tier_card(ui, overview))
            .child(
                split
                    .child(half(counted(ui, Icon::FolderOpen, "memoryCategoryBreakdown", "memoryNoCategoriesYet", &overview.categories, true)))
                    .child(half(counted(ui, Icon::Tag, "memoryEntityTypes", "memoryNoEntitiesYet", &overview.entity_types, false))),
            )
            .children((!overview.issues.is_empty()).then(|| {
                let issue = |(index, text): (usize, &String)| line(("issue", index), dot(AMBER, 8.).mt(px(5.)), text);
                section(ui, Icon::AlertTriangle, "memoryHealthIssues").gap(px(4.)).children(overview.issues.iter().enumerate().map(issue))
            }))
            .children((!overview.recommendations.is_empty()).then(|| {
                let arrow = || div().flex_none().mt(px(3.)).child(Icon::ArrowRight.draw(12., ui.accent()));
                let advice = |(index, text): (usize, &String)| line(("advice", index), arrow(), text);
                section(ui, Icon::Lightbulb, "memoryRecommendations").gap(px(4.)).children(overview.recommendations.iter().enumerate().map(advice))
            }))
            .child(recent_sessions(ui, overview))
            .children(consolidation(ui, overview))
            .child(ages(ui, overview))
            .into_any_element()
    }
}

fn no_data(ui: &Ui) -> impl IntoElement {
    let retry = Button::new(ui, "retry").kind(ButtonKind::Filled).label(ui.text("memoryRetry"));
    column(8.)
        .w_full()
        .items_center()
        .py(px(48.))
        .child(Icon::Brain.draw(28., ui.accent()))
        .child(note(ui, "no-data", ui.text("memoryNoData")).text_size(px(TEXT)))
        .child(retry.on_click(ui.act(|controller| {
            controller.run(|this| async move { this.load_memory_overview(true).await });
        })))
}

fn health(ui: &Ui, health: &Health, is_consolidating: bool) -> impl IntoElement + use<> {
    let color = rgb(health.color);
    let status = format!("{}: {}", ui.text("memorySystemStatus"), ui.text(health.label_key));
    let grade = div()
        .flex()
        .flex_none()
        .size(px(32.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(mix(color, rgb(0x000000), 0.7))
        .text_color(gpui::white())
        .text_size(px(14.))
        .font_weight(FontWeight::BOLD)
        .child(health.grade.clone());
    let refresh =
        Button::new(ui, "refresh").kind(ButtonKind::Outlined).icon(Icon::RefreshCw, 12.).label(ui.text("memoryRefresh")).on_click(ui.act(|controller| {
            controller.run(|this| async move { this.load_memory_overview(false).await });
        }));
    let consolidate = Button::new(ui, "consolidate").kind(ButtonKind::Filled).label(ui.text("memoryConsolidate")).disabled(is_consolidating);
    let consolidate = if is_consolidating { consolidate.picture(spinner(ui, "consolidating", 12.)) } else { consolidate.icon(Icon::Zap, 12.) };
    let consolidate = consolidate.on_click(ui.act(|controller| {
        controller.run(|this| async move { this.consolidate_memory().await });
    }));
    let texts = column(0.).child(said("status", status).text_size(px(TEXT)).font_weight(FontWeight::SEMIBOLD)).child(note(
        ui,
        "health-summary",
        show(ui, &health.summary),
    ));
    row(8.)
        .flex_wrap()
        .justify_between()
        .w_full()
        .p(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(ui.contrast_border().unwrap_or(color))
        .bg(fade(color, 0.06))
        .child(row(12.).child(grade).child(texts))
        .child(row(8.).flex_wrap().child(refresh).child(consolidate))
}

fn mono(look: &Look, text: impl Into<SharedString>) -> Div {
    div().flex_none().font(look.code_font.clone()).child(text.into())
}

/// A number with what it is, for a screen reader in one piece.
fn chip(ui: &Ui, key: &'static str, name: SharedString, value: SharedString, color: gpui::Rgba) -> Stateful<Div> {
    column(2.)
        .id(key)
        .role(gpui::Role::Label)
        .aria_label(format!("{name}: {value}"))
        .flex_none()
        .min_w(px(72.))
        .max_w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(edge(ui))
        .bg(input_color(ui))
        .child(label(name).text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(pale(ui, 0.65)))
        .child(label(value).text_size(px(SMALL)).font_weight(FontWeight::SEMIBOLD).text_color(color))
}

fn context_card(ui: &Ui, context: &ContextCard, is_wide: bool) -> impl IntoElement + use<> {
    let small = |text: SharedString| div().text_size(px(TINY)).text_color(pale(ui, 0.55)).child(text);
    let value =
        |text: &str, size: f32| label(text.to_owned()).text_size(px(size)).font_weight(FontWeight::BOLD).text_color(ui.accent()).line_height(relative(1.2));
    let hero = column(2.)
        .id("addressable")
        .role(gpui::Role::Label)
        .aria_label(format!("{}: {}", ui.text("memoryAddressable"), context.stored))
        .flex_1()
        .pl(px(12.))
        .py(px(4.))
        .border_l_2()
        .border_color(ui.accent())
        .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(pale(ui, 0.65)).child(ui.text("memoryAddressable")))
        .child(value(&context.stored, 22.))
        .child(small(ui.text("memoryAddressableStoredCaption")));
    let bound = context.window.as_ref().map(|window| ui.text_with("memoryContextUseBound", &[("use", &context.used), ("w", window)]));
    let percent = context.usage.as_ref().map(|(_, percent)| mono(ui, percent.clone()));
    let head = between(8.).text_size(px(SMALL)).text_color(pale(ui, 0.7)).child(label(ui.text("memoryContextUseVsWindow"))).children(percent);
    let window = context.window.as_ref().map(|window| small(format!("/ {window}").into()).truncate());
    let name = bound.clone().unwrap_or_else(|| context.used.clone().into());
    let used = column(4.)
        .id("used")
        .role(gpui::Role::Label)
        .aria_label(format!("{}: {name}", ui.text("memoryContextUseVsWindow")))
        .flex_1()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(edge(ui))
        .bg(fade(input_color(ui), 0.6))
        .when_some(bound, |used, bound| used.tooltip(tooltip(bound)))
        .child(head)
        .child(row(4.).items_baseline().child(value(&context.used, 18.).flex_none()).children(window))
        .children(context.usage.as_ref().map(|(bar, _)| meter(ui, bar, 8.)))
        .child(small(ui.text("memoryLastInjectHint")));
    let top = div().flex().w_full().gap(px(12.)).when(!is_wide, |top| top.flex_col()).child(hero).child(used);
    let measures = context.measures.iter().map(|(key, value)| chip(ui, key, ui.text(key), value.clone().into(), ui.foreground()));
    let measures: Vec<_> = measures.collect();
    let groups = [("memoryHierarchyStored", &context.stores, true), ("memoryHierarchyBuffers", &context.buffers, false)];
    let groups: Vec<_> = groups.into_iter().filter_map(|(key, levels, is_store)| Some(level_group(ui, key, levels.as_ref()?, is_store))).collect();
    let strong = |key: &'static str| heading(key, ui.text(key), SMALL).font_weight(FontWeight::MEDIUM).text_color(pale(ui, 0.7));
    let ages = context.ages.as_ref().map(|(total, shares)| {
        let part = |(index, share): (usize, &knox_view::memory::overview::AgeShare)| {
            let text = format!("{} · {}", ui.text(share.label_key), share.tokens);
            div().id(("age", index)).h_full().w(relative(share.bar.share as f32)).bg(rgb(share.bar.color)).tooltip(tooltip(text))
        };
        let bar = div().flex().w_full().h(px(8.)).rounded_full().overflow_hidden().children(shares.iter().enumerate().map(part));
        let item = |share: &knox_view::memory::overview::AgeShare| {
            let name = ui.text(share.label_key);
            let text = mono(ui, share.tokens.clone()).text_color(pale(ui, 0.7));
            row(4.)
                .id(share.label_key)
                .role(gpui::Role::Label)
                .aria_label(format!("{name}: {}", share.tokens))
                .child(dot(share.bar.color, 8.))
                .child(name)
                .child(text)
        };
        let legend = row(12.).flex_wrap().text_size(px(SMALL)).children(shares.iter().map(item));
        let head = between(8.).text_size(px(SMALL)).child(strong("memoryAgeMix")).child(mono(ui, show(ui, total)));
        divided(ui, 6.).child(head).child(bar).child(legend)
    });
    card(ui)
        .child(card_title(ui, Icon::Layers, "memoryEffectiveContext").mb(px(8.)))
        .child(note(ui, "context-hint", ui.text("memoryAddressableDesc")).mb(px(8.)))
        .child(top)
        .children((!measures.is_empty()).then(|| div().flex().flex_wrap().gap(px(6.)).mt(px(12.)).children(measures)))
        .children((!groups.is_empty()).then(|| divided(ui, 12.).child(strong("memoryHierarchyLevels")).children(groups)))
        .children(ages)
}

fn level_group(ui: &Ui, key: &'static str, levels: &Levels, is_store: bool) -> impl IntoElement + use<> {
    let head = between(8.)
        .text_size(px(SMALL))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pale(ui, 0.7))
        .child(said(key, ui.text(key)))
        .child(mono(ui, show(ui, &levels.total)));
    column(6.).w_full().child(head).children(levels.rows.iter().enumerate().map(|(index, level)| level_row(ui, (key, index), level, is_store)))
}

fn level_row(ui: &Ui, id: (&'static str, usize), level: &Level, is_store: bool) -> impl IntoElement + use<> {
    let tokens = show(ui, &level.tokens);
    let (fill, color) =
        if is_store { (fade(ui.primary(), 0.14), ui.accent()) } else { (ui.first(&["badge.background"], 0x4d4d4d), ui.first(&["badge.foreground"], 0xffffff)) };
    let number = div()
        .flex()
        .flex_none()
        .justify_center()
        .min_w(px(26.))
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(fill)
        .text_color(color)
        .text_size(px(TINY))
        .font(ui.code_font.clone())
        .font_weight(FontWeight::BOLD)
        .child(level.id.clone());
    let lifetime = level.lifetime_key.map(|key| div().flex_none().text_size(px(TINY)).text_color(pale(ui, 0.55)).child(ui.text(key)));
    let left = row(6.).child(number).child(label(level.name.clone())).children(lifetime);
    let budget = level.budget.as_ref().map(|(bar, text)| {
        let head = between(8.).text_color(pale(ui, 0.7)).child(ui.text("memoryWorkingMemoryBudget")).child(show(ui, text));
        column(4.).mt(px(4.)).child(head).child(meter(ui, bar, 6.))
    });
    column(4.)
        .id(id)
        .role(gpui::Role::Label)
        .aria_label(format!("{} {}: {tokens}", level.id, level.name))
        .w_full()
        .text_size(px(SMALL))
        .child(between(8.).child(left).child(mono(ui, tokens)))
        .children(level.bar.as_ref().map(|bar| meter(ui, bar, 5.)))
        .children(budget)
}

fn stats(ui: &Ui, id: &'static str, stats: &[Stat], is_wide: bool) -> Stateful<Div> {
    let stat = |stat: &Stat| {
        let name = ui.text(stat.label_key);
        column(4.)
            .id(stat.label_key)
            .role(gpui::Role::Label)
            .aria_label(format!("{name}: {}", stat.value))
            .items_center()
            .px(px(4.))
            .py(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(edge(ui))
            .text_center()
            .children(Icon::lucide(stat.icon).map(|icon| icon.draw(20., ui.foreground())))
            .child(div().whitespace_nowrap().text_size(px(15.)).font_weight(FontWeight::BOLD).text_color(ui.accent()).child(stat.value.clone()))
            .child(div().max_w_full().text_size(px(SMALL)).text_color(pale(ui, 0.6)).child(name))
    };
    let columns = if !is_wide { 2 } else { stats.len().min(4) as u16 };
    div().id(id).grid().grid_cols(columns).gap(px(12.)).w_full().children(stats.iter().map(stat))
}

/// A number above what it counts.
fn metric(ui: &Ui, key: &'static str, value: SharedString, color: gpui::Rgba) -> Stateful<Div> {
    let name = ui.text(key);
    column(0.)
        .id(key)
        .role(gpui::Role::Label)
        .aria_label(format!("{name}: {value}"))
        .items_center()
        .text_center()
        .text_size(px(SMALL))
        .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(color).child(value))
        .child(div().max_w_full().text_color(pale(ui, 0.6)).child(name))
}

fn last_inject(ui: &Ui, injected: &[Injected]) -> impl IntoElement + use<> {
    let row = |(index, item): (usize, &Injected)| {
        let (title, reason) = (show(ui, &item.title), show(ui, &item.reason));
        column(2.)
            .id(("injected", index))
            .role(gpui::Role::Label)
            .aria_label(format!("{title}: {reason}"))
            .w_full()
            .text_size(px(SMALL))
            .child(label(title).font_weight(FontWeight::MEDIUM))
            .child(div().text_color(pale(ui, 0.6)).child(reason))
    };
    section(ui, Icon::Brain, "memoryLastInject").child(column(4.).w_full().children(injected.iter().enumerate().map(row)))
}

fn review_card(ui: &Ui, reviews: &Reviews) -> impl IntoElement + use<> {
    let numbers = div().flex().justify_around().gap(px(12.)).child(metric(ui, "memoryReviewDueCount", reviews.due.clone().into(), ui.accent())).child(metric(
        ui,
        "memoryAvgRetention",
        reviews.retention.clone().into(),
        ui.accent(),
    ));
    let row = |(index, review): (usize, &knox_view::memory::overview::Review)| {
        let category = review.category.as_ref().map(|category| format!("[{category}] ")).unwrap_or_default();
        let title = SharedString::from(format!("{category}{}", review.title));
        let mark = review.is_overdue.then(|| Icon::AlertTriangle.draw(12., ink(ui, AMBER)));
        between(8.)
            .id(("review", index))
            .role(gpui::Role::Label)
            .aria_label(title.clone())
            .text_size(px(SMALL))
            .child(row(4.).children(mark).child(label(title)))
            .children(review.retention.as_ref().map(|retention| mono(ui, retention.clone())))
    };
    let list = if reviews.rows.is_empty() {
        note(ui, "no-review", ui.text("memoryNoReviewDue")).mt(px(8.)).into_any_element()
    } else {
        let head = note(ui, "review-list", ui.text("memoryReviewDueList")).font_weight(FontWeight::MEDIUM);
        divided(ui, 4.).child(head).children(reviews.rows.iter().enumerate().map(row)).into_any_element()
    };
    section(ui, Icon::Brain, "memorySpacedRepetition").child(numbers).child(list)
}

fn cycle_card(ui: &Ui, cycle: &Cycle, is_wide: bool) -> impl IntoElement + use<> {
    let sleeping = cycle.is_sleeping.then(|| tinted(ui, ui.text("memoryCycleSleepActive"), ui.accent()));
    let head = row(8.).flex_wrap().justify_between().w_full().child(note(ui, "cycle", ui.text(cycle.status_key))).children(sleeping);
    let invariant = |(key, is_met): &(&'static str, bool)| {
        let color = ink(ui, if *is_met { format::GREEN } else { format::RED });
        chip(ui, key, ui.text(key), if *is_met { "ok" } else { "fail" }.into(), color)
    };
    let phase = |phase: &knox_view::memory::overview::Phase| {
        let name = format!("φ{} {}", phase.number, ui.text(phase.label_key));
        let count = phase.count.map_or_else(|| "—".to_owned(), |count| count.to_string());
        between(4.)
            .id(phase.label_key)
            .role(gpui::Role::Label)
            .aria_label(format!("{name}: {count}"))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(if phase.is_active || phase.is_last { ui.accent() } else { edge(ui) })
            .when(phase.is_active, |cell| cell.bg(fade(rgb(TEAL), 0.08)))
            .text_size(px(SMALL))
            .child(div().min_w_0().child(name))
            .child(mono(ui, count).text_color(pale(ui, 0.6)))
    };
    section(ui, Icon::RefreshCw, "memoryCyclePhases")
        .gap(px(8.))
        .child(head)
        .child(div().flex().flex_wrap().gap(px(6.)).children(cycle.invariants.iter().map(invariant)))
        .child(div().grid().grid_cols(if is_wide { 4 } else { 2 }).gap(px(6.)).children(cycle.phases.iter().map(phase)))
}

fn trend_card(ui: &Ui, trends: &Trends, is_wide: bool) -> impl IntoElement + use<> {
    let card = section(ui, Icon::BarChart3, "memoryMetricsTrend");
    if trends.cells.is_empty() && trends.period.is_none() {
        return card.child(note(ui, "no-trend", ui.text("memoryNoMetricsSnapshots")));
    }
    let cell = |cell: &knox_view::memory::overview::TrendCell| {
        let detail = cell.detail.as_ref().map(|detail| div().text_color(pale(ui, 0.5)).child(show(ui, detail)));
        metric(ui, cell.label_key, ui.text(cell.trend_key), ink(ui, cell.color)).children(detail)
    };
    let columns = if is_wide { trends.cells.len().clamp(1, 4) as u16 } else { 2 };
    let period = trends.period.as_ref().map(|period| note(ui, "period", show(ui, period)).mt(px(8.)).text_size(px(TINY)).text_center());
    card.child(div().grid().grid_cols(columns).gap(px(12.)).children(trends.cells.iter().map(cell))).children(period)
}

fn tier_card(ui: &Ui, overview: &Overview) -> impl IntoElement + use<> {
    let tier = |tier: &knox_view::memory::overview::TierBar| {
        let name = ui.text(tier.label_key);
        let count = div().flex_none().text_color(pale(ui, 0.7)).child(tier.count.clone());
        let head = between(8.).child(row(6.).child(dot(tier.bar.color, 10.)).child(name.clone()).font_weight(FontWeight::MEDIUM)).child(count);
        column(4.)
            .id(tier.label_key)
            .role(gpui::Role::Label)
            .aria_label(format!("{name}: {}", tier.count))
            .text_size(px(SMALL))
            .child(head)
            .child(meter(ui, &tier.bar, 6.))
    };
    section(ui, Icon::BarChart3, "memoryTierDistribution").child(column(8.).children(overview.tiers.iter().map(tier)))
}

fn counted(ui: &Ui, icon: Icon, title: &'static str, empty: &'static str, counted: &[Counted], has_icons: bool) -> Stateful<Div> {
    let row = |(index, item): (usize, &Counted)| {
        let name = SharedString::from(format::words(&item.name));
        let icon = Icon::lucide(item.icon).filter(|_| has_icons).map(|icon| icon.draw(14., ui.foreground()));
        between(8.)
            .id((title, index))
            .role(gpui::Role::Label)
            .aria_label(format!("{name}: {}", item.count))
            .text_size(px(SMALL))
            .child(row(6.).children(icon).child(label(name)))
            .child(badge(ui, item.count.to_string()))
    };
    let none = counted.is_empty().then(|| note(ui, empty, ui.text(empty)));
    section(ui, icon, title).child(column(6.).children(counted.iter().enumerate().map(row)).children(none))
}

/// A mark and a text that can be long.
fn line(id: (&'static str, usize), mark: Div, text: &str) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Label)
        .aria_label(text.to_owned())
        .flex()
        .items_start()
        .gap(px(8.))
        .text_size(px(SMALL))
        .child(mark)
        .child(div().flex_1().min_w_0().child(text.to_owned()))
}

fn recent_sessions(ui: &Ui, overview: &Overview) -> impl IntoElement + use<> {
    let session = |(index, session): (usize, &knox_view::memory::overview::RecentSession)| {
        let pale = |text: SharedString| div().flex_none().text_color(pale(ui, 0.5)).child(text);
        let (messages, updated) = (show(ui, &session.messages), show(ui, &session.updated));
        between(8.)
            .id(("session", index))
            .role(gpui::Role::Label)
            .aria_label(format!("{}, {messages}, {updated}", session.title))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(edge(ui))
            .text_size(px(SMALL))
            .child(row(8.).flex_1().child(label(session.title.clone()).font_weight(FontWeight::MEDIUM)).child(pale(messages)))
            .child(pale(updated))
    };
    let none = overview.sessions.is_empty().then(|| note(ui, "no-sessions", ui.text("memoryNoSessionsYet")));
    section(ui, Icon::MessageSquare, "memoryRecentSessions").child(column(6.).children(overview.sessions.iter().enumerate().map(session)).children(none))
}

fn consolidation(ui: &Ui, overview: &Overview) -> Option<Stateful<Div>> {
    let stats = overview.consolidation.as_ref()?;
    let last_run = stats.last_run.as_ref().map_or_else(|| "—".into(), |last| show(ui, last));
    let duration = stats.duration.clone().unwrap_or_else(|| "—".into());
    let numbers = div()
        .grid()
        .grid_cols(3)
        .gap(px(12.))
        .child(metric(ui, "memoryTotalRuns", stats.runs.clone().into(), ui.accent()))
        .child(metric(ui, "memoryLastRun", last_run, ui.accent()))
        .child(metric(ui, "memoryAvgDuration", duration.into(), ui.accent()));
    let step = |(index, (name, count)): (usize, &(String, u64))| {
        between(8.)
            .id(("step", index))
            .role(gpui::Role::Label)
            .aria_label(format!("{name}: {count}"))
            .text_size(px(SMALL))
            .child(label(name.clone()))
            .child(div().flex_none().child(count.to_string()))
    };
    let steps = (!stats.steps.is_empty()).then(|| divided(ui, 4.).children(stats.steps.iter().enumerate().map(step)));
    Some(section(ui, Icon::Zap, "memoryConsolidationStats").child(numbers).children(steps))
}

fn ages(ui: &Ui, overview: &Overview) -> impl IntoElement + use<> {
    let age = |key: &'static str, text| said(key, format!("{}: {}", ui.text(key), show(ui, text)));
    row(8.)
        .flex_wrap()
        .justify_between()
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(edge(ui))
        .text_size(px(SMALL))
        .text_color(pale(ui, 0.6))
        .child(age("memoryOldest", &overview.oldest))
        .child(age("memoryNewest", &overview.newest))
}
