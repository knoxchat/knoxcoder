// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_apply_patch` (`implementations/applyPatch.ts`). [`knox_config::patch`] reads patches, [`crate::edit::patch`] finds their
//! places.

use crate::context::{CallOptions, ToolContext};
use crate::edit::patch::{FileChange, apply_hunks, preview, summary};
use crate::rust_defaults;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec};
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::patch::{self, PatchOp};
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::i18n::t_with;
use knox_util::js;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct ApplyPatch;

fn patch_text(args: &Args) -> &str {
    args.get("patch").and_then(Value::as_str).unwrap_or_default()
}

#[async_trait]
impl BuiltinTool for ApplyPatch {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::APPLY_PATCH,
            titles: ["applyPatch", "wouldLikeToApplyPatch", "isApplyingPatch", "hasAppliedPatch"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Apply a Codex-style multi-file patch atomically.

Use this only when one call should change several files. Prefer builtin_edit_file for one file (including several disjoint replacements). Prefer builtin_write_file for a full rewrite.
Never apply patches via the terminal (patch, sed, git apply).
Add File overwrites if the path already exists (same as write). Hunks tolerate indent, trailing-whitespace, quote/dash drift, stale context (git fuzz), partial first/last lines, and unified-diff ---/+++ wrappers.

Format:
*** Begin Patch
*** Add File: path/to/new.ts
+contents
*** Update File: path/to/existing.ts
@@
 context
-old
+new
*** Delete File: path/to/gone.ts
*** End Patch

Rules:
- Read files before updating them so context matches.
- Hunks fail if the old side matches 0 times or more than once (add an @@ locator or more context). Indent, trailing whitespace, quote/dash drift, and unique deleted-line fallbacks are tolerated.
- All operations apply or none do."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["patch"],
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "Full apply_patch document starting with *** Begin Patch and ending with *** End Patch.",
                    },
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("patch", &["diff", "contents", "content", "text"])]
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    /// Some models send the patch as a list of lines.
    fn normalize(&self, args: &mut Args, _options: &CallOptions) {
        if let Some(Value::Array(lines)) = args.get("patch")
            && let Some(lines) = lines.iter().map(Value::as_str).collect::<Option<Vec<_>>>()
        {
            args.insert("patch".into(), lines.join("\n").into());
        }
    }

    fn written_paths(&self, args: &Args) -> Vec<String> {
        patch::file_paths(patch_text(args))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let text = patch_text(&args);
        if js::trim(text).is_empty() {
            bail!(t_with("missingRequiredParam", &[("param", &"patch")]));
        }
        let ops = patch::parse(text)?;
        let mut plan = Plan { cx, files: HashMap::new(), changes: Vec::new(), notes: Vec::new(), same: Vec::new() };
        for op in &ops {
            plan.add(op).await?;
        }
        let Plan { changes, notes, same, .. } = plan;
        if changes.is_empty() {
            let quoted = same.iter().map(|path| format!("\"{path}\"")).collect::<Vec<_>>().join(", ");
            let content = format!(
                "No changes written: applying this patch leaves {quoted} identical to what is on disk (already applied, or each hunk's removed and added lines are the same). Read the file to verify the result instead of re-sending the same patch."
            );
            return Ok(vec![ContextItem::new("apply_patch", format!("Already up to date: {}", same.join(", ")), content)]);
        }

        let shown: Vec<FileChange> = changes
            .iter()
            .map(|change| FileChange {
                path: &change.path,
                move_to: change.move_to.as_ref().map(|(path, _)| path.as_str()),
                before: change.before.as_deref(),
                after: change.after.as_deref(),
            })
            .collect();
        let files = shown.iter().map(|change| change.move_to.map_or_else(|| change.path.into(), |to| format!("{} -> {to}", change.path)));
        let files = files.collect::<Vec<String>>().join(", ");
        let count = changes.len();
        let description = format!("Applied patch ({count} file{}): {files}", if count == 1 { "" } else { "s" });
        let mut content = format!("Applied patch atomically.\n\n{}\n\n{}", summary(&ops), preview(&shown));
        if !notes.is_empty() {
            content.push_str(&format!("\n\n{}", notes.join("\n")));
        }
        if !same.is_empty() {
            content.push_str(&format!("\n\nSkipped (already up to date): {}", same.join(", ")));
        }

        let writer = Writer { tool: tool_names::APPLY_PATCH, action: "Apply patch" };
        Ok(match write::commit(cx, writer, changes).await.map_err(|failure| failure.explained(str::to_string))? {
            Written::Done(warnings) => [vec![ContextItem::new("apply_patch", description, content)], warnings].concat(),
            Written::Blocked(item) => vec![item],
        })
    }
}

/// What the operations of a patch do, before anything is written.
struct Plan<'a> {
    cx: &'a ToolContext,
    /// Files as the operations so far leave them, by URI: a patch may touch a file twice.
    files: HashMap<String, Option<String>>,
    changes: Vec<Change>,
    notes: Vec<String>,
    /// Files that already are what the patch wants. Failing would make models send it again, or repair what is right.
    same: Vec<String>,
}

impl Plan<'_> {
    async fn text(&self, uri: &str) -> Result<Option<String>> {
        if let Some(text) = self.files.get(uri) {
            return Ok(text.clone());
        }
        if !self.cx.ide.file_exists(uri).await? {
            return Ok(None);
        }
        Ok(Some(self.cx.ide.read_file(uri).await?))
    }

    async fn add(&mut self, op: &PatchOp) -> Result<()> {
        let (PatchOp::Add { path, .. } | PatchOp::Delete { path } | PatchOp::Update { path, .. }) = op;
        let uri = write::target(self.cx, path).await?;
        let before = self.text(&uri).await?;
        let there = || before.as_deref().ok_or_else(|| anyhow!(t_with("fileDoesNotExist", &[("filepath", path)])));
        let mut target = None;
        let after = match op {
            PatchOp::Add { content, .. } => Some(match &before {
                Some(before) if before == content => content.clone(),
                Some(_) => {
                    self.notes.push(t_with("patchAddFileOverwritten", &[("filepath", path)]));
                    content.clone()
                }
                // The patch itself has just deleted it: the crate is not new.
                None if self.files.contains_key(&uri) => content.clone(),
                None => {
                    let written = rust_defaults::apply(path, content).into_owned();
                    self.notes.push(rust_defaults::describe_rewrite(path, content, &written));
                    self.notes.retain(|note| !note.is_empty());
                    written
                }
            }),
            PatchOp::Delete { .. } => there().map(|_| None)?,
            PatchOp::Update { move_to, hunks, .. } => {
                let after = apply_hunks(there()?, hunks, path)?;
                if let Some(to) = move_to {
                    let to_uri = write::target(self.cx, to).await?;
                    if self.text(&to_uri).await?.is_some() {
                        bail!(t_with("patchMoveTargetExists", &[("filepath", to)]));
                    }
                    target = Some((to.clone(), to_uri));
                }
                Some(after)
            }
        };
        if target.is_none() && before == after {
            self.same.push(path.clone());
            return Ok(());
        }
        match &target {
            Some((_, to)) => self.files.extend([(to.clone(), after.clone()), (uri.clone(), None)]),
            None => drop(self.files.insert(uri.clone(), after.clone())),
        }
        self.changes.push(Change { path: path.clone(), uri, before, after, move_to: target });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
