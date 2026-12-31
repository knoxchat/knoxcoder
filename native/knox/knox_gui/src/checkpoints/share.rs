// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Bundles of checkpoints for others, and the log of what was done with checkpoints (`checkpoints/share.ts`).

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    px,
};
use knox_view::checkpoints::share::{AuditRow, Bundle, Outcome};
use knox_view::text::Text;

use super::Checkpoints;
use super::kit::{Hue, TabItem, TabStyle, Tabs, card, count, empty, heading, input_color, page_title, show, tabs, waiting};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, column, focus_ring, label, row, scrolls};

impl Checkpoints {
    pub(super) fn draw_share(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let view = &ui.state.checkpoints.share;
        if view.is_loading {
            return waiting(ui, "share-loading", ui.text("checkpointShare.loading"));
        }
        let tab = |shows_audit: bool, icon: Icon, text: &str, count: usize| TabItem { count, ..TabItem::new(shows_audit, Some(icon), ui.text(text)) };
        let bar = Tabs {
            id: "share-tabs",
            name: ui.text("checkpointShare.title"),
            items: vec![
                tab(false, Icon::Share2, "checkpointShare.shared", view.bundles.len()),
                tab(true, Icon::Shield, "checkpointShare.audit", view.audit.len()),
            ],
            current: view.shows_audit,
            style: TabStyle { shows_labels: true, is_even: true, size: 12. },
        };
        let bar = tabs(ui, bar, |controller, shows_audit| controller.show_share_audit(shows_audit), window, cx);
        let page = if view.shows_audit { self.draw_audit(ui) } else { bundles(ui, &view.bundles) };
        column(12.)
            .size_full()
            .p(px(12.))
            .child(page_title(ui, Some(Icon::Share2), "checkpointShare.title", "checkpointShare.subtitle"))
            .child(bar)
            .child(page)
            .into_any_element()
    }

    fn draw_audit(&mut self, ui: &Ui) -> AnyElement {
        let records = &ui.state.checkpoints.share.audit;
        let page = column(10.).flex_1().min_h_0().w_full().child(title(ui, Icon::Shield, "checkpointShare.auditTrail"));
        if records.is_empty() {
            return page.child(card(ui).child(empty(ui, "no-audit", Icon::Shield, 32., ui.text("checkpointShare.noAudit"), None))).into_any_element();
        }
        self.audit.set_count(records.len(), false);
        let own = ui.clone();
        let draw = move |index: usize, _: &mut Window, _: &mut gpui::App| {
            let record = own.state.checkpoints.share.audit.get(index);
            record.map_or_else(|| div().into_any_element(), |record| draw_record(&own, index, record).into_any_element())
        };
        page.child(self.audit.draw(ui, "audit", draw).role(Role::List).aria_label(ui.text("checkpointShare.auditTrail"))).into_any_element()
    }
}

fn title(ui: &Ui, icon: Icon, text: &str) -> Div {
    row(6.).flex_none().min_w_0().child(icon.draw(16., ui.foreground())).child(heading("section", ui.text(text), 13.))
}

fn bundles(ui: &Ui, bundles: &[Bundle]) -> AnyElement {
    let share = Button::new(ui, "share-new").kind(ButtonKind::Filled).label(ui.text("checkpointShare.shareNew"));
    let share = share.on_click(ui.act(|controller| _ = controller.run(|this| async move { this.share_checkpoints().await })));
    let head = row(8.).flex_none().justify_between().child(title(ui, Icon::Share2, "checkpointShare.sharedBundles")).child(share);
    let page = scrolls(ui, "bundles").flex().flex_col().gap(px(8.)).flex_1().min_h_0().w_full().child(head);
    if bundles.is_empty() {
        let hint = Some(ui.text("checkpointShare.shareHint"));
        return page.child(card(ui).child(empty(ui, "no-bundles", Icon::Share2, 32., ui.text("checkpointShare.noBundles"), hint))).into_any_element();
    }
    page.children(bundles.iter().enumerate().map(|(index, bundle)| draw_bundle(ui, index, bundle))).into_any_element()
}

fn draw_bundle(ui: &Ui, index: usize, bundle: &Bundle) -> impl IntoElement + use<> {
    let name = show(ui, &bundle.title);
    let part = |icon: Icon, text: SharedString| row(4.).min_w_0().child(icon.draw(12., ui.muted())).child(label(text));
    let machine = bundle.machine.as_ref().map(|machine| format!(" · {machine}")).unwrap_or_default();
    let machine = SharedString::from(format!("{}{machine}", ui.text("checkpointShare.thisMachine")));
    let shared = bundle.shared.map(|time| show(ui, &Text::Day(time))).unwrap_or_default();
    let meta = row(12.)
        .gap_y(px(4.))
        .flex_wrap()
        .text_size(px(12.))
        .text_color(ui.muted())
        .child(part(Icon::Monitor, machine.clone()).said("machine", machine))
        .child(part(Icon::Clock, shared.clone()).said("shared", shared));
    let path = (!bundle.path.is_empty()).then(|| {
        let path = SharedString::from(bundle.path.clone());
        div()
            .said("path", path.clone())
            .w_full()
            .min_w_0()
            .text_size(px(12.))
            .text_color(ui.muted())
            .tooltip(tooltip(path.clone()))
            .child(part(Icon::FileText, path))
    });
    let info = column(4.).flex_1().min_w_0().child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(name.clone())).child(meta).children(path);
    let missing = (!bundle.exists).then(|| {
        let text = ui.text("checkpointShare.missingFile");
        div().said("missing", text.clone()).flex_none().px(px(6.)).rounded(px(6.)).bg(ui.error()).text_color(gpui::rgb(0xffffff)).text_size(px(11.)).child(text)
    });
    let total = format!("{} {}", bundle.count, ui.text("checkpointShare.checkpointsLabel"));
    let badges = column(4.).flex_none().items_end().child(count(ui, total.clone()).said("total", total)).children(missing);
    let actions = bundle.exists.then(|| {
        let button = |id: &'static str, icon: Icon, text: &str| Button::new(ui, id).kind(ButtonKind::Outlined).icon(icon, 14.).label(ui.text(text));
        let (import, reveal) = (bundle.path.clone(), bundle.path.clone());
        let import = button("import", Icon::Download, "checkpointShare.import").on_click(ui.act(move |controller| {
            let path = import.clone();
            controller.run(move |this| async move { this.import_shared_bundle(&path).await });
        }));
        let reveal = button("reveal", Icon::FolderOpen, "checkpointShare.reveal").on_click(ui.act(move |controller| controller.reveal_shared_bundle(&reveal)));
        row(6.).flex_wrap().mt(px(8.)).child(import).child(reveal)
    });
    card(ui)
        .id(("bundle", index))
        .role(Role::Group)
        .aria_label(name)
        .p(px(12.))
        .child(div().flex().items_start().justify_between().gap(px(12.)).child(info).child(badges))
        .children(actions)
}

fn outcome(ui: &Ui, outcome: Outcome) -> Div {
    let badge = count(ui, outcome.label()).text_size(px(10.));
    match outcome {
        Outcome::Ok => badge.bg(ui.fill()).text_color(ui.on_fill()),
        Outcome::Fail => badge.bg(ui.error()).text_color(gpui::rgb(0xffffff)),
        Outcome::Partial => badge,
    }
}

fn draw_record(ui: &Ui, index: usize, record: &AuditRow) -> Div {
    let is_open = ui.state.checkpoints.share.expanded.as_ref() == Some(&record.id);
    let time = record.time.map(|time| show(ui, &Text::Time(time))).unwrap_or_default();
    let id = record.id.clone();
    let toggle = row(8.)
        .id(("record", index))
        .role(Role::Button)
        .aria_label(format!("{}, {}, {}, {time}", record.action, record.resource, record.outcome.label()))
        .aria_expanded(is_open)
        .tab_index(0)
        .w_full()
        .p(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(fade(ui.border(), 0.))
        .text_size(px(12.))
        .cursor_pointer()
        .hover({
            let color = fade(ui.primary(), 0.1);
            move |toggle| toggle.bg(color)
        })
        .on_click(ui.act(move |controller| controller.toggle_audit_row(&id)))
        .child(if is_open { Icon::ChevronDown } else { Icon::ChevronRight }.draw(12., ui.muted()))
        .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(Hue::from(record.tone).color(ui)).child(record.action.clone()))
        .child(label(record.resource.clone()).flex_1().text_color(ui.muted()))
        .child(outcome(ui, record.outcome))
        .child(div().flex_none().text_size(px(11.)).text_color(ui.muted()).child(time));
    let line = |id: &'static str, key: &str, value: &str| {
        let name = format!("{}:", ui.text(key));
        let text = format!("{name} {value}");
        let shown = gpui::StyledText::new(text.clone()).with_highlights([(0..name.len(), FontWeight::SEMIBOLD.into())]);
        div().said(id, text).w_full().min_w_0().child(shown)
    };
    let detail = is_open.then(|| {
        let details = record.details.as_ref().map(|details| {
            let name = format!("{}:", ui.text("checkpointShare.details"));
            let code = div().said("details", details.clone()).w_full().p(px(8.)).rounded(px(4.)).bg(fade(input_color(ui), 0.5));
            column(4.)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(code.font(ui.code_font.clone()).text_size(px(11.)).child(details.clone()))
        });
        column(6.)
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(ui.border())
            .text_size(px(12.))
            .child(line("machine", "checkpointShare.machine", &record.machine))
            .child(line("resource", "checkpointShare.resource", &record.full_resource))
            .children(details)
            .child(line("outcome", "checkpointShare.outcome", &record.outcome_text))
    });
    div().w_full().pb(px(4.)).child(card(ui).when(is_open, |card| card.overflow_hidden()).child(focus_ring(ui, toggle)).children(detail))
}
