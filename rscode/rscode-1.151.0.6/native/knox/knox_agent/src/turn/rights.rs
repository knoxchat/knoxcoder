// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agents that a turn starts may do: no more than the turn itself. In 2.x a child ran every call that the policy did not deny, also
//! where its parent would have had to ask, and in Plan mode.

use super::agent_loop::Approval;
use super::chat::Permissions;
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::permissions::PendingCall;
use knox_config::tool_names::ASK_USER;
use knox_tools::context::{ParentRights, ToolContext};
use knox_types::Tool;
use knox_types::protocol::events::ChatTurnEvent;
use knox_util::crypto;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

pub struct TurnRights {
    pub permissions: Permissions,
    /// The names of all tools that the turn has, also of those that its model has to search for.
    pub tools: HashSet<String>,
    /// As [`LoopHost::emit`](super::agent_loop::LoopHost::emit). The question of a child is a [`ChatTurnEvent::ToolAsk`] with an id that no
    /// call of the turn has, and a [`ChatTurnEvent::ToolEnd`] says that it is over, whoever ended it.
    pub emit: Arc<dyn Fn(ChatTurnEvent) + Send + Sync>,
}

/// Takes the question back when it has an answer, or when the child is gone.
struct Asked<'a> {
    rights: &'a TurnRights,
    call_id: String,
    name: &'a str,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let (call_id, name) = (std::mem::take(&mut self.call_id), self.name.into());
        (self.rights.emit)(ChatTurnEvent::ToolEnd { call_id, name, ok: true, output: Vec::new(), error: None });
    }
}

#[async_trait]
impl ParentRights for TurnRights {
    fn offers(&self, tool: &Tool) -> bool {
        self.tools.contains(tool.name())
    }

    async fn allows(&self, tool: &Tool, args: &Value, cx: &ToolContext) -> Result<bool> {
        let tool_name = tool.name();
        if tool_name == ASK_USER {
            bail!("A subagent cannot ask the user. Say in your result what has to be decided.");
        }
        let call_id = format!("{}/{}", cx.tool_call_id.as_deref().unwrap_or("child"), crypto::uuid());
        let session_id = cx.soul.session_id.as_deref().unwrap_or_default();
        let call = PendingCall { tool_name, args, session_id, call_id: &call_id, cancel: &cx.cancel };
        let mut asked = None;
        let ask = async {
            let args = args.as_object().cloned().unwrap_or_default();
            asked = Some(Asked { rights: self, call_id: call_id.clone(), name: tool_name });
            (self.emit)(ChatTurnEvent::ToolAsk { call_id: call_id.clone(), name: tool_name.into(), args, awaits_user: false });
            Ok(())
        };
        let decision = self.permissions.check_in(cx.options.workspace_dirs.as_deref(), tool, call, ask).await?;
        Ok(decision == Approval::Allow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::chat::Allowed;
    use crate::turn::testing::{answering, tool};
    use knox_config::permissions::PermissionGate;
    use knox_config::tool_names::{EDIT_FILE, READ_FILE, RUN_TERMINAL_COMMAND};
    use knox_tools::context::CallOptions;
    use knox_tools::testing::{MemoryIde, context};
    use knox_types::{AgentPolicy, PermissionMode, PolicyAction, PolicyRule};
    use serde_json::json;
    use std::sync::Mutex;

    type Events = Arc<Mutex<Vec<ChatTurnEvent>>>;

    fn rights(mode: PermissionMode, plan_mode: bool, listen: impl Fn(&ChatTurnEvent) + Send + Sync + 'static) -> (TurnRights, Events) {
        let events = Events::default();
        let log = Arc::clone(&events);
        let emit = Arc::new(move |event: ChatTurnEvent| {
            log.lock().unwrap().push(event.clone());
            listen(&event);
        });
        let allowed = Allowed { gate: PermissionGate { mode, ..Default::default() }, plan_mode };
        (TurnRights { permissions: allowed.into(), tools: [READ_FILE.to_string()].into(), emit }, events)
    }

    fn child(session_id: &str) -> ToolContext {
        let mut cx = context(MemoryIde::with([]));
        (cx.soul.session_id, cx.tool_call_id) = (Some(session_id.into()), Some("task1".into()));
        cx
    }

    fn command() -> Value {
        json!({"command": "make"})
    }

    #[tokio::test]
    async fn a_child_asks_where_its_parent_would() {
        let (rights, events) = rights(PermissionMode::AcceptEdits, false, answering("asks", &[(true, false), (false, false), (true, true)]));
        let cx = child("asks");
        let terminal = tool(RUN_TERMINAL_COMMAND, false);
        assert!(rights.allows(&tool(EDIT_FILE, false), &json!({"filepath": "a.rs"}), &cx).await.unwrap());
        assert!(events.lock().unwrap().is_empty(), "edits need no question");
        for expected in [true, false, true, true] {
            assert_eq!(rights.allows(&terminal, &command(), &cx).await.unwrap(), expected);
        }
        let events = events.lock().unwrap();
        // The third answer was "always".
        assert_eq!(events.len(), 6);
        for question in events.chunks(2) {
            let [ChatTurnEvent::ToolAsk { call_id, name, args, awaits_user: false }, ChatTurnEvent::ToolEnd { call_id: ended, .. }] = question else {
                panic!("{question:?}");
            };
            assert!(call_id.starts_with("task1/") && call_id == ended);
            assert_eq!((name.as_str(), Value::Object(args.clone())), (RUN_TERMINAL_COMMAND, command()));
        }
    }

    #[tokio::test]
    async fn a_question_of_a_child_that_is_gone_is_taken_back() {
        let cx = child("gone");
        let cancel = cx.cancel.clone();
        let (rights, events) = rights(PermissionMode::AcceptEdits, false, move |_| cancel.cancel());
        assert!(rights.allows(&tool(RUN_TERMINAL_COMMAND, false), &command(), &cx).await.is_err());
        assert!(matches!(events.lock().unwrap()[..], [ChatTurnEvent::ToolAsk { .. }, ChatTurnEvent::ToolEnd { .. }]));
    }

    #[tokio::test]
    async fn a_child_only_reads_in_plan_mode() {
        let (rights, events) = rights(PermissionMode::FullAuto, true, |_| {});
        assert!(rights.allows(&tool(READ_FILE, true), &json!({"filepath": "a.rs"}), &child("plan")).await.unwrap());
        let denied = rights.allows(&tool(EDIT_FILE, false), &json!({"filepath": "a.rs"}), &child("plan")).await.unwrap_err();
        assert!(format!("{denied:?}").contains("leave Plan mode"), "{denied:?}");
        assert!(rights.allows(&tool(ASK_USER, true), &json!({}), &child("plan")).await.is_err());
        assert!(events.lock().unwrap().is_empty());
        assert!(rights.offers(&tool(READ_FILE, true)) && !rights.offers(&tool(EDIT_FILE, false)));
    }

    /// The files of a child in a worktree are not in the folders of the window.
    #[tokio::test]
    async fn the_policy_counts_from_the_folder_of_the_child() {
        let (rights, _) = rights(PermissionMode::FullAuto, false, |_| {});
        rights.permissions.update(|allowed| {
            allowed.gate.workspace_dirs = vec!["/ws".into()];
            let paths = Some(vec![PolicyRule { pattern: "secret/**".into(), action: PolicyAction::Deny }]);
            allowed.gate.policy = Some(AgentPolicy { paths, ..Default::default() });
        });
        let mut cx = child("worktree");
        cx.options = Arc::new(CallOptions { workspace_dirs: Some(vec!["/tree".into()]), ..Default::default() });
        for (file, allowed) in [("/tree/secret/key", false), ("/tree/src/a.rs", true)] {
            assert_eq!(rights.allows(&tool(EDIT_FILE, false), &json!({"filepath": file}), &cx).await.unwrap(), allowed, "{file}");
        }
    }
}
