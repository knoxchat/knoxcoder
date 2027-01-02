// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The parts of a reply: its thoughts, its text, and the buttons below it.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, linear_color_stop, linear_gradient, px, rgb,
};
use knox_types::ChatRole;
use knox_types::protocol::events::Hold;
use knox_util::clock::now_ms;
use knox_util::js;
use knox_view::activity::LoadingPattern;
use knox_view::chrome::accept_reject_keys_for_width;
use knox_view::org::ticket_ids;
use knox_view::state::HistoryItem;
use knox_view::transcript::{is_cut_off, is_thinking_collapsed, thinking_time};

use super::Drawing;
use crate::icons::Icon;
use crate::images;
use crate::look::{Look, fade};
use crate::rich_text::RichText;
use crate::ui::Ui;
use crate::widgets::{Button, Control, Said, Scroll, column, copy_button, focus_ring, link, loading, row, spinner};

/// Between a reply and what is above it: a line that ends in nothing.
pub fn line_above(ui: &Ui) -> AnyElement {
    let (teal, none) = (fade(ui.primary(), 0.2), fade(ui.primary(), 0.));
    let half = |from, to| div().flex_1().h(px(1.)).bg(linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.)));
    div().absolute().top_0().left_0().right_0().flex().child(half(none, teal)).child(half(teal, none)).into_any_element()
}

/// Dots that come one after the other.
pub fn dots(look: &Look, id: &'static str) -> AnyElement {
    let place = div().flex_none().w(px(12.));
    if look.reduces_motion {
        return place.child("...").into_any_element();
    }
    let steps = Animation::new(Duration::from_secs(1)).repeat();
    place.with_animation(id, steps, |place, at| place.child(["", ".", "..", "..."][((at * 4.) as usize).min(3)])).into_any_element()
}

/// Something that opens with a click, Enter and Space.
pub fn opener(ui: &Ui, id: impl Into<ElementId>, name: impl Into<SharedString>, is_open: bool) -> Control {
    let name = name.into();
    focus_ring(&ui.look, div().id(id))
        .role(Role::Button)
        .aria_label(name)
        .aria_expanded(is_open)
        .tab_index(0)
        .flex()
        .items_center()
        .max_w_full()
        .min_w_0()
        .border_1()
        .border_color(fade(ui.foreground(), 0.))
        .cursor_pointer()
}

/// The arrow that says whether something is open; the row that it is in has the click.
pub fn arrow(ui: &Ui, is_open: bool) -> gpui::Svg {
    let icon = Icon::ChevronDown.draw(14., ui.accent());
    if is_open { icon } else { icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.75))) }
}

impl Drawing<'_, '_> {
    fn is_live(&self) -> bool {
        self.ui.state.chat.is_streaming && self.index + 1 == self.ui.state.chat.history.len()
    }

    /// Where a part of a card is scrolled to. With `follows` it stays at its end, unless the user went up.
    pub(super) fn scroll_of(&mut self, name: String, follows: bool) -> Scroll {
        let handle = self.chat.scrolls.entry(name).or_default().clone();
        let left = f32::from(handle.max_offset().y) + f32::from(handle.offset().y);
        if follows && left < 2. {
            handle.scroll_to_bottom();
        }
        handle
    }

    /// Plain text that can be selected.
    pub(super) fn plain(&mut self, text: &str, is_code: bool, size: f32, color: gpui::Rgba) -> AnyElement {
        let font = if is_code { self.ui.code_font.clone() } else { gpui::font(self.ui.font.clone()) };
        let mut content = RichText::new(size, (size * 1.45).round());
        content.push(text, font, color);
        div().w_full().min_w_0().child(Rc::new(content).draw(self.keys.next(), &self.ui.selection)).into_any_element()
    }

    pub(super) fn error(&mut self) -> AnyElement {
        let ui = self.ui;
        let text = self.item.error.clone().unwrap_or_default();
        let (id, index) = (self.item.id.clone(), self.index);
        let close = Button::new(ui, "collapse")
            .icon(Icon::ChevronUp, 14.)
            .title(ui.text("collapse"))
            .on_click(ui.act(move |controller| controller.clear_message_error(&id)));
        let delete =
            Button::new(ui, "delete").icon(Icon::Cancel, 14.).title(ui.text("delete")).on_click(ui.act(move |controller| controller.delete_message(index)));
        let red = rgb(0xcc0000);
        let text = self.plain(&text, true, ui.size(), ui.error());
        column(4.)
            .id("error")
            .role(Role::Alert)
            .mt(px(8.))
            .p(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(red)
            .bg(fade(red, 0.07))
            .child(row(4.).justify_end().child(close).child(delete))
            .child(text)
            .into_any_element()
    }

    pub(super) fn thoughts(&mut self) -> AnyElement {
        if self.item.role == ChatRole::Thinking { self.thinking_message() } else { self.reasoning() }
    }

    fn toggle_thoughts(&self, is_open: bool) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static {
        let id = self.item.id.clone();
        self.ui.change(move |view, _, _| {
            view.transcript.list.pause_following_tail();
            view.controller().set_thinking_collapsed(&id, is_open);
        })
    }

    /// The thoughts before a reply: a few lines that scroll.
    fn reasoning(&mut self) -> AnyElement {
        let ui = self.ui;
        let (item, is_open) = (self.item.clone(), !is_thinking_collapsed(&self.item));
        let title = ui.text("thinking");
        let title = match thinking_time(&item, now_ms()).filter(|_| !item.thinking_active) {
            Some(time) => format!("{title} ({time})").into(),
            None => title,
        };
        let border = ui.first(&["panel.border"], 0x3c3c3c);
        let head = opener(ui, "thoughts", title.clone(), is_open)
            .gap(px(4.))
            .px(px(2.))
            .text_size(px(ui.size() - 2.))
            .text_color(ui.muted())
            .on_click(self.toggle_thoughts(is_open))
            .child(arrow(ui, is_open))
            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
            .when(item.thinking_active, |head| head.child(dots(ui, "thinking")));
        let head = div().flex().child(head).when(is_open, |head| head.border_b_1().border_color(border));
        let frame = column(0.).mb(px(4.)).child(head);
        if !is_open {
            return frame.into_any_element();
        }
        let size = ui.size();
        let scroll = self.scroll_of(format!("thoughts:{}", item.id), item.thinking_active);
        let content = self.thought_text(&item, js::trim(item.thinking.as_deref().unwrap_or_default()), item.thinking_active);
        let body = scroll.area(ui, "thoughts-body").max_h(px(size * 4.5));
        frame.child(body.child(div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(content))).into_any_element()
    }

    fn thought_text(&mut self, item: &HistoryItem, text: &str, is_active: bool) -> AnyElement {
        let key = if item.role == ChatRole::Thinking { "thinking" } else { "reasoning" };
        let ui = self.ui;
        if item.redacted_thinking.as_deref().is_some_and(|text| !text.is_empty()) {
            let color = rgb(if ui.kind.is_light() { 0xb45309 } else { 0xfd7e14 });
            return div()
                .pl(px(16.))
                .text_size(px(12.))
                .text_color(color)
                .child(ui.text("thinkingDeletedSecurity"))
                .said("deleted", ui.text("thinkingDeletedSecurity"))
                .into_any_element();
        }
        let size = (ui.size() * 0.85).round();
        if !ui.state.settings.render_markdown {
            return self.plain(text, true, size, ui.muted());
        }
        self.markdown(&format!("{}:{key}", item.id), text, size, Some(ui.muted()), is_active).into_any_element()
    }

    /// Thoughts that are a message of their own.
    fn thinking_message(&mut self) -> AnyElement {
        let ui = self.ui;
        let (item, is_open) = (self.item.clone(), self.item.thinking_collapsed == Some(false));
        let is_redacted = item.redacted_thinking.as_deref().is_some_and(|text| !text.is_empty());
        let is_live = self.is_live();
        let time = thinking_time(&item, now_ms());
        let title = match (is_redacted, is_live, time) {
            (true, ..) => ui.text("hiddenThinking"),
            (_, true, _) => ui.text("thinking"),
            (_, _, Some(time)) => format!("{}{}", ui.text("thinkingResult"), ui.text_with("forDuration", &[("time", &time)])).into(),
            _ => ui.text("thinkingResult"),
        };
        let gray = if ui.kind.is_high_contrast() { ui.foreground() } else { ui.muted() };
        let chip = opener(ui, "thoughts", title.clone(), is_open)
            .gap(px(6.))
            .my(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .border_color(gray)
            .bg(ui.color("editor.background"))
            .text_size(px(11.))
            .text_color(gray)
            .shadow_sm()
            .on_click(self.toggle_thoughts(is_open))
            .child(div().truncate().child(title))
            .when(is_live && !is_redacted, |chip| chip.child(dots(ui, "thinking")))
            .child(arrow(ui, is_open));
        let frame = column(0.).child(div().flex().child(chip));
        if !is_open {
            return frame.into_any_element();
        }
        let source = if js::trim(&item.content).is_empty() { item.thinking.as_deref().unwrap_or_default() } else { &item.content };
        let scroll = self.scroll_of(format!("thoughts:{}", item.id), is_live);
        let content = self.thought_text(&item, js::trim(source), is_live);
        let body = scroll.area(ui, "thoughts-body").max_h(px(ui.size() * 4.5));
        let border = ui.first(&["input.border"], 0x606060);
        frame.child(body.ml(px(8.)).my(px(4.)).pl(px(8.)).border_l_2().border_color(border).child(content)).into_any_element()
    }

    pub(super) fn reply(&mut self) -> AnyElement {
        let (ui, text, item) = (self.ui, self.text.clone(), self.item.clone());
        let pictures = item.images.iter().enumerate().filter_map(|(index, uri)| {
            let image = self.made.get(index, "image", || images::decode(uri));
            Some((index, (*image).clone()?))
        });
        let thumbs: Vec<_> = pictures
            .map(|(index, image)| {
                let name = ui.text_with("historicalImageAlt", &[("index", &(index + 1))]);
                let open = {
                    let (url, name) = (item.images[index].clone(), name.clone());
                    ui.change(move |view, _, _| view.composer.images.open(&url, &name))
                };
                images::thumb(ui, ("image", index), &image, name, open).into_any_element()
            })
            .collect();
        let thumbs = (!thumbs.is_empty()).then(|| row(4.).flex_wrap().p(px(6.)).mb(px(4.)).children(thumbs));
        let content = if ui.state.settings.render_markdown {
            let is_live = self.is_live();
            self.markdown(&item.id, &text, ui.size(), None, is_live).into_any_element()
        } else {
            self.plain(&text, true, ui.size(), ui.foreground())
        };
        column(0.).children(thumbs).child(content).into_any_element()
    }

    pub(super) fn tickets(&mut self) -> AnyElement {
        let ui = self.ui;
        let links = ticket_ids(&self.text).into_iter().take(12).map(|id| {
            let open = {
                let id = id.to_owned();
                ui.act(move |controller| controller.open_department_ticket(&id))
            };
            let name = ui.text_with("orgOpenTicket", &[("id", &id)]);
            link(ui, ElementId::Name(id.to_owned().into()), id.to_owned()).aria_label(name).underline().on_click(open)
        });
        let links: Vec<_> = links.collect();
        row(6.).flex_wrap().mt(px(4.)).text_size(px(ui.size() * 0.9)).text_color(ui.muted()).child(ui.text("orgTicketLinks")).children(links).into_any_element()
    }

    pub(super) fn hold(&mut self) -> AnyElement {
        let ui = self.ui;
        let text = match self.item.hold {
            Some(Hold::Oracle { errors }) => ui.text_with("holdOracleRed", &[("count", &errors)]),
            Some(Hold::Plan { remaining }) => ui.text_with("holdPlanOpen", &[("count", &remaining)]),
            None => return div().into_any_element(),
        };
        let color = ui.first(&["editorWarning.foreground"], 0xcca700);
        let chip = div()
            .said("hold", text.clone())
            .mt(px(6.))
            .px(px(8.))
            .py(px(2.))
            .rounded(px(9.))
            .border_1()
            .border_color(fade(color, 0.28))
            .bg(fade(color, 0.12))
            .text_size(px(11.))
            .line_height(px(16.))
            .text_color(color)
            .child(text);
        div().flex().child(chip).into_any_element()
    }

    pub(super) fn dots(&mut self) -> AnyElement {
        let ui = self.ui;
        let text = ui.text("thinkingDots");
        // "Thinking." goes on with its other dots.
        let text = div().child(text);
        row(0.)
            .id("thinking")
            .role(Role::Status)
            .aria_label(ui.text("thinking"))
            .py(px(1.))
            .text_size(px(ui.size() * 0.92))
            .text_color(if ui.kind.is_high_contrast() { ui.foreground() } else { ui.muted() })
            .child(text)
            .child(dots(ui, "thinking-dots"))
            .into_any_element()
    }

    pub(super) fn waiting(&mut self) -> AnyElement {
        let since = self.item.created_at.as_deref().and_then(js::parse_date);
        loading(self.ui, "waiting", self.ui.text("activityLoading"), LoadingPattern::Drive, since).into_any_element()
    }

    pub(super) fn actions(&mut self) -> AnyElement {
        let ui = self.ui;
        if self.is_live() {
            // The buttons come when the reply is done, and nothing moves then.
            return div().h(px(28.)).into_any_element();
        }
        let (item, index, is_streaming) = (self.item.clone(), self.index, ui.state.chat.is_streaming);
        let icon = |id: &'static str, icon: Icon, title: SharedString| Button::new(ui, id).icon(icon, 14.).title(title);
        let restore = item.checkpoint_id.clone().map(|id| {
            if ui.state.checkpoints.restoring.as_ref() == Some(&id) {
                return Button::new(ui, "restore").picture(spinner(ui, "restoring", 14.)).title(ui.text("restoring")).disabled(true);
            }
            let short: String = id.chars().take(8).collect();
            let hint = ui.text_with("restoreCheckpointHint", &[("id", &short)]);
            let controller = ui.controller.clone();
            icon("restore", Icon::RestoreHistory, hint).on_click(move |event, _, _| {
                let (id, rewinds_memory) = (id.clone(), event.modifiers().shift);
                controller.run(|this| async move { this.open_restore_preview(&id, rewinds_memory).await });
            })
        });
        let is_cut = *self.made.get(0, "cut", || is_cut_off(&item.content));
        let go_on =
            is_cut.then(|| icon("continue", Icon::ContinueGeneration, ui.text("knoxGeneration")).on_click(ui.act(|controller| controller.continue_reply())));
        let fork = (!is_streaming).then(|| {
            icon("fork", Icon::GitBranch, ui.text("forkFromHere")).on_click(ui.act(move |controller| {
                controller.run(|this| async move { this.fork_session(index).await });
            }))
        });
        let delete = icon("delete", Icon::TrashFilled, ui.text("delete")).on_click(ui.act(move |controller| controller.delete_message(index)));
        let copy = copy_button(ui, "copy-reply", move || item.content.clone());
        let bar = row(4.).flex_wrap().justify_end().mt(px(8.)).children(restore).children(go_on).children(fork).child(delete).child(copy);
        column(0.).children(self.has_pending().then(|| self.edit_actions())).child(bar).into_any_element()
    }

    /// Accept and Reject for all changes, on a reply of Edit mode.
    fn edit_actions(&self) -> Div {
        let ui = self.ui;
        let (reject, accept) = accept_reject_keys_for_width(f64::from(self.chat.width()));
        let reject = Button::new(ui, "reject-all")
            .color(ui.error())
            .icon(Icon::Cancel, 16.)
            .label(ui.text(reject))
            .title(ui.text("rejectAll"))
            .on_click(ui.act(|controller| controller.reject_all()));
        let accept = Button::new(ui, "accept-all")
            .icon(Icon::Check, 16.)
            .label(ui.text(accept))
            .title(ui.text("acceptAll"))
            .on_click(ui.act(|controller| controller.accept_all()));
        let line = fade(ui.foreground(), 0.25);
        row(8.).justify_center().px(px(12.)).py(px(4.)).border_b_1().border_color(line).child(reject).child(accept)
    }

    /// The model repeats itself: what the user can tell it.
    pub(super) fn strategy(&mut self) -> AnyElement {
        let ui = self.ui;
        let prompt = ui.text("changeStrategyPrompt").to_string();
        let text = ui.text("doomLoopDescription");
        let change = Button::new(ui, "strategy").label(ui.text("changeStrategy")).on_click(ui.act(move |controller| controller.send_text(&prompt)));
        super::notices::banner(ui, "strategy-banner", text, vec![change]).into_any_element()
    }
}
