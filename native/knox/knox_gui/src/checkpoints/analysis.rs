// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a checkpoint changed and how risky that is, and the checkpoints that belong together (`checkpoints/analysis.ts`).

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, div, px,
};
use knox_view::checkpoints::analysis::{Analysis, AnalysisView, Choice, Group};

use super::Checkpoints;
use super::kit::{Hue, card, chip, count, heading, icon, note, page_title, select_box, waiting};
use crate::icons::Icon;
use crate::look::fade;
use crate::ui::Ui;
use crate::widgets::{Said, column, focus_ring, row, select};

#[derive(Default)]
pub(super) struct AnalysisPage {
    scroll: ScrollHandle,
    /// The group that was scrolled to, and whether its analysis showed by then.
    shown: Option<(usize, bool)>,
}

impl Checkpoints {
    pub(super) fn draw_analysis(&mut self, ui: &Ui) -> AnyElement {
        let view = &ui.state.checkpoints.analysis;
        if view.is_loading {
            return waiting(ui, "analysis-loading", ui.text("checkpointAnalysis.loading"));
        }
        let mut parts = vec![page_title(ui, None, "checkpointAnalysis.title", "checkpointAnalysis.subtitle").into_any_element()];
        if view.choices.is_empty() {
            parts.push(note(ui, "analysis-empty", ui.text("checkpointAnalysis.empty")).text_size(px(13.)).into_any_element());
        } else {
            parts.push(choice(ui, view));
        }
        if !view.is_group_open() {
            match &view.analysis {
                Some(analysis) => parts.push(card(ui).p(px(12.)).child(body(ui, analysis, true)).into_any_element()),
                None if view.selected.is_some() => parts.push(missing(ui, view).into_any_element()),
                None => {}
            }
        }
        if !view.groups.is_empty() {
            parts.push(heading("groups", ui.text("checkpointAnalysis.suggestedGroups"), 13.).flex_none().into_any_element());
        }
        let first = parts.len();
        parts.extend(view.groups.iter().enumerate().map(|(index, group)| draw_group(ui, view, index, group)));
        let open = (0..view.groups.len()).find(|index| view.is_expanded(*index)).map(|index| (index, view.analysis.is_some()));
        if self.analysis.shown != open {
            self.analysis.shown = open;
            open.iter().for_each(|(index, _)| self.analysis.scroll.scroll_to_item(first + index));
        }
        column(12.).id("analysis").size_full().p(px(12.)).overflow_y_scroll().track_scroll(&self.analysis.scroll).children(parts).into_any_element()
    }
}

fn choice(ui: &Ui, view: &AnalysisView) -> AnyElement {
    let name = ui.text("checkpointAnalysis.selectCheckpoint");
    let choices = view.choices.iter().map(|choice: &Choice| (choice.id.clone(), choice.label().to_owned().into())).collect();
    let current = view.selected.clone().unwrap_or_default();
    let controller = ui.controller.clone();
    let choices = select(ui, "analysed", name.clone(), choices, &current, move |id, _, _| {
        controller.run(move |this| async move { this.choose_analyzed_checkpoint(&id).await });
    });
    let name = div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(ui.muted()).child(name);
    column(6.).flex_none().w_full().child(name).child(select_box(ui, choices)).into_any_element()
}

fn missing(ui: &Ui, view: &AnalysisView) -> impl IntoElement + use<> {
    note(ui, "analysis-missing", ui.text(view.missing_key())).role(Role::Status).flex_none().text_size(px(13.))
}

fn confidence(ui: &Ui, group: &Group) -> String {
    format!("{}: {}%", ui.text("checkpointAnalysis.confidence"), group.confidence)
}

fn checkpoints_of(ui: &Ui, group: &Group) -> String {
    format!("{} {}", group.ids.len(), ui.text("checkpointAnalysis.checkpoints"))
}

fn draw_group(ui: &Ui, view: &AnalysisView, index: usize, group: &Group) -> AnyElement {
    let is_open = view.is_expanded(index);
    let faint = fade(ui.muted(), 0.85);
    let top = row(8.)
        .justify_between()
        .child(div().min_w_0().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(group.name.clone()))
        .child(count(ui, checkpoints_of(ui, group)));
    let summary = column(2.)
        .flex_1()
        .min_w_0()
        .text_size(px(12.))
        .child(top)
        .children(group.kind.clone().map(|kind| div().text_size(px(11.)).text_color(faint).child(kind)))
        .child(div().text_color(ui.muted()).child(group.rationale.clone()))
        .child(div().text_size(px(11.)).text_color(faint).child(confidence(ui, group)));
    let toggle = div()
        .id(("group", index))
        .role(Role::Button)
        .aria_label(format!("{}, {}", group.name, ui.text(if is_open { "collapse" } else { "expand" })))
        .aria_expanded(is_open)
        .tab_index(0)
        .flex()
        .gap(px(8.))
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(fade(ui.border(), 0.))
        .cursor_pointer()
        .hover({
            let color = fade(ui.primary(), 0.1);
            move |toggle| toggle.bg(color)
        })
        .on_click(ui.act(move |controller| _ = controller.run(move |this| async move { this.toggle_analysis_group(index).await })))
        .child(div().flex_none().pt(px(3.)).child(if is_open { Icon::ChevronDown } else { Icon::ChevronRight }.draw(12., ui.muted())))
        .child(summary);
    let detail = is_open.then(|| {
        let content = match &view.analysis {
            Some(analysis) => body(ui, analysis, false).into_any_element(),
            None => missing(ui, view).into_any_element(),
        };
        div().w_full().p(px(12.)).border_t_1().border_color(ui.border()).child(content)
    });
    card(ui).child(focus_ring(ui, toggle)).children(detail).into_any_element()
}

/// A part of its own colour.
fn callout(ui: &Ui, hue: Hue) -> Div {
    let color = hue.color(ui);
    column(4.).w_full().p(px(10.)).rounded(px(6.)).border_1().border_color(fade(color, 0.28)).bg(fade(color, 0.08)).text_size(px(12.))
}

fn body(ui: &Ui, analysis: &Arc<Analysis>, has_group: bool) -> Div {
    let title = |icon: Icon, text: SharedString, color: gpui::Rgba| row(4.).text_size(px(11.)).text_color(color).child(icon.draw(12., color)).child(text);
    let chips = || row(6.).flex_wrap().w_full();
    let summary = if analysis.summary.is_empty() { ui.text("checkpointAnalysis.unavailable") } else { analysis.summary.clone().into() };
    let summary = callout(ui, Hue::Gray)
        .child(title(Icon::FileText, ui.text("checkpointAnalysis.summary"), ui.muted()))
        .child(div().said("summary", summary.clone()).w_full().child(summary));
    let counts = analysis.counts(ui.language).into_iter().enumerate().map(|(index, count)| note(ui, ("count", index), count));
    let counts = row(12.).gap_y(px(4.)).flex_wrap().text_size(px(12.)).children(counts);
    let risk = format!("{} ({})", ui.text(analysis.risk.label_key()), analysis.score);
    let badge = |id: &'static str, icon: Option<Icon>, text: SharedString, hue: Hue| {
        let icon = icon.map(|icon| icon.draw(12., hue.color(ui)));
        row(4.).said(id, text.clone()).flex_none().max_w_full().children(icon).child(chip(ui, text, hue).text_size(px(11.)))
    };
    let badges = chips().child(badge("risk", icon(analysis.risk.icon()), risk.into(), analysis.risk.tone().into())).child(badge(
        "scope",
        Some(Icon::Target),
        ui.text(analysis.scope.label_key()),
        analysis.scope.tone().into(),
    ));
    let factors = analysis.factors.iter().enumerate().map(|(index, factor)| {
        let files = if factor.files > 0 { format!(" ({} {})", factor.files, ui.text("checkpointAnalysis.files")) } else { String::new() };
        let text = format!("{} — {}{files}", factor.category, factor.description);
        let shown = gpui::StyledText::new(text.clone()).with_highlights([(0..factor.category.len(), FontWeight::MEDIUM.into())]);
        div()
            .flex()
            .gap(px(6.))
            .text_size(px(12.))
            .child(div().flex_none().pt(px(2.)).child(Icon::AlertTriangle.draw(12., Hue::Yellow.color(ui))))
            .child(div().said(("factor", index), text).flex_1().min_w_0().child(shown))
    });
    let factors: Vec<_> = factors.collect();
    let advice = (!analysis.recommendations.is_empty()).then(|| {
        let name = ui.text("checkpointAnalysis.recommendations");
        let points = analysis.recommendations.iter().enumerate().map(|(index, text)| {
            div()
                .flex()
                .gap(px(6.))
                .child(div().flex_none().child("•"))
                .child(div().said(("advice", index), text.clone()).flex_1().min_w_0().child(text.clone()))
        });
        let points: Vec<_> = points.collect();
        callout(ui, Hue::Blue).id("advice").role(Role::Region).aria_label(name.clone()).child(title(Icon::Info, name, Hue::Blue.color(ui))).children(points)
    });
    let areas = (!analysis.areas.is_empty()).then(|| {
        let areas = analysis.areas.iter().map(|(name, tone)| chip(ui, name.clone(), (*tone).into()).text_size(px(11.)));
        column(6.).child(title(Icon::Layers, ui.text("checkpointAnalysis.affectedAreas"), ui.muted())).child(chips().children(areas))
    });
    let layers =
        (!analysis.layers.is_empty()).then(|| chips().children(analysis.layers.iter().map(|layer| chip(ui, layer.clone(), Hue::Gray).text_size(px(11.)))));
    let group = analysis.group.as_ref().filter(|_| has_group).map(|group| {
        let kind = group.kind.as_ref().map(|kind| format!(" ({kind})")).unwrap_or_default();
        let name = format!("{}: {}{kind}", ui.text("checkpointAnalysis.group"), group.name);
        callout(ui, Hue::Purple)
            .child(div().said("group", name.clone()).font_weight(FontWeight::MEDIUM).child(name))
            .child(div().text_color(ui.muted()).child(group.rationale.clone()))
            .child(div().text_size(px(11.)).text_color(ui.muted()).child(format!("{} · {}", confidence(ui, group), checkpoints_of(ui, group))))
    });
    column(10.)
        .w_full()
        .child(summary)
        .child(counts)
        .child(badges)
        .when(!factors.is_empty(), |body| body.child(column(4.).children(factors)))
        .children(advice)
        .children(areas)
        .children(layers)
        .children(group)
}
