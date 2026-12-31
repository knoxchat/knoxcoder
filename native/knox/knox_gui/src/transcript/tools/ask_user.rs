// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The questions of the model to the user, one after the other.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use indexmap::IndexMap;
use knox_types::ToolStatus;
use knox_view::state::{AskQuestion, ToolCall};
use knox_view::tools::ask_user::{Draft, of_call, split_option};

use super::super::Drawing;
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::{fade, mix};
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, check, column, input_box, keys, progress, reveals, row};

/// What the user chose and typed so far. It stays when the card scrolls away.
#[derive(Default)]
pub struct Answers {
    questions: Vec<AskQuestion>,
    drafts: Vec<Draft>,
    step: usize,
    fields: Vec<Option<(Entity<TextField>, Subscription)>>,
    focus: Option<(FocusHandle, FocusHandle)>,
    /// The next question gets the keyboard.
    takes_focus: bool,
}

impl Answers {
    fn is_answered(&self) -> bool {
        self.drafts.get(self.step).is_some_and(Draft::is_answered)
    }

    fn all(&self) -> IndexMap<String, String> {
        self.questions.iter().zip(&self.drafts).map(|(question, draft)| (question.id.clone(), draft.answer())).collect()
    }

    fn choose(&mut self, option: usize) -> bool {
        let Some((question, draft)) = self.questions.get(self.step).zip(self.drafts.get_mut(self.step)) else { return false };
        let Some(option) = question.options.get(option) else { return false };
        // Pressing a choice again takes it back only where several can be chosen.
        if question.allow_multiple || !draft.choices.contains(option) {
            draft.toggle(option, question.allow_multiple);
        }
        true
    }
}

impl KnoxView {
    /// To the next question, or sends the answers after the last one.
    fn answer(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(answers) = self.transcript.answers.get_mut(id).filter(|answers| answers.is_answered()) else { return };
        if answers.step + 1 < answers.questions.len() {
            answers.step += 1;
            answers.takes_focus = true;
            cx.notify();
            return;
        }
        let all = answers.all();
        self.controller().answer_questions(id, all);
    }

    fn press_in_question(&mut self, id: &str, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(answers) = self.transcript.answers.get_mut(id) else { return };
        let Some((card, choices)) = &answers.focus else { return };
        let is_choice = choices.contains_focused(window, cx);
        if !card.is_focused(window) && !is_choice {
            return;
        }
        let keys = &event.keystroke;
        let is_plain = !keys.modifiers.modified();
        if keys.key == "enter" && is_plain {
            // Enter on a choice chooses it while there is no answer.
            if answers.is_answered() || !is_choice {
                cx.stop_propagation();
                self.answer(id, cx);
            }
            return;
        }
        let number = keys.key.parse::<usize>().ok().filter(|number| (1..=9).contains(number) && is_plain);
        if number.is_some_and(|number| answers.choose(number - 1)) {
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl Drawing<'_, '_> {
    pub(super) fn ask_user(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let questions = self.made.get(slot, "questions", || of_call(call));
        if call.status == ToolStatus::Generated { self.ask(call, &questions) } else { self.answered(call, &questions) }
    }

    fn answered(&mut self, call: &ToolCall, questions: &[AskQuestion]) -> AnyElement {
        let ui = self.ui;
        let muted = ui.muted();
        if questions.is_empty() {
            return div().text_color(muted).child(ui.text("askUserInvalid")).said("invalid", ui.text("askUserInvalid")).into_any_element();
        }
        let is_declined = call.status == ToolStatus::Canceled;
        let size = ui.size();
        let mut lines = Vec::new();
        for question in questions {
            let answer = call.answers.as_ref().and_then(|answers| answers.get(&question.id)).filter(|answer| !answer.is_empty());
            let answer = answer.map_or_else(|| ui.text(if is_declined { "askUserDeclined" } else { "askUserAnswered" }), |answer| answer.clone().into());
            let prompt = self.plain(&question.prompt, false, size, muted);
            let answer = self.plain(&answer, false, size, ui.foreground());
            let icon = if is_declined { Icon::Cancel.draw(14., muted) } else { Icon::Check.draw(14., ui.accent()) };
            let answer = row(6.).items_start().child(div().flex_none().pt(px(3.)).child(icon)).child(div().flex_1().min_w_0().child(answer));
            lines.push(column(2.).child(prompt).child(answer));
        }
        self.ask_box().children(lines).into_any_element()
    }

    fn ask_box(&self) -> gpui::Div {
        let ui = self.ui;
        let border = ui.contrast_border().unwrap_or_else(|| ui.first(&["widget.border"], 0x606060));
        let background = mix(ui.color("editor.background"), ui.color("sideBar.background"), 0.7);
        column(8.).w_full().p(px(12.)).rounded(px(8.)).border_1().border_color(border).bg(background).text_size(px(ui.size()))
    }

    fn ask(&mut self, call: &ToolCall, questions: &[AskQuestion]) -> AnyElement {
        let ui = self.ui;
        let focus = {
            let (questions, cx) = (questions.to_vec(), &mut *self.cx);
            let answers = self.chat.answers.entry(call.id.clone()).or_default();
            answers.questions = if questions.is_empty() {
                vec![AskQuestion { id: "q1".into(), prompt: ui.text("askUserFallbackPrompt").to_string(), allow_freeform: true, ..AskQuestion::default() }]
            } else {
                questions
            };
            answers.drafts.resize_with(answers.questions.len(), Draft::default);
            answers.fields.resize_with(answers.questions.len(), || None);
            answers.step = answers.step.min(answers.questions.len() - 1);
            answers.focus.get_or_insert_with(|| (cx.focus_handle().tab_stop(true), cx.focus_handle())).clone()
        };
        let answers = &self.chat.answers[&call.id];
        let (step, count) = (answers.step, answers.questions.len());
        let (question, draft, is_answered) = (answers.questions[step].clone(), answers.drafts[step].clone(), answers.is_answered());

        let steps = (count > 1).then(|| {
            let text = ui.text_with("askUserProgress", &[("current", &(step + 1)), ("total", &count)]);
            column(6.).text_size(px(11.)).text_color(ui.muted()).child(div().child(text.clone()).said("step", text)).child(progress(
                ui,
                (step + 1) as f32 / count as f32,
                4.,
            ))
        });
        let prompt = div().font_weight(FontWeight::SEMIBOLD).child(self.plain(&question.prompt, false, ui.size(), ui.foreground()));
        let several =
            question.allow_multiple.then(|| div().text_color(ui.muted()).child(ui.text("askUserMultipleHint")).said("several", ui.text("askUserMultipleHint")));
        let choices: Vec<_> = question.options.iter().enumerate().map(|(index, option)| self.choice(call, &question, &draft, index, option)).collect();
        let has_field = question.allow_freeform || question.options.is_empty();
        let field = has_field.then(|| self.answer_field(call, step));
        if std::mem::take(&mut self.chat.answers.entry(call.id.clone()).or_default().takes_focus) {
            let to = field.as_ref().filter(|_| question.options.is_empty()).map_or_else(|| focus.0.clone(), |field| field.read(self.cx).focus_handle(self.cx));
            self.window.focus(&to, self.cx);
        }
        let field = field.map(|field| input_box(&ui.look, &field, self.window, self.cx));

        let id = call.id.clone();
        let go_on = {
            let id = id.clone();
            ui.change(move |view, _, cx| view.answer(&id, cx))
        };
        let back = {
            let id = id.clone();
            ui.change(move |view, _, _| {
                if let Some(answers) = view.transcript.answers.get_mut(&id) {
                    answers.step = answers.step.saturating_sub(1);
                    answers.takes_focus = true;
                }
            })
        };
        let button = |id: &'static str, key: &str| Button::new(ui, id).kind(ButtonKind::Outlined).label(ui.text(key)).wide();
        let deny = button("deny", "deny").on_click(ui.act({
            let id = id.clone();
            move |controller| controller.deny_tool(&id)
        }));
        let back = (step > 0).then(|| button("back", "askUserPrevious").on_click(back));
        let next = if step + 1 < count { button("next", "askUserNext") } else { button("submit", "askUserSubmit").kind(ButtonKind::Filled) };
        let next = next.disabled(!is_answered).on_click(go_on);

        let press = self.cx.listener(move |view, event: &KeyDownEvent, window, cx| view.press_in_question(&id, event, window, cx));
        let ring = ui.first(&["focusBorder"], 0x159994);
        reveals(self.ask_box().id("question"))
            .role(Role::Form)
            .aria_label(SharedString::from(question.prompt.clone()))
            .track_focus(&focus.0)
            .capture_key_down(press)
            .focus_visible(move |style| style.border_color(ring))
            .children(steps)
            .child(prompt)
            .children(several)
            .children((!choices.is_empty()).then(|| {
                let role = if question.allow_multiple { Role::Group } else { Role::RadioGroup };
                column(6.).id("choices").role(role).aria_label(SharedString::from(question.prompt)).track_focus(&focus.1).children(choices)
            }))
            .children(field)
            .child(row(8.).flex_wrap().pt(px(4.)).child(deny).children(back).child(next))
            .into_any_element()
    }

    fn choice(&self, call: &ToolCall, question: &AskQuestion, draft: &Draft, index: usize, option: &str) -> AnyElement {
        let ui = self.ui;
        let is_on = draft.choices.iter().any(|choice| choice == option);
        let (name, about) = split_option(option);
        let (hover, fill) = (fade(ui.foreground(), 0.06), ui.fill());
        let border = if is_on { fill } else { ui.contrast_border().unwrap_or_else(|| ui.first(&["widget.border", "input.border"], 0x454545)) };
        let choose = {
            let id = call.id.clone();
            ui.change(move |view, _, _| _ = view.transcript.answers.get_mut(&id).is_some_and(|answers| answers.choose(index)))
        };
        let about = about.map(|about| div().text_size(px(11.)).text_color(ui.muted()).child(SharedString::from(about.to_owned())));
        let text = column(2.).flex_1().child(div().font_weight(FontWeight::SEMIBOLD).child(SharedString::from(name.to_owned()))).children(about);
        check(ui, ("choice", index), SharedString::from(option.to_owned()), is_on, !question.allow_multiple)
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(px(8.))
            .border_color(border)
            .when(is_on, |choice| choice.bg(fade(fill, 0.1)))
            .hover(move |style| style.bg(hover))
            .on_click(choose)
            .child(text)
            .when(index < 9, |choice| choice.child(keys(ui, &(index + 1).to_string())))
            .into_any_element()
    }

    fn answer_field(&mut self, call: &ToolCall, step: usize) -> Entity<TextField> {
        let ui = self.ui;
        let style = FieldStyle::of(&ui.look, ui.size());
        let answers = self.chat.answers.entry(call.id.clone()).or_default();
        if let Some(Some((field, _))) = answers.fields.get(step) {
            let field = field.clone();
            field.update(self.cx, |field, cx| field.set_style(style, cx));
            return field;
        }
        let (window, text) = (&mut *self.window, answers.drafts[step].freeform.clone());
        let field = self.cx.new(|cx| {
            let mut field = TextField::new(FieldOptions::line(ui.text("askUserFreeformLabel")), style, window, cx);
            field.set_placeholder(ui.text("askUserFreeform"), cx);
            field.set_text(&text, cx);
            field
        });
        let id = call.id.clone();
        let events = self.cx.subscribe(&field, move |view: &mut KnoxView, field, event, cx| match event {
            FieldEvent::Changed => {
                let text = field.read(cx).text().to_owned();
                if let Some(draft) = view.transcript.answers.get_mut(&id).and_then(|answers| answers.drafts.get_mut(step)) {
                    draft.freeform = text;
                }
                cx.notify();
            }
            FieldEvent::Enter => view.answer(&id, cx),
            _ => {}
        });
        answers.fields[step] = Some((field.clone(), events));
        field
    }
}
