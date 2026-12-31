// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Numbers and charts about the checkpoints (`checkpoints/dashboard.ts`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseMoveEvent, ParentElement, Pixels, Rgba, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, rgb,
};
use knox_view::checkpoints::dashboard::{AiSession, CHART_HEIGHT, Card, Chart, ChartKind, Dashboard, DashboardTab, Restoration};
use knox_view::checkpoints::share::Outcome;

use super::Checkpoints;
use super::kit::{Hue, Rows, TabItem, TabStyle, Tabs, card, chip, heading, note, show, tabs, waiting};
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Said, ScrollArea, column, label, row, scrolls};

const TIP_WIDTH: f32 = 140.;
const TIP_HEIGHT: f32 = 48.;

/// Where the mouse is on the chart that shows.
#[derive(Clone, Copy, PartialEq)]
struct Pointed {
    kind: ChartKind,
    day: usize,
    y: f32,
}

#[derive(Default)]
pub(super) struct DashboardPage {
    restorations: Rows,
    pointed: Option<Pointed>,
    /// Of the chart, as of the last frame.
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

fn color_of(kind: ChartKind, look: &Look) -> Rgba {
    let (dark, light) = match kind {
        ChartKind::Created => (0xc4b5fd, 0x7c3aed),
        ChartKind::Storage => (0x38bdf8, 0x0284c7),
    };
    rgb(if look.kind.is_light() { light } else { dark })
}

impl Checkpoints {
    pub(super) fn draw_dashboard(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.checkpoints;
        if state.is_dashboard_loading {
            return waiting(ui, "dashboard-loading", ui.text("checkpointDashboard.loading"));
        }
        let Some(data) = &state.dashboard else {
            return note(ui, "no-data", ui.text("checkpointDashboard.noData"))
                .role(Role::Status)
                .p(px(24.))
                .text_center()
                .text_size(px(13.))
                .into_any_element();
        };
        let is_wide = self.width - 24. >= 420.;
        let bar = Tabs {
            id: "dashboard-tabs",
            name: ui.text("checkpointDashboard.title"),
            items: DashboardTab::ALL.into_iter().map(|tab| TabItem::new(tab, None, ui.text(tab.label_key()))).collect(),
            current: state.dashboard_tab,
            style: TabStyle { shows_labels: true, is_even: is_wide, size: if is_wide { 12. } else { 11. } },
        };
        let bar = tabs(ui, bar, |controller, tab| controller.set_dashboard_tab(tab), window, cx);
        let title =
            row(6.).flex_none().child(Icon::BarChart3.draw(16., ui.foreground())).child(heading("dashboard-title", ui.text("checkpointDashboard.title"), 15.));
        let width = self.width - 24.;
        let page = match state.dashboard_tab {
            DashboardTab::Overview => self.draw_overview(ui, data, width),
            DashboardTab::Storage => self.draw_storage(ui, data, width),
            DashboardTab::Activity => self.draw_restorations(ui, data),
            DashboardTab::Ai => draw_ai(ui, data, width),
        };
        column(12.).size_full().p(px(12.)).child(title).child(bar).child(page).into_any_element()
    }

    fn draw_overview(&self, ui: &Ui, data: &Dashboard, width: f32) -> AnyElement {
        let head = |days: Option<Div>| row(8.).justify_between().child(part_title(ui, Icon::BarChart3, "checkpointDashboard.creationFrequency")).children(days);
        let chart = match &data.created {
            None => column(8.).child(head(None)).child(nothing(ui, "checkpointDashboard.noData")),
            Some(chart) => {
                let total = show(ui, &data.created_label);
                let total = note(ui, "created-total", total).text_size(px(12.)).text_center();
                let chart_card = card(ui).p(px(8.)).child(self.draw_chart(ui, chart, "checkpointDashboard.creationFrequency", width - 18.)).child(total);
                column(8.).child(head(Some(days(ui, chart)))).child(chart_card)
            }
        };
        page(ui, "overview").child(cards(ui, &data.overview, 2, width)).child(chart).into_any_element()
    }

    fn draw_storage(&self, ui: &Ui, data: &Dashboard, width: f32) -> AnyElement {
        let trend = data.storage_trend.as_ref().map(|chart| {
            let name = ui.text("checkpointDashboard.storageTrend");
            let head = row(8.).justify_between().px(px(4.)).pb(px(6.)).text_size(px(12.)).child(label(name)).child(days(ui, chart));
            card(ui).p(px(8.)).child(head).child(self.draw_chart(ui, chart, "checkpointDashboard.storageTrend", width - 18.))
        });
        page(ui, "storage")
            .child(part_title(ui, Icon::HardDrive, "checkpointDashboard.storageUsage"))
            .child(cards(ui, &data.storage, 2, width))
            .children(trend)
            .into_any_element()
    }

    fn draw_chart(&self, ui: &Ui, chart: &Chart, title: &str, width: f32) -> impl IntoElement + use<> {
        let (kind, plot) = (chart.kind, chart.plot(width));
        let (color, faint) = (color_of(kind, ui), fade(ui.muted(), 0.2));
        let pointed = self.dashboard.pointed.filter(|pointed| pointed.kind == kind && pointed.day < chart.len());
        let lines = chart.lines(&plot).into_iter().enumerate().flat_map(|(index, (y, text))| {
            let line = div().absolute().left(px(plot.left)).top(px(y)).w(px(plot.right - plot.left)).h(px(1.)).bg(faint);
            let text = div().absolute().left_0().top(px(y - 7.)).w(px(plot.left - 6.)).text_right().line_height(px(14.)).child(label(text));
            [line.id(("line", index)).into_any_element(), text.into_any_element()]
        });
        let bars = (0..chart.len())
            .filter_map(|day| chart.bar(&plot, day))
            .map(|bar| div().absolute().left(px(bar.x)).top(px(bar.y)).w(px(bar.width)).h(px(bar.height)).bg(color));
        const LABEL: f32 = 40.;
        let labels = chart.labels(&plot).map(|(x, text)| {
            div().absolute().left(px(x - LABEL / 2.)).top(px(plot.bottom + 8.)).w(px(LABEL)).text_center().line_height(px(14.)).child(text.to_owned())
        });
        let mark = pointed.map(|Pointed { day, .. }| {
            let left = plot.left + day as f32 * plot.band;
            div().absolute().left(px(left)).top(px(plot.top)).w(px(plot.band)).h(px(plot.bottom - plot.top)).bg(fade(ui.foreground(), 0.06))
        });
        let tip = pointed.and_then(|Pointed { day, y, .. }| {
            let (name, series, value) = chart.tooltip(day)?;
            let (x, y) = plot.tooltip(day, y, TIP_WIDTH, TIP_HEIGHT);
            let line = row(6.)
                .children((kind == ChartKind::Created).then(|| div().flex_none().size(px(8.)).rounded(px(2.)).bg(color)))
                .child(label(ui.text(series)).flex_1().text_color(ui.muted()))
                .children(value.map(|value| div().flex_none().font_weight(FontWeight::MEDIUM).child(value)));
            Some(
                column(4.)
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(TIP_WIDTH))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(ui.border())
                    .bg(ui.first(&["editorHoverWidget.background", "editor.background"], 0x202020))
                    .text_color(ui.foreground())
                    .shadow_md()
                    .child(div().font_weight(FontWeight::MEDIUM).child(name.to_owned()))
                    .child(line),
            )
        });
        let point = |pointed: Option<Pointed>| {
            move |view: &mut KnoxView, cx: &mut Context<KnoxView>| {
                if view.checkpoints.dashboard.pointed != pointed {
                    view.checkpoints.dashboard.pointed = pointed;
                    cx.notify();
                }
            }
        };
        let (bounds, held) = (self.dashboard.bounds.clone(), self.dashboard.bounds.clone());
        let (moved, left) = (ui.view.clone(), ui.view.clone());
        div()
            .id("chart")
            .role(Role::Image)
            .aria_label(ui.text(title))
            .relative()
            .w_full()
            .h(px(CHART_HEIGHT - 20.))
            .text_size(px(10.))
            .text_color(ui.muted())
            .on_mouse_move(move |event: &MouseMoveEvent, _: &mut Window, cx: &mut App| {
                let at = event.position - bounds.get().origin;
                let y = f32::from(at.y);
                let hit = plot.hit(at.x.into(), y).map(|day| Pointed { kind, day, y });
                // An error means that the view has closed.
                _ = moved.update(cx, point(hit));
            })
            .on_hover(move |is_hovered, _, cx| {
                if !is_hovered {
                    _ = left.update(cx, point(None));
                }
            })
            .child(canvas(move |bounds, _, _| held.set(bounds), |_, (), _, _| ()).absolute().inset_0())
            .children(lines)
            .children(mark)
            .children(bars)
            .children(labels)
            .children(tip)
    }

    fn draw_restorations(&mut self, ui: &Ui, data: &Dashboard) -> AnyElement {
        let (rate, tone) = &data.success;
        let rate = format!("{rate} {}", ui.text("checkpointDashboard.successRate"));
        let total = format!("{} {}", data.restorations.len(), ui.text("checkpointDashboard.totalEvents"));
        let meta = row(8.)
            .flex_none()
            .flex_wrap()
            .child(chip(ui, rate.clone(), (*tone).into()).text_size(px(11.)).said("success-rate", rate))
            .child(note(ui, "total-events", total).text_size(px(12.)));
        let page = column(10.).flex_1().min_h_0().w_full().child(part_title(ui, Icon::Activity, "checkpointDashboard.restorations")).child(meta);
        if data.restorations.is_empty() {
            return page.child(nothing(ui, "checkpointDashboard.noRestorations")).into_any_element();
        }
        self.dashboard.restorations.set_count(data.restorations.len(), false);
        let own = ui.clone();
        let draw = move |index: usize, _: &mut Window, _: &mut App| {
            let restoration = own.state.checkpoints.dashboard.as_ref().and_then(|data| data.restorations.get(index));
            restoration.map_or_else(|| div().into_any_element(), |restoration| draw_restoration(&own, index, restoration).into_any_element())
        };
        let list = self.dashboard.restorations.draw(ui, "restorations", draw).role(Role::List).aria_label(ui.text("checkpointDashboard.restorations"));
        page.child(list).into_any_element()
    }
}

fn page(ui: &Ui, id: &'static str) -> ScrollArea {
    // The bar is beside the cards, in the edge of the page.
    scrolls(ui, id).flex().flex_col().gap(px(12.)).flex_1().min_h_0().mr(px(-10.)).pr(px(10.))
}

fn part_title(ui: &Ui, icon: Icon, key: &str) -> Div {
    row(6.).flex_none().min_w_0().child(icon.draw(16., ui.foreground())).child(heading("part", ui.text(key), 13.))
}

fn days(ui: &Ui, chart: &Chart) -> Div {
    chip(ui, show(ui, &chart.days_label()), Hue::Purple).rounded_full()
}

fn nothing(ui: &Ui, key: &str) -> Div {
    card(ui).p(px(20.)).text_center().text_size(px(13.)).child(note(ui, "nothing", ui.text(key)).role(Role::Status))
}

/// Cards beside each other, as many as `columns` where there is room.
fn cards(ui: &Ui, cards: &[Card], columns: usize, width: f32) -> Div {
    let columns = if width >= 380. { columns } else { 1 };
    let rows = cards.chunks(columns).map(|part| div().flex().gap(px(8.)).w_full().children(part.iter().map(|card| draw_card(ui, card))));
    column(8.).flex_none().w_full().children(rows)
}

fn draw_card(ui: &Ui, shown: &Card) -> impl IntoElement + use<> {
    let name = ui.text(shown.label_key);
    let hint = shown.hint.as_ref().map(|hint| show(ui, hint));
    let told = [Some(name.clone()), Some(shown.value.clone().into()), hint.clone()].into_iter().flatten().collect::<Vec<SharedString>>().join(", ");
    let text = column(2.)
        .flex_1()
        .min_w_0()
        .child(div().child(name.clone()).text_size(px(11.)).text_color(ui.muted()))
        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(shown.value.clone()))
        .children(hint.map(|hint| div().text_size(px(11.)).text_color(ui.muted()).child(hint)));
    let picture =
        Icon::lucide(shown.icon).map(|icon| div().flex_none().p(px(6.)).rounded(px(6.)).bg(fade(ui.primary(), 0.12)).child(icon.draw(16., ui.accent())));
    card(ui).said(shown.label_key, told).flex().flex_1().items_start().gap(px(10.)).p(px(10.)).tooltip(tooltip(name)).children(picture).child(text)
}

fn draw_restoration(ui: &Ui, index: usize, shown: &Restoration) -> Div {
    let (icon, hue) = if shown.is_success { (Icon::CircleCheckBig, Hue::Green) } else { (Icon::CircleX, Hue::Red) };
    let files = format!("{} {}", shown.files, ui.text("checkpointDashboard.files"));
    let outcome = if shown.is_success { Outcome::Ok } else { Outcome::Fail }.label();
    let line = card(ui)
        .id(("restoration", index))
        .role(Role::ListItem)
        .aria_label(format!("{outcome}, {}, {files}, {}", shown.checkpoint, shown.duration))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(7.))
        .text_size(px(12.))
        .child(icon.draw(16., hue.color(ui)))
        .child(label(shown.checkpoint.clone()).flex_1().font(ui.code_font.clone()))
        .child(div().flex_none().text_color(ui.muted()).child(files))
        .child(div().flex_none().text_color(ui.muted()).child(shown.duration.clone()));
    div().w_full().pb(px(6.)).child(line)
}

fn draw_ai(ui: &Ui, data: &Dashboard, width: f32) -> AnyElement {
    let recipes = data.recipes.as_ref().map(|recipes| {
        column(8.)
            .child(cards(ui, &recipes.main, 3, width))
            .children(recipes.more.as_ref().map(|more| cards(ui, more, 3, width)))
            .children(recipes.scope.as_ref().map(|scope| note(ui, "recipe-scope", show(ui, scope)).text_size(px(12.))))
    });
    page(ui, "ai")
        .child(part_title(ui, Icon::Bot, "checkpointDashboard.aiSessions"))
        .child(cards(ui, &data.ai, 3, width))
        .children(recipes)
        .children(data.sessions.iter().enumerate().map(|(index, session)| draw_session(ui, index, session)))
        .into_any_element()
}

fn draw_session(ui: &Ui, index: usize, session: &AiSession) -> impl IntoElement + use<> {
    let count = |id: &'static str, text: String, hue: Hue| div().said(id, text.clone()).flex_none().text_color(hue.color(ui)).child(text);
    let files = format!("{} {}", session.files, ui.text("checkpointDashboard.files"));
    let checkpoints = format!("{} {}", session.checkpoints, ui.text("checkpointDashboard.checkpoints"));
    let rollbacks = session.rollbacks.map(|rollbacks| format!("{rollbacks} {}", ui.text("checkpointDashboard.rollbacks")));
    card(ui)
        .id(("session", index))
        .role(Role::Group)
        .aria_label(session.id.clone())
        .p(px(10.))
        .text_size(px(12.))
        .child(
            row(8.)
                .child(label(session.id.clone()).flex_1().font(ui.code_font.clone()))
                .child(div().flex_none().text_color(ui.muted()).child(session.duration.clone())),
        )
        .child(
            row(10.)
                .flex_wrap()
                .mt(px(4.))
                .child(count("files", files, Hue::Gray))
                .children(session.added.map(|added| count("added", format!("+{added}"), Hue::Green)))
                .children(session.deleted.map(|deleted| count("deleted", format!("-{deleted}"), Hue::Red)))
                .child(count("checkpoints", checkpoints, Hue::Gray))
                .children(rollbacks.map(|rollbacks| count("rollbacks", rollbacks, Hue::Orange))),
        )
}
