// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_git_bisect` (`implementations/gitBisect.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;
use std::time::Duration;

pub struct GitBisect;

#[async_trait]
impl BuiltinTool for GitBisect {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_BISECT,
            titles: ["gitBisect", "wouldLikeToGitBisect", "isGitBisecting", "hasGitBisected"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Git bisect loop for regressions. Prefer this over shell `git bisect` — it always `git bisect reset` on abort and never force-pushes.

Actions:
- start: begin (optional bad + good revs; default bad=HEAD).
- good / bad / skip: mark the current checkout (optional rev).
- run: execute command as the oracle (exit 0 = good, else bad). loop=true (default) continues until first bad or max_rounds. Use the workspace verifyCommand when it is the compile oracle.
- status: bisect log + visualize.
- reset: leave bisect (always do this when done)."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["start", "good", "bad", "skip", "run", "status", "reset"], "description": "Bisect step."},
                    "good": {"type": "string", "description": "Known-good rev for start."},
                    "bad": {"type": "string", "description": "Known-bad rev for start (default HEAD)."},
                    "rev": {"type": "string", "description": "Rev to mark for good/bad/skip."},
                    "command": {"type": "string", "description": "Oracle for action=run. Exit 0 = good. Not git push / force / reset --hard."},
                    "loop": {"type": "boolean", "description": "If true (default), keep marking until first bad or max_rounds."},
                    "max_rounds": {"type": "number", "description": "Cap for loop (default 32)."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(600))
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
