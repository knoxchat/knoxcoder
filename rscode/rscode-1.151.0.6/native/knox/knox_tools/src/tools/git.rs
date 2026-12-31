// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Git, read and commit (`implementations/git.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct GitStatus;

#[async_trait]
impl BuiltinTool for GitStatus {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_STATUS,
            titles: ["gitStatus", "wouldLikeToGitStatus", "isGettingGitStatus", "hasGotGitStatus"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git status (branch + porcelain). Prefer this over shell `git status`.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}

pub struct GitDiff;

#[async_trait]
impl BuiltinTool for GitDiff {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_DIFF,
            titles: ["gitDiff", "wouldLikeToGitDiff", "isGettingGitDiff", "hasGotGitDiff"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git diff. staged=true for index only; omit for unstaged (or both if both=true). Prefer this over shell `git diff`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "staged": {"type": "boolean", "description": "If true, only `git diff --cached`."},
                    "both": {"type": "boolean", "description": "If true, include unstaged and staged diffs."},
                    "path": {"type": "string", "description": "Optional pathspec to limit the diff."},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}

pub struct GitLog;

#[async_trait]
impl BuiltinTool for GitLog {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_LOG,
            titles: ["gitLog", "wouldLikeToGitLog", "isGettingGitLog", "hasGotGitLog"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show recent git commits (oneline). search= pickaxe `git log -S` (commits that added/removed that string). regex= `git log -G`. Prefer this over shell `git log`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "max_count": {"type": "number", "description": "Number of commits (default 20, max 50)."},
                    "path": {"type": "string", "description": "Optional pathspec."},
                    "search": {
                        "type": "string",
                        "description": "Pickaxe string (`git log -S`). Commits that changed the number of occurrences of this string.",
                    },
                    "regex": {"type": "string", "description": "Pickaxe regex (`git log -G`)."},
                    "all": {"type": "boolean", "description": "If true, pass `--all`."},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}

pub struct GitBlame;

#[async_trait]
impl BuiltinTool for GitBlame {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_BLAME,
            titles: ["gitBlame", "wouldLikeToGitBlame", "isGettingGitBlame", "hasGotGitBlame"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git blame for a file (who last touched each line). Pass start_line/end_line on large files (default cap 200 lines). Prefer this over shell `git blame`.".into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {"type": "string", "description": "File to blame (workspace-relative)."},
                    "start_line": {"type": "number", "description": "1-based start line (`git blame -L`)."},
                    "end_line": {"type": "number", "description": "1-based end line."},
                    "max_lines": {"type": "number", "description": "Cap blame lines in the tool result (default 200, max 1000)."},
                    "rev": {"type": "string", "description": "Optional revision to blame (default working tree / HEAD)."},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}

pub struct GitCommit;

#[async_trait]
impl BuiltinTool for GitCommit {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_COMMIT,
            titles: ["gitCommit", "wouldLikeToGitCommit", "isGitCommitting", "hasGitCommitted"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Create a git commit from the current index (staged files).

Does not push, force, amend, or rebase. Prefer this over shell `git commit`.
If nothing is staged, set add_all=true to `git add -A` first, or add specific paths."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["message"],
                "properties": {
                    "message": {"type": "string", "description": "Commit message."},
                    "add_all": {"type": "boolean", "description": "If true, run `git add -A` before commit."},
                    "paths": {"type": "array", "items": {"type": "string"}, "description": "Optional paths to `git add` before commit."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
