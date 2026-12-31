// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which paths and commands the agent may use, as lines of text.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div, px};
use knox_types::PolicyAction;
use knox_view::controller::Controller;
use knox_view::state::settings::Policy;
use serde_json::{Map, json};

use super::parts::{Input, heading};
use crate::field::{FieldEvent, FieldOptions, FieldStyle};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Said, check, column, input_box, row, select};

struct Area {
    input: Input,
    /// The text in the configuration, as far as the field knows it.
    known: Rc<RefCell<String>>,
}

pub struct PolicyForm {
    paths: Area,
    commands: Area,
}

/// Writes the policy to the configuration.
fn change(controller: &Controller, change: impl FnOnce(&mut Policy)) {
    let policy = controller.store.update(|state| {
        change(&mut state.settings.policy);
        state.settings.policy.clone()
    });
    controller.update_shared_config(Map::from_iter([
        ("agentPolicyPaths".into(), json!(policy.paths)),
        ("agentPolicyCommands".into(), json!(policy.commands)),
        ("agentPolicyExternalDirectory".into(), json!(policy.external_directory)),
        ("agentPolicySandboxDestructive".into(), json!(policy.sandbox_destructive)),
    ]));
}

impl PolicyForm {
    fn new(ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Self {
        let policy = &ui.state.settings.policy;
        let mut area = |name: &str, text: &str, set: fn(&mut Policy, &str)| {
            let known = Rc::new(RefCell::new(text.to_owned()));
            let before = known.clone();
            let input = Input::new(FieldOptions::lines(ui.text(name), (3, 10)), ui, text, window, cx, move |view, text, event, window, cx| match event {
                // Only what the user changed, else the rules that are only a proposal become those of the configuration.
                FieldEvent::Blurred if *before.borrow() != text => {
                    before.replace(text.into());
                    change(view.controller(), |policy| set(policy, text));
                }
                FieldEvent::Escape => {
                    window.focus(&view.focus, cx);
                }
                _ => {}
            });
            Area { input, known }
        };
        Self {
            paths: area("policyPaths", policy.paths_text(), |policy, text| policy.paths = text.into()),
            commands: area("policyCommands", policy.commands_text(), |policy, text| policy.commands = text.into()),
        }
    }

    pub fn draw(form: &mut Option<Self>, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let form = form.get_or_insert_with(|| Self::new(ui, window, cx));
        let policy = &ui.state.settings.policy;
        let mut area = |Area { input, known }: &Area, name: &str, text: &str| {
            input.update(FieldStyle { font: ui.code_font.clone(), ..FieldStyle::of(&ui.look, 11.) }, ui.text(name), "", cx);
            // The configuration can change elsewhere. What the user typed wins, and is saved after this frame.
            if *known.borrow() != text && *known.borrow() == input.text(cx) {
                known.replace(text.into());
                input.field.update(cx, |field, cx| field.set_text(text, cx));
            }
            let name = div().text_size(px(11.)).text_color(ui.muted()).child(ui.text(name));
            column(4.).child(name).child(input_box(ui, &input.field, window, cx))
        };
        let paths = area(&form.paths, "policyPaths", policy.paths_text());
        let commands = area(&form.commands, "policyCommands", policy.commands_text());
        let choices = [(PolicyAction::Ask, "policyAsk"), (PolicyAction::Deny, "deny"), (PolicyAction::Allow, "policyAllow")];
        let outside = select(
            ui,
            "outside",
            ui.text("policyOutsideWorkspace"),
            choices.map(|(action, key)| (action, ui.text(key))).to_vec(),
            &policy.external_directory,
            {
                let controller = ui.controller.clone();
                move |action, _, _| change(&controller, |policy| policy.external_directory = action)
            },
        );
        let is_blocked = policy.sandbox_destructive;
        let block = ui.text("policyBlockDestructive");
        let block = check(ui, "block", block.clone(), is_blocked, false)
            .text_size(px(11.))
            .child(div().min_w_0().child(block))
            .on_click(ui.act(move |controller| change(controller, |policy| policy.sandbox_destructive = !is_blocked)));
        let help = ui.text("policyHelp");
        column(8.)
            .id("policy")
            .px(px(4.))
            .pb(px(4.))
            .child(heading("title", ui.text("policyTitle"), 3).text_size(px(12.)))
            .child(div().said("help", help.clone()).text_size(px(11.)).text_color(ui.muted()).child(help))
            .child(paths)
            .child(commands)
            .child(
                row(8.)
                    .flex_wrap()
                    .justify_between()
                    .child(row(4.).text_size(px(11.)).child(div().text_color(ui.muted()).child(ui.text("policyOutsideWorkspace"))).child(outside))
                    .child(block),
            )
            .into_any_element()
    }
}
