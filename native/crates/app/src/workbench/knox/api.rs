// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What other extensions reach of Knox: the exports of `vscode.knox`, whose object is in the extension host (`extHostKnox.ts` in
//! port/patches), and the commands that run a tool. The rules are in `knox_host::api` and `knox_host::lm`.
//!
//! The object calls the commands below. Every extension can run them too, so none of them tells anything that is not public, and what they
//! are given changes no rule. News for the object are no command, so that no extension can invent them.

use std::sync::Arc;

use anyhow::Result;
use exthost::rpc::undefined;
use futures::channel::oneshot;
use gpui::Context;
use knox_types::CancellationToken;
use serde_json::{Value, json};

use crate::commands::{Outcome, error_value};
use crate::workbench::Workbench;
use crate::workbench::knox::EXTENSION_ID;
use crate::workbench::language_models::identifier;

const HOST: &str = "ExtHostExtensionService";
const ASK: &str = "$askKnox";
/// The commands of 2.x that run a tool: `{ toolCall, selectedModelTitle }`.
const TOOL_COMMANDS: [&str; 3] = ["knox.executeToolCall", "knox.callToolDirect", "knoxchat.tools/call"];

fn answer_from_knox(work: impl Future<Output = Result<Value>> + Send + 'static) -> Outcome {
    let (sender, receiver) = oneshot::channel();
    knox_host::runtime().spawn(async move {
        // Nobody may wait for the result.
        let _ = sender.send(work.await.map_err(|error| error_value(&format!("{error:#}"))));
    });
    Outcome::Pending(receiver)
}

impl Workbench {
    pub(super) fn register_knox_api(&mut self) {
        for id in TOOL_COMMANDS {
            self.register_api_command(id, async |window, call| Ok(json!(window.run_tool_command(&call, CancellationToken::new()).await?)));
        }
        self.register_api_command("_knox.api.registerContextProvider", async |window, provider| window.add_context_provider(&provider).await.map(|()| undefined()));
        self.register_api_command("_knox.api.handleGuiMessage", async |window, message| window.handle_gui_message(&message).await.map(|()| undefined()));
        // `undefined` where Knox is off: then the extension has no exports.
        self.commands.register("_knox.api.connect", |workbench, _, window, cx| {
            workbench.open_trusted_knox(window, cx);
            let knox = workbench.knox_for_extensions();
            workbench.knox.has_exports = knox.is_some();
            Outcome::Ready(Ok(knox.map_or_else(undefined, |knox| json!({ "agentMode": knox.agent_mode_is_on() }))))
        });
    }

    /// A command with one argument that fails where Knox is off.
    fn register_api_command<F>(&mut self, id: &'static str, run: impl Fn(Arc<knox_host::Window>, Value) -> F + 'static)
    where
        F: Future<Output = Result<Value>> + Send + 'static,
    {
        self.commands.register(id, move |workbench, args, _, _| match workbench.knox_for_extensions() {
            Some(window) => answer_from_knox(run(window, args.into_iter().next().unwrap_or_default())),
            None => Outcome::error("Knox is off."),
        });
    }

    /// Knox, for those who ask in the name of an extension: there is none where it is off or the folder is not trusted.
    pub(in crate::workbench) fn knox_for_extensions(&self) -> Option<Arc<knox_host::Window>> {
        self.knox.window.clone().filter(|_| self.knox_is_on() && self.workspace_trust.is_trusted())
    }

    /// The host has run what starts with it. In 2.x Knox was active from then on, so that others found its exports without activating it.
    pub(in crate::workbench) fn give_knox_to_extensions(&self) {
        let has_others = self.extensions.iter().any(|extension| extension.description["isBuiltin"] != true);
        if has_others && self.knox_for_extensions().is_some() {
            let id = identifier(EXTENSION_ID);
            let reason = json!({ "startup": false, "extensionId": id, "activationEvent": "onStartupFinished" });
            self.host.send(HOST, "$activate", vec![id, reason]);
        }
    }

    /// Knox went while the extension host runs.
    pub(in crate::workbench) fn take_knox_from_extensions(&mut self, cx: &mut Context<Self>) {
        self.tell_of_tools();
        self.knox_models_changed(cx);
        self.tell_knox_exports(json!({ "kind": "off" }));
        self.forget_knox_exports();
    }

    /// The object is gone, with the functions of its context providers.
    pub(in crate::workbench) fn forget_knox_exports(&mut self) {
        if std::mem::take(&mut self.knox.has_exports)
            && let Some(window) = self.knox.window.clone()
        {
            knox_host::runtime().spawn(async move { window.drop_context_providers().await });
        }
    }

    pub(super) fn tell_knox_exports(&self, request: Value) {
        if self.knox.has_exports {
            self.host.send(HOST, ASK, vec![request]);
        }
    }

    pub(super) fn ask_knox_exports(&self, request: Value) -> Outcome {
        if self.knox.has_exports { Outcome::Pending(self.host.call_cancellable(HOST, ASK, vec![request])) } else { Outcome::error("The extension is gone.") }
    }

    /// Another config has other models for the extensions.
    pub(super) fn follow_models_of_knox(&self) {
        let (Some(window), Some(jobs)) = (&self.knox.window, self.knox.jobs.clone()) else { return };
        let mut configs = window.config.configs();
        knox_host::runtime().spawn(async move {
            while configs.changed().await.is_ok() && jobs.unbounded_send(Box::new(|workbench, _, cx| workbench.knox_models_changed(cx))).is_ok() {}
        });
    }
}
