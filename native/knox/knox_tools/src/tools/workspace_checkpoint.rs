// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_workspace_checkpoint` (`implementations/workspaceCheckpoint.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, flag, number, required, text};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::checkpoint::*;
use knox_types::{ContextItem, WorkspaceCheckpoints};
use knox_util::i18n::t_with;
use knox_util::js;
use serde_json::json;

pub struct WorkspaceCheckpoint;

#[async_trait]
impl BuiltinTool for WorkspaceCheckpoint {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::WORKSPACE_CHECKPOINT,
            titles: ["workspaceCheckpointToolTitle", "workspaceCheckpointToolWants", "workspaceCheckpointToolRuns", "workspaceCheckpointToolRan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Create, list, diff, preview, pin, restore, delete, or branch workspace file checkpoints (not Memory Brain snapshots).

Use this when the user asks to rewind files, mark a restore point, compare to a saved workspace state, park dirty files, follow a file across renames, or switch a checkpoint line.
- list: recent checkpoints (id, label, branch, time, file count)
- create: snapshot the current workspace (optional label)
- create_branch: fork a checkpoint line (not git) at a snapshot
- switch_branch: check out a checkpoint line's head (always asks). Dirty files are stashed first.
- checkout: check out one checkpoint (detached if it is not a branch head; always asks). Dirty files are stashed first.
- cherry_pick: apply one checkpoint's delta onto the current line (always asks). Conflicts write markers and leave HEAD unchanged.
- revert: apply the inverse of one checkpoint onto the current line (always asks). Later turns stay. Conflicts write markers and leave HEAD unchanged.
- merge_continue: finish an in-progress merge / cherry-pick / revert after conflicts are resolved (always asks).
- merge_abort: restore the pre-merge tree and clear merge state (always asks).
- diff: file list + hunk counts vs the live workspace or another checkpoint (no writes)
- preview_restore: restore-oriented file list + hunk counts vs the live workspace (no writes)
- pin / unpin: keep or allow eviction of a checkpoint
- restore: rewind files to a checkpoint id (always asks the user; never auto-run). Set rewind_memory=true to also roll back Memory Brain and later episodic turns.
- delete: remove a checkpoint (always asks the user; never auto-run)
- stash: park dirty files, then restore the current checkpoint head (always asks). Optional label is the stash note.
- stash_list: stash stack (id, note, file count). No writes.
- stash_pop: apply the latest stash (or stash_id) and drop it (always asks). Conflicts leave the working tree unchanged.
- file_history: unique versions of one path, following renames (readonly). Set follow=false for path-exact.
- blame: per-line origin table for one path (readonly). Follows renames. Binary files are unsupported.
- materialize_worktree: reconstruct a checkpoint into an isolated folder outside the project (always asks).
- remove_worktree: delete a materialized worktree (always asks).
- list_worktrees: registered isolated worktrees (readonly).
- bisect_start / bisect_good / bisect_bad / bisect_skip / bisect_reset / bisect_run: binary-search a regression in a worktree (always ask).
- export_patch: unified diff for one checkpoint vs its parent (readonly). Includes Knox trailer. Skips binary files.
- apply_patch: apply a unified patch onto the live tree via three-way merge (always asks). Success creates a checkpoint tagged patch. Conflicts write nothing.

Prefer this over shell git reset for agent-created snapshots. Memory Brain entries are builtin_memory, not this tool."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "list",
                            "create",
                            "create_branch",
                            "switch_branch",
                            "checkout",
                            "cherry_pick",
                            "revert",
                            "merge_continue",
                            "merge_abort",
                            "diff",
                            "preview_restore",
                            "pin",
                            "unpin",
                            "restore",
                            "delete",
                            "stash",
                            "stash_list",
                            "stash_pop",
                            "file_history",
                            "blame",
                            "materialize_worktree",
                            "remove_worktree",
                            "list_worktrees",
                            "bisect_start",
                            "bisect_good",
                            "bisect_bad",
                            "bisect_skip",
                            "bisect_reset",
                            "bisect_run",
                            "export_patch",
                            "apply_patch",
                        ],
                        "description": "list | create | create_branch | switch_branch | checkout | cherry_pick | revert | merge_continue | merge_abort | diff | preview_restore | pin | unpin | restore | delete | stash | stash_list | stash_pop | file_history | blame | materialize_worktree | remove_worktree | list_worktrees | bisect_start | bisect_good | bisect_bad | bisect_skip | bisect_reset | bisect_run | export_patch | apply_patch",
                    },
                    "name": {"type": "string", "description": "[create_branch | switch_branch] Checkpoint-line name (not git)"},
                    "branch_id": {"type": "string", "description": "[switch_branch] Branch id from list / create_branch. Used when name is omitted"},
                    "label": {
                        "type": "string",
                        "description": "[create] Optional checkpoint description. [create_branch] Optional branch note. [stash] Optional stash note",
                    },
                    "stash_id": {"type": "string", "description": "[stash_pop] Stash id from stash_list. Defaults to the latest stash when omitted"},
                    "checkpoint_id": {
                        "type": "string",
                        "description": "[diff | preview_restore | pin | unpin | restore | delete | create_branch | checkout | cherry_pick | revert | materialize_worktree | export_patch] Checkpoint id from list. create_branch defaults to the newest checkpoint when omitted",
                    },
                    "compare_to_checkpoint_id": {"type": "string", "description": "[diff] Other checkpoint id. Defaults to the previous checkpoint when omitted."},
                    "compare_to_workspace": {
                        "type": "boolean",
                        "description": "[diff] Compare against the live workspace instead of another checkpoint. Default false.",
                    },
                    "rewind_memory": {
                        "type": "boolean",
                        "description": "[restore] Also rewind Memory Brain and later episodic turns. Default false — restore stays an explicit mode.",
                    },
                    "path": {
                        "type": "string",
                        "description": "[file_history | blame] Workspace-relative path. Follows renames unless follow=false.",
                    },
                    "at_checkpoint_id": {"type": "string", "description": "[blame] Blame the file as of this checkpoint instead of the live workspace."},
                    "worktree_id": {"type": "string", "description": "[remove_worktree] Worktree id from list_worktrees"},
                    "good_checkpoint_id": {"type": "string", "description": "[bisect_start] Known-good ancestor. Defaults to the branch base."},
                    "command": {
                        "type": "string",
                        "description": "[bisect_run] Oracle command in the bisect worktree. Exit 0 = good, 1–127 = bad, 125 = skip.",
                    },
                    "patch": {"type": "string", "description": "[apply_patch] Unified diff text (git-style headers + X-Knox-Checkpoint trailer)."},
                    "follow": {"type": "boolean", "description": "[file_history] Walk renamedFrom / similarity (default true)."},
                    "limit": {"type": "number", "description": "[list] Max rows (default 15, max 50)"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let action = required(&args, "action")?;
        let subject = subject(action, &args)?;
        let (description, content) = match cx.ide.checkpoints() {
            Some(host) => act(action, subject, &args, &*host, cx).await?,
            None => ("unavailable".into(), unavailable(action)),
        };
        Ok(vec![ContextItem::new("workspace-checkpoint", description, content)])
    }
}

/// Lists longer than this are cut.
const MAX_PATHS: usize = 20;

/// What the user sees of the answer, and what the model reads.
type Answer = (String, String);

fn answer(description: impl Into<String>, content: impl Into<String>) -> Answer {
    (description.into(), content.into())
}

fn unavailable(action: &str) -> String {
    let kind = match action {
        "list" | "create" => return "Workspace checkpoints are only available in the VS Code host.".into(),
        "preview_restore" => "preview",
        "unpin" => "pin",
        _ => action,
    };
    format!("Workspace checkpoint {kind} is only available in the VS Code host.")
}

/// The checkpoint, file, command or patch of a call; it is missing before anything else is.
fn subject<'a>(action: &str, args: &'a Args) -> Result<&'a str> {
    let first = |keys: [&str; 2]| keys.iter().find_map(|key| text(args, key)).map_or_else(|| required(args, keys[0]), Ok);
    match action {
        "checkout"
        | "cherry_pick"
        | "revert"
        | "diff"
        | "preview_restore"
        | "pin"
        | "unpin"
        | "restore"
        | "delete"
        | "bisect_start"
        | "materialize_worktree"
        | "export_patch" => required(args, "checkpoint_id"),
        "file_history" | "blame" => first(["path", "relative_path"]),
        "remove_worktree" => first(["worktree_id", "stash_id"]),
        "bisect_run" => required(args, "command"),
        "apply_patch" => {
            let patch = ["patch", "patch_text"].iter().find_map(|key| args.get(*key)?.as_str().filter(|patch| !js::trim(patch).is_empty()));
            patch.map_or_else(|| required(args, "patch"), Ok)
        }
        "list" | "create" | "create_branch" | "switch_branch" | "merge_continue" | "merge_abort" | "stash" | "stash_list" | "stash_pop" | "bisect_good"
        | "bisect_bad" | "bisect_skip" | "bisect_reset" | "list_worktrees" => Ok(""),
        _ => bail!("Unknown workspace checkpoint action: {action}"),
    }
}

async fn act(action: &str, subject: &str, args: &Args, host: &dyn WorkspaceCheckpoints, cx: &ToolContext) -> Result<Answer> {
    let is_on = |keys: [&str; 2]| keys.iter().any(|key| flag(args, key) == Some(true));
    let label = text(args, "label");
    Ok(match action {
        "list" => {
            let limit = number(args, "limit").map_or(15, |limit| limit.clamp(1.0, 50.0) as usize);
            let rows = host.list(Some(limit)).await?;
            let content = if rows.is_empty() { "No workspace checkpoints in this workspace.".into() } else { numbered(&rows, checkpoint_line) };
            answer(listed(rows.len(), "checkpoint", "s"), content)
        }
        "create" => {
            let label = label.unwrap_or("Agent workspace checkpoint");
            match host.create(Some(label), cx.soul.session_id.as_deref()).await? {
                Some(id) => answer("created", format!("Created workspace checkpoint {id} ({label}).")),
                None => answer("skipped", "No checkpoint was created (host skipped or uninitialized)."),
            }
        }
        "create_branch" => {
            let name = required(args, "name")?.to_string();
            let own = |text: Option<&str>| text.map(str::to_string);
            let request = CreateBranchRequest { name, checkpoint_id: own(text(args, "checkpoint_id")), description: own(label) };
            let result = host.create_branch(request).await?;
            let (name, id, head) = (known(&result.name), known(&result.branch_id), known(&result.head_checkpoint_id));
            let done = format!("Created checkpoint branch {name} ({id}) at {head}.");
            outcome(result.success, "branched", done, "create branch", &result.message)
        }
        "switch_branch" => {
            let (name, id) = (text(args, "name"), text(args, "branch_id").or_else(|| text(args, "branchId")));
            let Some(asked) = id.or(name) else { bail!(t_with("missingRequiredParam", &[("param", &"name or branch_id")])) };
            let result = host.switch_branch(id, name).await?;
            let branch = result.branch_id.as_deref().unwrap_or(asked);
            let stashed = stashed(result.stashed, &result.stash_id);
            let done = format!("Switched to checkpoint branch {branch} at {}.{stashed}", known(&result.head_checkpoint_id));
            outcome(result.success, "switched", done, "switch branch", &result.message)
        }
        "checkout" => {
            let result = host.checkout(subject).await?;
            let (description, verb) = if result.detached == Some(true) { ("detached", "Detached checkout of") } else { ("checked out", "Checked out") };
            let id = result.checkpoint_id.as_deref().unwrap_or(subject);
            let done = format!("{verb} {id}.{}", stashed(result.stashed, &result.stash_id));
            outcome(result.success, description, done, &format!("check out {subject}"), &result.message)
        }
        "cherry_pick" => {
            let result = host.cherry_pick(subject).await?;
            if !result.conflicts.is_empty() {
                return Ok(conflicts("Cherry-pick stopped; resolve markers and continue, or abort. Conflicts", &result));
            }
            if result.empty == Some(true) {
                return Ok(answer("empty", format!("Nothing to cherry-pick from {subject} — those changes are already on the current line.")));
            }
            let done = format!("Cherry-picked {subject} onto the current line as {}.", known(&result.checkpoint_id));
            outcome(result.success, "cherry-picked", done, &format!("cherry-pick {subject}"), &result.message)
        }
        "revert" => {
            let result = host.revert(subject).await?;
            if !result.conflicts.is_empty() {
                return Ok(conflicts("Revert stopped; resolve markers and continue, or abort. Conflicts", &result));
            }
            if result.empty == Some(true) {
                return Ok(answer("empty", format!("Nothing to revert from {subject} — those changes are already undone on the current line.")));
            }
            let id = known(&result.checkpoint_id);
            let done = format!("Reverted {subject} onto the current line as {id}. The original checkpoint is still in history.");
            outcome(result.success, "reverted", done, &format!("revert {subject}"), &result.message)
        }
        "merge_continue" => {
            let result = host.continue_merge().await?;
            if !result.conflicts.is_empty() {
                return Ok(conflicts("Merge continue stopped. Unresolved", &result));
            }
            let done = format!("Finished the in-progress operation as {}.", known(&result.checkpoint_id));
            outcome(result.success, "continued", done, "continue", &result.message)
        }
        "merge_abort" => {
            let result = host.abort_merge().await?;
            outcome(result.success, "aborted", "Aborted the in-progress merge and restored the pre-merge tree.".into(), "abort", &result.message)
        }
        "diff" => {
            let other = text(args, "compare_to_checkpoint_id").or_else(|| text(args, "compareToCheckpointId"));
            let request = DiffRequest {
                checkpoint_id: subject.into(),
                compare_to_checkpoint_id: other.map(str::to_string),
                compare_to_workspace: is_on(["compare_to_workspace", "compareToWorkspace"]),
            };
            match host.diff(request).await? {
                Some(summary) => answer("diff", diff_text(&summary)),
                None => answer("failed", format!("No diff for {subject} (missing checkpoint or host could not reconstruct it).")),
            }
        }
        "preview_restore" => match host.preview_restore(subject).await? {
            Some(preview) => answer("preview", preview_text(subject, &preview)),
            None => answer("failed", format!("No restore preview for {subject} (missing checkpoint or host could not reconstruct it).")),
        },
        "pin" | "unpin" => {
            let result = host.pin(subject, action == "pin").await?;
            let verb = if action == "pin" { "Pinned" } else { "Unpinned" };
            outcome(result.success, action, format!("{verb} checkpoint {subject}."), &format!("{action} {subject}"), &result.message)
        }
        "restore" => {
            let rewind_memory = is_on(["rewind_memory", "rewindMemory"]);
            restored_text(subject, rewind_memory, &host.restore(RestoreRequest { checkpoint_id: subject.into(), rewind_memory }).await?)
        }
        "delete" => {
            let result = host.delete(subject).await?;
            outcome(result.success, "deleted", format!("Deleted checkpoint {subject}."), &format!("delete {subject}"), &result.message)
        }
        "stash" => {
            let result = host.stash(label).await?;
            if result.empty == Some(true) {
                return Ok(answer("empty", "Nothing to stash — the working tree matches the current checkpoint."));
            }
            let done = format!("Stashed {} file(s) as {}.", result.file_count.unwrap_or(0), known(&result.stash_id));
            outcome(result.success, "stashed", done, "stash", &result.message)
        }
        "stash_list" => {
            let rows = host.stashes().await?;
            if rows.is_empty() {
                return Ok(answer("listed 0 stashes", "The stash stack is empty."));
            }
            let line = |row: &StashSummary| format!("{}  {}{} files={}", row.id, row.created, field("note", row.message.as_deref()), row.file_count);
            answer(listed(rows.len(), "stash", "es"), numbered(&rows, line))
        }
        "stash_pop" => {
            let result = host.pop_stash(text(args, "stash_id")).await?;
            if result.empty == Some(true) {
                return Ok(answer("empty", "The stash stack is empty."));
            }
            if !result.conflicts.is_empty() {
                return Ok(conflicts("Stash apply stopped; working tree unchanged. Conflicts", &result));
            }
            let done = format!("Popped stash {}. {}.", known(&result.stash_id), changed_files(&result));
            outcome(result.success, "popped", done, "pop stash", &result.message)
        }
        "file_history" => {
            let follow = flag(args, "follow") != Some(false);
            let versions = host.file_history(subject, follow).await?;
            if versions.is_empty() {
                return Ok(answer("listed 0 versions", format!("No checkpoint versions found for {subject}.")));
            }
            let line = |version: &FileHistoryEntry| {
                let state = if version.deleted { " deleted" } else { "" };
                let origin = field("was", Some(version.relative_path.as_str()).filter(|path| *path != subject));
                let hash = field("hash", version.hash.as_deref().map(|hash| js::truncate(hash, 8)));
                format!("{}  {}{state}{origin}{hash}  {}", version.checkpoint_id, version.created, version.description)
            };
            let follow = if follow { "on" } else { "off" };
            let content = format!("File history for {subject} (follow={follow}). No files written.\n{}", numbered(&versions, line));
            answer(listed(versions.len(), "version", "s"), content)
        }
        "blame" => {
            let at = text(args, "at_checkpoint_id");
            blame_text(subject, at, &host.blame(subject, at).await?)
        }
        "bisect_start" => {
            let result = host.start_bisect(subject, text(args, "good_checkpoint_id")).await?;
            let going = format!("Bisecting; current {} ({} left).", known(&result.current_id), result.remaining);
            bisect(&result, "started", going, "start")
        }
        "bisect_good" | "bisect_bad" | "bisect_skip" => {
            let (verdict, name) = match action {
                "bisect_good" => (BisectVerdict::Good, "good"),
                "bisect_skip" => (BisectVerdict::Skip, "skip"),
                _ => (BisectVerdict::Bad, "bad"),
            };
            let result = host.mark_bisect(verdict).await?;
            let going = format!("Marked {name}; current {} ({} left).", known(&result.current_id), result.remaining);
            bisect(&result, "stepped", going, "mark")
        }
        "bisect_run" => {
            let result = host.run_bisect(subject).await?;
            bisect(&result, "ran", format!("Bisect still running ({} left).", result.remaining), "run")
        }
        "bisect_reset" => {
            let result = host.reset_bisect().await?;
            outcome(result.success, "reset", "Bisect cleared. The main workspace was not rewritten.".into(), "reset bisect", &result.message)
        }
        "list_worktrees" => {
            let rows = host.worktrees().await?;
            if rows.is_empty() {
                return Ok(answer("listed 0 worktrees", "No isolated checkpoint worktrees."));
            }
            let line = |row: &WorktreeSummary| format!("{}  {}  {}  files={}", row.id, row.checkpoint_id, row.path, row.file_count);
            answer(listed(rows.len(), "worktree", "s"), numbered(&rows, line))
        }
        "materialize_worktree" => {
            let result = host.materialize_worktree(subject).await?;
            let (id, path) = (known(&result.worktree_id), known(&result.path));
            let done = format!("Opened worktree {id} at {path} ({} files).", result.file_count.unwrap_or(0));
            outcome(result.success, "materialized", done, &format!("materialize {subject}"), &result.message)
        }
        "remove_worktree" => {
            let result = host.remove_worktree(subject).await?;
            outcome(result.success, "removed", format!("Removed worktree {subject}."), &format!("remove {subject}"), &result.message)
        }
        "export_patch" => {
            let result = host.export_patch(subject).await?;
            let done = format!("{}\nNo files written.", known(&result.patch));
            outcome(result.success, "exported", done, &format!("export patch for {subject}"), &result.message)
        }
        "apply_patch" => {
            let result = host.apply_patch(subject).await?;
            if !result.conflicts.is_empty() {
                return Ok(conflicts("Patch stopped; working tree unchanged. Conflicts", &result));
            }
            let done = format!("Applied patch as {}. {}.", known(&result.checkpoint_id), changed_files(&result));
            outcome(result.success, "applied", done, "apply patch", &result.message)
        }
        _ => bail!("Unknown workspace checkpoint action: {action}"),
    })
}

/// What the host tells about a success; it is there then.
fn known(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or_default()
}

fn reason(message: &Option<String>) -> &str {
    message.as_deref().filter(|message| !message.is_empty()).unwrap_or("unknown error")
}

fn outcome(success: bool, description: &str, done: String, verb: &str, message: &Option<String>) -> Answer {
    if success { answer(description, done) } else { answer("failed", format!("Could not {verb}: {}", reason(message))) }
}

fn conflicts(what: &str, result: &ApplyResult) -> Answer {
    let paths: Vec<&str> = result.conflicts.iter().map(|conflict| conflict.path.as_str()).collect();
    answer("conflicts", format!("{what}: {}", paths.join(", ")))
}

fn bisect(result: &BisectResult, step: &str, going: String, verb: &str) -> Answer {
    let content = match result.first_bad_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) if verb == "run" => format!("First bad checkpoint is {id} after {} step(s).", result.steps.unwrap_or(0)),
        Some(id) => format!("First bad checkpoint is {id}."),
        None => going,
    };
    outcome(result.success, if result.done { "found" } else { step }, content, &format!("{verb} bisect"), &result.message)
}

fn stashed(is_stashed: Option<bool>, id: &Option<String>) -> String {
    if is_stashed == Some(true) { format!(" Stashed dirty files as {}.", known(id)) } else { String::new() }
}

fn listed(count: usize, what: &str, plural: &str) -> String {
    format!("Listed {count} {what}{}", if count == 1 { "" } else { plural })
}

fn numbered<T>(rows: &[T], line: impl Fn(&T) -> String) -> String {
    rows.iter().enumerate().map(|(index, row)| format!("{}. {}", index + 1, line(row))).collect::<Vec<_>>().join("\n")
}

fn field(name: &str, value: Option<&str>) -> String {
    value.filter(|value| !value.is_empty()).map(|value| format!(" {name}={value}")).unwrap_or_default()
}

fn checkpoint_line(row: &CheckpointSummary) -> String {
    let label = row.label.as_deref().filter(|label| !label.is_empty());
    let more = match label {
        Some(label) if !row.description.is_empty() && label != row.description => format!(" ({})", row.description),
        _ => String::new(),
    };
    let title = field("label", Some(label.unwrap_or(&row.description)));
    let files = row.file_count.map(|count| format!(" files={count}")).unwrap_or_default();
    let (branch, session) = (field("branch", row.branch.as_deref()), field("session", row.session_id.as_deref()));
    format!("{}  {}{title}{more}{branch}{files}{session}", row.id, row.created)
}

fn written_files<'a>(paths: impl IntoIterator<Item = &'a String>) -> String {
    let paths: Vec<&str> = paths.into_iter().map(String::as_str).collect();
    match paths.len() {
        0 => "0 files written from reconstructed tree".into(),
        1 => format!("1 file written: {}", paths[0]),
        count @ 2..=MAX_PATHS => format!("{count} files written: {}", paths.join(", ")),
        count => format!("{count} files from reconstructed tree"),
    }
}

fn changed_files(result: &ApplyResult) -> String {
    written_files(result.restored_files.iter().chain(&result.removed_files))
}

/// Files with a remark, on a line of their own.
fn remarks<'a>(label: &str, rows: impl ExactSizeIterator<Item = (&'a String, &'a String)>) -> String {
    let count = rows.len();
    if count == 0 {
        return String::new();
    }
    let shown: Vec<String> = rows.take(10).map(|(path, remark)| format!("{path} ({remark})")).collect();
    let more = if count > 10 { format!("; +{} more", count - 10) } else { String::new() };
    format!("\n{label} ({count}): {}{more}", shown.join("; "))
}

fn skipped_files(files: &[SkippedFile]) -> String {
    remarks("Skipped at capture", files.iter().map(|file| (&file.path, &file.reason)))
}

fn restored_text(id: &str, rewind_memory: bool, result: &RestoreResult) -> Answer {
    let files = written_files(&result.restored_files);
    let failed = remarks("Failed", result.failed_files.iter().map(|file| (&file.path, &file.error)));
    let skipped = skipped_files(&result.skipped_files);
    let memory = if result.memory_rewound == Some(true) {
        let message = result.memory_message.as_deref().filter(|message| !message.is_empty());
        format!(" Memory rewound{}.", message.map(|message| format!(" ({message})")).unwrap_or_default())
    } else if rewind_memory {
        " Memory rewind was requested but nothing linked was rolled back.".into()
    } else {
        String::new()
    };
    if result.success {
        return answer("restored", format!("Restored checkpoint {id}. {files}.{memory}{failed}{skipped}"));
    }
    let files = if result.restored_files.is_empty() { String::new() } else { format!(". {files}.") };
    answer("failed", format!("Restore failed: {}{files}{failed}{skipped}{memory}", reason(&result.message)))
}

fn changes(what: &str, additions: u32, deletions: u32, hunks: u32) -> String {
    format!("[{what} +{additions}/-{deletions}, {hunks} hunk{}]", if hunks == 1 { "" } else { "s" })
}

fn cut<T>(files: &[T], line: impl Fn(&T) -> String) -> String {
    let more = if files.len() > MAX_PATHS { format!("; +{} more", files.len() - MAX_PATHS) } else { String::new() };
    format!("{}{more}", files.iter().take(MAX_PATHS).map(line).collect::<Vec<_>>().join("\n"))
}

fn preview_text(id: &str, preview: &RestorePreview) -> String {
    let RestorePreview { description, modified, added, deleted, files, .. } = preview;
    let header = format!("Restore preview for {id} ({description}): {modified} modified, {added} added, {deleted} deleted. No files written.");
    if files.is_empty() {
        return format!("{header} Workspace already matches this checkpoint.");
    }
    let line = |file: &RestorePreviewFile| format!("{} {}", file.relative_path, changes(&file.action, file.additions, file.deletions, file.hunk_count));
    format!("{header}\n{}{}", cut(files, line), skipped_files(&preview.skipped_files))
}

fn diff_text(summary: &CheckpointDiffSummary) -> String {
    let CheckpointDiffSummary { old_checkpoint, new_checkpoint, files } = summary;
    let named = |checkpoint: &CheckpointRef| format!("{} ({})", checkpoint.id, checkpoint.description);
    let (old, count) = (old_checkpoint.as_ref().map_or_else(|| "none".into(), named), files.len());
    let header = format!("Diff {old} → {}: {count} file{}. No files written.", named(new_checkpoint), if count == 1 { "" } else { "s" });
    if files.is_empty() {
        return format!("{header} No content differences.");
    }
    let line = |file: &CheckpointDiffFile| {
        let origin = file.old_path.as_deref().filter(|path| !path.is_empty()).map(|path| format!(" ← {path}")).unwrap_or_default();
        format!("{}{origin} {}", file.relative_path, changes(&file.status, file.additions, file.deletions, file.hunk_count))
    };
    format!("{header}\n{}", cut(files, line))
}

fn blame_text(path: &str, at: Option<&str>, result: &BlameResult) -> Answer {
    if let Some(reason) = result.unsupported.as_deref().filter(|reason| !reason.is_empty()) {
        return answer("unsupported", format!("Blame is not available for {path} ({reason})."));
    }
    if result.ranges.is_empty() {
        return answer("listed 0 ranges", format!("No blame ranges for {path}."));
    }
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let line = |range: &BlameRange| {
        let BlameRange { start_line, end_line, checkpoint_id, .. } = range;
        let lines = if start_line == end_line { start_line.to_string() } else { format!("{start_line}-{end_line}") };
        let title = filled(&range.label).or_else(|| filled(&range.description)).map(|title| format!("  {title}")).unwrap_or_default();
        let origin = field("was", range.origin_path.as_deref().filter(|origin| *origin != path));
        format!("{lines}  {}{title}{origin}", checkpoint_id.as_deref().unwrap_or("unknown"))
    };
    let at = at.map(|id| format!(" at {id}")).unwrap_or_default();
    let ranges = result.ranges.iter().map(line).collect::<Vec<_>>().join("\n");
    answer(listed(result.ranges.len(), "range", "s"), format!("Blame for {path}{at}. No files written.\n{ranges}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, TestCheckpoints, args, context};
    use knox_types::Soul;
    use serde::Deserialize;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    #[derive(Deserialize)]
    struct Row {
        args: Value,
        /// What the host says; without it there is no host.
        answer: Option<Vec<Value>>,
        calls: Vec<String>,
        result: Value,
    }

    /// Every action, with what the host was asked and what the model read in 2.x.
    #[tokio::test]
    async fn answers_are_those_of_2x() {
        let rows: Vec<Row> = serde_json::from_str(include_str!("../../fixtures/workspace_checkpoints.json")).unwrap();
        for Row { args: call, answer, calls, result } in rows {
            let ide = MemoryIde::with([]);
            let host = answer.map(|answers| Arc::new(TestCheckpoints { answers: Mutex::new(answers.into()), ..TestCheckpoints::default() }));
            ide.0.checkpoints.lock().unwrap().clone_from(&host);
            let cx = ToolContext { soul: Soul { session_id: Some("sess-1".into()), ..Soul::default() }, ..context(ide) };
            let items = WorkspaceCheckpoint.run(args(call.clone()), &cx).await;
            let items = items.map_or_else(|error| json!(error.to_string()), |items| json!([items[0].name, items[0].description, items[0].content]));
            assert_eq!(items, result, "{call}");
            let asked = host.map(|host| host.calls.lock().unwrap().clone()).unwrap_or_default();
            assert_eq!(asked.iter().map(parsed).collect::<Vec<_>>(), calls.iter().map(parsed).collect::<Vec<_>>(), "{call}");
        }
    }

    /// The name and the arguments of a call, whose fields have no order.
    fn parsed(call: &String) -> (&str, Value) {
        let (name, args) = call.split_once(' ').unwrap();
        (name, serde_json::from_str(args).unwrap())
    }
}
