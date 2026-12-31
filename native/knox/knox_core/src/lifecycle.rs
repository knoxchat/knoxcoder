// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What happens before the first request of a turn and after its last answer (`host/extension/{nativeTurn,turnLabels}.ts`).

use crate::Core;
use knox_brain::soul::text::{Settled, settled_tools};
use knox_brain::soul::turn::label;
use knox_shell::build::verify::should_verify_tool;
use knox_tools::events::touched_files;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::turn::{FinishTurn, RecipeCaptureOutcome, StartTurn, StartedTurn, TurnTool};
use knox_util::log::Logger;
use std::sync::Arc;

const LOG: Logger = Logger("Turn");

/// The files in the arguments of a call.
fn files_of(tool: &TurnTool) -> Vec<String> {
    let args = knox_config::policy::parse_tool_args(tool.args.as_ref());
    args.map(|args| touched_files(&tool.name, &args)).unwrap_or_default()
}

/// What the tools of a turn did, for the memories that are made after it (`nativeTurnToolSummary`).
fn summary(tools: &[TurnTool]) -> String {
    let settled = |tool: &TurnTool| Settled { name: tool.name.clone(), status: tool.status.clone(), files: files_of(tool), ok: Some(tool.status == "done") };
    settled_tools(&tools.iter().map(settled).collect::<Vec<_>>())
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: StartTurn| async move { Ok(core.start_turn(&request).await) });
    core.on(|core, request: FinishTurn| async move { Ok(core.finish_turn(request).await) });
}

impl Core {
    async fn start_turn(&self, turn: &StartTurn) -> StartedTurn {
        self.intents.begin(&turn.session_id, &turn.user_message);
        let workspace_dir = self.workspace_dir().await;
        let memory_build_timeout_ms = self.memory.turn_started(turn, &workspace_dir).await;
        let recipe = self.recipes.turn_started(turn, &workspace_dir).await;
        StartedTurn { memory_build_timeout_ms, recipe_decision: recipe.decision, recipe_hint: recipe.hint }
    }

    async fn finish_turn(self: Arc<Self>, turn: FinishTurn) -> Option<RecipeCaptureOutcome> {
        self.memory.answered(&turn).await;
        self.label_checkpoints(&turn);
        let workspace_dir = self.workspace_dir().await;
        let captured = self.recipes.turn_ended(&turn, &workspace_dir).await;
        if captured.is_some() {
            self.messenger.send(UiEvent::MemoryChanged);
        }
        let tools = summary(&turn.turn_tools);
        if !turn.user_message.is_empty() || !turn.assistant_message.is_empty() || !tools.is_empty() {
            let (memory, messenger) = (Arc::clone(&self.memory), Arc::clone(&self.messenger));
            // Not `spawn`: what a turn taught is worth keeping, also when the window closes now.
            drop(self.runtime.spawn(async move {
                if memory.turn_ended(&turn, &tools, &workspace_dir).await {
                    messenger.send(UiEvent::MemoryChanged);
                }
            }));
        }
        captured
    }

    /// Names the checkpoints that the turn made after the request and the files it changed (MC-60).
    fn label_checkpoints(&self, turn: &FinishTurn) {
        let Some(ended) = self.intents.finish(&turn.session_id).filter(|ended| !ended.checkpoint_ids.is_empty()) else { return };
        let changed = turn.turn_tools.iter().filter(|tool| tool.status == "done" && should_verify_tool(&tool.name));
        let label = label(&ended.intent, &changed.flat_map(files_of).collect::<Vec<_>>());
        let Some(checkpoints) = self.ide.checkpoints().filter(|_| !label.is_empty()) else { return };
        self.spawn(async move {
            for id in ended.checkpoint_ids {
                if let Err(error) = checkpoints.set_label(&id, &label).await {
                    LOG.warn(format_args!("Labeling failed: {error:#}"));
                }
            }
        });
    }
}
