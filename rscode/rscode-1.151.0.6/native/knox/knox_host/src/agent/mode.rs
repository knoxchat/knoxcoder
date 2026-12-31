// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent mode of the window (KN-350, `AgentModeManager.ts`), and undo of what the agent's tools wrote (KN-351).
//!
//! The mode is one switch that keybindings and checkpoints follow. The chat turns it on with its session; turning it off does
//! not change the chat.

use super::LOG;
use crate::{TEXTS, Window};
use anyhow::Result;
use knox_checkpoints::events::Event;
use knox_checkpoints::manager::CheckpointManager;
use knox_types::ToastType;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::turn::{AgentModeState, SetAgentMode};
use knox_util::js;
use serde_json::{Value, json};
use std::sync::Arc;

const ACTIVE_CONTEXT: &str = "knoxAgentModeActive";
const CAN_UNDO_CONTEXT: &str = "knoxCanUndo";
const CAN_REDO_CONTEXT: &str = "knoxCanRedo";

#[derive(Default)]
pub(super) struct Mode {
    is_on: bool,
    /// The chat's session, the same that Memory Brain knows.
    session_id: Option<String>,
}

pub(super) fn serve(window: &Arc<Window>) {
    window.on(|window, SetAgentMode { active, session_id }| async move {
        window.set_agent_mode(active, session_id).await;
        Ok(AgentModeState { success: true, active })
    });
}

impl Window {
    /// Undo of the agent's changes and the checkpoints of its sessions work once the window has its checkpoints. Only the first
    /// call counts.
    pub fn set_checkpoints(self: &Arc<Self>, checkpoints: Arc<CheckpointManager>) {
        let window = Arc::downgrade(self);
        let subscription = checkpoints.shared.events.subscribe(move |event| {
            if *event == Event::ToolHistory
                && let Some(window) = window.upgrade()
            {
                crate::runtime().spawn(async move { window.tell_what_can_be_undone().await });
            }
        });
        if self.agent.checkpoints.set((checkpoints, subscription)).is_err() {
            LOG.warn("The window has its checkpoints already");
        }
    }

    pub fn checkpoints(&self) -> Option<&Arc<CheckpointManager>> {
        self.agent.checkpoints.get().map(|(checkpoints, _)| checkpoints)
    }

    /// Turns the mode on or off; the session is that of the chat. Setting it again only takes the session.
    async fn set_agent_mode(&self, is_on: bool, session_id: Option<String>) {
        let (changed, session) = {
            let mut mode = self.agent.mode.lock().unwrap();
            if let Some(id) = session_id.filter(|id| !id.is_empty()) {
                mode.session_id = Some(id);
            }
            (std::mem::replace(&mut mode.is_on, is_on) != is_on, mode.session_id.clone())
        };
        if changed {
            self.messenger.send(UiEvent::AgentModeChanged { active: is_on });
            self.set_context(ACTIVE_CONTEXT, is_on).await;
        }
        let Some(checkpoints) = self.checkpoints() else { return };
        match session {
            Some(session) if is_on => checkpoints.start_agent_session(&session).await,
            _ if changed && !is_on => checkpoints.stop_agent_session().await,
            _ => {}
        }
    }

    async fn tell_what_can_be_undone(&self) {
        let Some(checkpoints) = self.checkpoints() else { return };
        self.set_context(CAN_UNDO_CONTEXT, checkpoints.can_undo_tool()).await;
        self.set_context(CAN_REDO_CONTEXT, checkpoints.can_redo_tool()).await;
    }

    async fn say(&self, text: &str) -> Result<()> {
        self.show(ToastType::Info, TEXTS.t(text)).await
    }
}

pub(crate) async fn toggle(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let is_on = !window.agent.mode.lock().unwrap().is_on;
    window.set_agent_mode(is_on, None).await;
    window.say(if is_on { "agent.activated" } else { "agent.deactivated" }).await?;
    if is_on {
        window.editor.run_command("knoxchat.knoxGUIView.focus", Vec::new()).await?;
    }
    Ok(Value::Null)
}

pub(crate) async fn undo(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    match window.checkpoints() {
        Some(checkpoints) => Ok(json!(checkpoints.undo_tool().await)),
        None => window.say("history.nothingToUndo").await.map(|()| json!(false)),
    }
}

pub(crate) async fn redo(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    match window.checkpoints() {
        Some(checkpoints) => Ok(json!(checkpoints.redo_tool().await)),
        None => window.say("history.nothingToRedo").await.map(|()| json!(false)),
    }
}

pub(crate) async fn show_history(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let Some(checkpoints) = window.checkpoints() else { return window.say("history.noOperations").await.map(|()| Value::Null) };
    if let Some(operation) = checkpoints.choose_tool_operation().await {
        window.editor.show_virtual_document("operation.json", &js::stringify_pretty(&operation)?).await?;
    }
    Ok(Value::Null)
}

pub(crate) async fn clear_history(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    match window.checkpoints() {
        Some(checkpoints) => checkpoints.clear_tool_history(),
        None => window.say("history.cleared").await?,
    }
    Ok(Value::Null)
}
