// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tools and what a tool call gets to work with (`Tool` and `ToolExtras` in `core/index.d.ts`).

use crate::{AgentPolicy, CancellationToken, ContextItem, FunctionTag, Ide, Llm};
use anyhow::Result;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolFunction {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    #[serde(rename = "type", default)]
    pub kind: FunctionTag,
    pub function: ToolFunction,
    pub display_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_like_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_currently: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_already: Option<String>,
    pub readonly: bool,
    /// An http(s) endpoint for tools that are not built in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_url: Option<String>,
    pub group: String,
}

impl Tool {
    pub fn name(&self) -> &str {
        &self.function.name
    }
}

/// The agent, memory and checkpoint identity nested calls share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Soul {
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub readonly_memory: bool,
}

/// Middleware settings a nested call (a subagent's) inherits. `None` = the default.
#[derive(Clone, Debug, Default)]
pub struct ToolMiddlewareOptions {
    pub agent_policy: Option<AgentPolicy>,
    pub workspace_dirs: Option<Vec<String>>,
    pub default_max_files: Option<u32>,
    pub validate_args: Option<bool>,
    pub repair_args: Option<bool>,
    pub logging: Option<bool>,
    pub timeout_ms: Option<u64>,
    pub max_retries: Option<u32>,
    pub circuit_breaker: Option<bool>,
    /// Run the PreToolUse and PostToolUse hooks of the workspace.
    pub hooks: Option<bool>,
}

pub type PartialOutput = Arc<dyn Fn(Vec<ContextItem>) + Send + Sync>;
pub type ResolveModel = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<Arc<dyn Llm>>>> + Send + Sync>;

/// What a tool call works with. Cheap to clone: a wrapper (worktree, staged review, subagent) clones it and replaces
/// `ide`, which is what TypeScript's separate `fs`/`proc`/`search`/`git`/`term` ports were for (K-084).
#[derive(Clone)]
pub struct ToolExtras {
    pub ide: Arc<dyn Ide>,
    pub llm: Arc<dyn Llm>,
    pub tool: Arc<Tool>,
    /// Long-running tools stop promptly when it is cancelled.
    pub cancel: CancellationToken,
    /// A configured model by title (a custom subagent's `model:`).
    pub resolve_model: Option<ResolveModel>,
    pub tool_call_id: Option<String>,
    /// Output so far of a call that is still running.
    pub on_partial_output: Option<PartialOutput>,
    pub soul: Soul,
    /// ORG-022: the seat of a Department session (`knox_org`'s `OrgToolContext`); `builtin_org_*` tools refuse without it.
    pub org: Option<Arc<dyn Any + Send + Sync>>,
    pub middleware: ToolMiddlewareOptions,
}
