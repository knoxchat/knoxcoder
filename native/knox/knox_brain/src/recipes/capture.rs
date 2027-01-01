// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-14: a turn that changed files, and whose check passed, becomes a candidate recipe (`capture.ts`).
//!
//! The events say what happened, two checkpoints say which files differ. Nothing here reads the workspace beyond the checks
//! of the environment, and a capture never changes what the agent does.

use super::ports::Blobs;
use super::preconditions::{self, Workspace};
use super::replay::command_problem;
use super::store::{self, LIVE, Query, Reach};
use super::{NewRecipe, Oracle, Recipe, Status, Step, StepKind, family, intent, memory_link, promotion};
use crate::brain::Brain;
use crate::recipes::memory_link::Memories;
use crate::soul::oracle::Verdict;
use crate::soul::{Event, EventKind, Recorded, journal, text, turn};
use crate::store::LOG;
use crate::types::text_enum;
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_util::js;
use knox_util::redact::{contains_secret, is_sensitive_secret_file};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;

/// A bigger turn is a project, not a recipe.
pub const MAX_FILES: usize = 50;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_RECIPE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_COMMANDS: usize = 8;
const MAX_INTENT: usize = 2000;

text_enum! {
    /// Why a turn did not become a recipe.
    Skip {
        NoSession = "no_session", NoTurnMark = "no_turn_mark", HistoryTruncated = "history_truncated", NoMutation = "no_mutation",
        NoOracle = "no_oracle", OracleFailed = "oracle_failed", NoCheckpoint = "no_checkpoint", NoChanges = "no_changes",
        SecretDetected = "secret_detected", NoIntent = "no_intent", UserRefused = "user_refused", TooLarge = "too_large",
    } else NoChanges
}

/// A file that differs between the checkpoint before the turn and the one after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChange {
    /// Relative to the workspace, with `/`.
    pub path: String,
    /// The blob after the turn; `None` for a file that was deleted.
    pub hash: Option<String>,
    /// The blob before the turn; `None` for a file that was created.
    pub base_hash: Option<String>,
    /// The bytes cannot be redacted, so a turn with a secret is not captured.
    pub has_secret: bool,
    pub is_binary: bool,
    pub bytes: u64,
}

impl FileChange {
    /// `after` is the hash and the content of the blob after the turn.
    pub fn new(path: &str, base_hash: Option<&str>, after: Option<(&str, &[u8])>) -> Self {
        let content = after.map(|(_, content)| content).unwrap_or_default();
        let text = std::str::from_utf8(content).ok().filter(|text| !text.contains('\0'));
        Self {
            path: path.into(),
            hash: after.map(|(hash, _)| hash.into()),
            base_hash: base_hash.map(Into::into),
            has_secret: text.is_some_and(contains_secret),
            is_binary: text.is_none(),
            bytes: content.len() as u64,
        }
    }
}

/// The files that a turn changed, and the checkpoint that has them.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub checkpoint_id: String,
    pub files: Vec<FileChange>,
}

/// What a capture needs of the tools and the checkpoints. The app implements it.
#[async_trait]
pub trait Source: Blobs + Workspace {
    /// Takes a checkpoint and returns what differs from an earlier one. `None` when there is no checkpoint, or a changed file
    /// has no blob (checkpoints from before there were blobs): a recipe points at blobs.
    async fn changes_since(&self, checkpoint_id: &str) -> Result<Option<Changes>>;
    /// Whether a tool writes files (`should_verify_tool` of `knox_shell::build::verify`).
    fn writes_files(&self, tool: &str) -> bool;
    /// The files that a patch of `builtin_apply_patch` names.
    fn patch_paths(&self, patch: &str) -> Vec<String>;
    /// The command guard: why a command is dangerous.
    fn danger(&self, command: &str) -> Option<String>;
}

/// A tool call that the chat reports at the end of a turn. It fills in what the kept events no longer have.
#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub name: String,
    pub args: Value,
    /// Its status is `done`.
    pub is_done: bool,
}

/// A finished turn.
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn<'a> {
    pub project_id: &'a str,
    pub session_id: &'a str,
    pub message: &'a str,
    /// The events of the session ([`crate::soul::journal::Journal::events`]).
    pub events: &'a [Recorded],
    /// The id of the last event before the turn, 0 when there was none; `None` when nobody looked.
    pub mark: Option<i64>,
    /// The checkpoint that was current when the turn started, for a turn that made none itself.
    pub start_checkpoint_id: Option<&'a str>,
    pub tools: &'a [ToolCall],
    /// The user allows recipes that only run commands.
    pub allows_commands: bool,
    /// Files to keep although they look like build output.
    pub include: &'a [String],
    /// The setting `verifyCommand`, for a check that ran no command.
    pub verify_command: &'a str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Captured {
        recipe: Recipe,
        /// The same work was not known before.
        is_new: bool,
        is_promoted: bool,
    },
    Skipped(Skip),
}

const RUN_COMMAND: &str = "builtin_run_terminal_command";

type Danger<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The kept events, and after them the tool calls that none of them stands for.
fn events_of(turn: &Turn<'_>, mark: i64, source: &dyn Source) -> Vec<Recorded> {
    let key = |event: &Event| {
        let command = event.metadata.get("command").and_then(Value::as_str).unwrap_or_default().to_owned();
        (event.tool_name.clone().unwrap_or_default(), event.files.clone(), command)
    };
    let mut seen: HashSet<_> = turn.events.iter().map(|event| key(event)).collect();
    let mut out = turn.events.to_vec();
    for (tool, episodic_id) in turn.tools.iter().filter(|tool| tool.is_done).zip(mark + 1..) {
        let args = text::arguments(&tool.args);
        let command = args.as_ref().and_then(|args| args.get("command")).and_then(Value::as_str).map(js::trim).filter(|command| !command.is_empty());
        let event = Event {
            session_id: turn.session_id.into(),
            kind: EventKind::ToolSuccess,
            tool_name: Some(tool.name.clone()),
            files: text::files(&tool.name, &tool.args, |patch| source.patch_paths(patch)),
            ok: true,
            metadata: command.map(|command| ("command".to_owned(), json!(command))).into_iter().collect(),
            ..Event::default()
        };
        if seen.insert(key(&event)) {
            out.push(Recorded { event, episodic_id });
        }
    }
    out
}

/// The commands of the turn that may run again with the files, without the check itself.
fn commands(events: &[Recorded], mark: i64, check: Option<&str>, danger: Danger<'_>) -> Vec<String> {
    static SUMMARY: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?m)(?:exited \d+|killed):\s+(.+)$"));
    let check = check.map(js::trim);
    let is_run = |event: &&Recorded| event.episodic_id > mark && event.kind == EventKind::ToolSuccess && event.tool_name.as_deref() == Some(RUN_COMMAND);
    let command = |event: &Recorded| {
        let named = event.metadata.get("command").and_then(Value::as_str).map(js::trim).filter(|command| !command.is_empty());
        let command = named.or_else(|| SUMMARY.captures(&event.summary)?.get(1).map(|found| js::trim(found.as_str())))?;
        (!command.is_empty() && Some(command) != check && command_problem(command, danger).is_none()).then(|| command.to_owned())
    };
    let unique: IndexSet<String> = events.iter().filter(is_run).filter_map(command).collect();
    unique.into_iter().take(MAX_COMMANDS).collect()
}

/// The checkpoint before the turn and the verdict of its last check, if the turn qualifies: a tool changed files, and the
/// last check passed. No check is not a pass.
fn evidence(turn: &Turn<'_>, events: &[Recorded], mark: i64, writes_files: &dyn Fn(&str) -> bool, danger: Danger<'_>) -> Result<(String, Verdict), Skip> {
    let own = || events.iter().filter(|event| event.episodic_id > mark);
    let is_write = |event: &Recorded| event.kind == EventKind::ToolSuccess && !event.files.is_empty() && event.tool_name.as_deref().is_some_and(writes_files);
    let has_written = own().any(is_write);
    let Some(verdict) = own().rev().find_map(|event| event.oracle.clone()) else {
        return Err(if has_written { Skip::NoOracle } else { Skip::NoMutation });
    };
    if !verdict.passed {
        return Err(Skip::OracleFailed);
    }
    let check = verdict.command.as_deref();
    let has_commands = || {
        let is_replayable = check.is_some_and(|check| !check.is_empty() && command_problem(check, danger).is_none());
        is_replayable || !commands(events, mark, check, danger).is_empty()
    };
    if !has_written && !(turn.allows_commands && has_commands()) {
        return Err(Skip::NoMutation);
    }
    let missing = if is_cut(events, mark) { Skip::HistoryTruncated } else { Skip::NoCheckpoint };
    let base = checkpoint_before(events, mark, turn.start_checkpoint_id, writes_files).ok_or(missing)?;
    Ok((base.into(), verdict))
}

/// The start of the turn is gone from the kept events, and with it its first checkpoint.
fn is_cut(events: &[Recorded], mark: i64) -> bool {
    events.len() >= journal::MAX_HISTORY && events[0].episodic_id > mark
}

/// The checkpoint with the files as the turn found them. A turn makes one before its first tool that changes something. `start`, which
/// was current when the turn began, lacks what the user has changed since: 2.x preferred it, and put that into the recipe.
pub fn checkpoint_before<'a>(events: &'a [Recorded], mark: i64, start: Option<&'a str>, writes_files: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    fn id(event: &Recorded) -> Option<&str> {
        event.event.workspace_checkpoint_id.as_deref().filter(|id| !id.is_empty())
    }
    // The end of a background job has the name of the tool, too. The job may be one of an earlier turn.
    let is_call = |event: &Recorded| !event.event.metadata.contains_key("jobId");
    let changes = |event: &Recorded| is_call(event) && event.event.tool_name.as_deref().is_some_and(|tool| tool == RUN_COMMAND || writes_files(tool));
    let own: Vec<&Recorded> = if is_cut(events, mark) { Vec::new() } else { events.iter().filter(|event| event.episodic_id > mark).collect() };
    let first = own.iter().find(|event| id(event).is_some() || changes(event)).and_then(|event| id(event));
    first.or(start.filter(|id| !id.is_empty())).or_else(|| own.iter().find_map(|event| id(event)))
}

/// Lockfiles, build output and generated bundles. They fill the recipe and never fit elsewhere.
fn is_noise(path: &str) -> bool {
    static NOISE: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(concat!(
            r"(?i)(?:^|/)(?:node_modules|\.git|dist|build|out|target|coverage|\.knox|\.knox-debug|__pycache__|\.next|\.turbo|vendor)(?:/|$)",
            r"|(?:^|/)(?:package-lock\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lockb?|cargo\.lock|go\.sum|poetry\.lock|composer\.lock|gemfile\.lock)(?:/|$)",
            r"|\.(?:lock|min\.(?:js|css)|map)$|\.(?:generated|gen)\.[a-z0-9]+$"
        ))
    });
    NOISE.is_match(&plain(path))
}

fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("./").unwrap_or(&path).to_owned()
}

/// The files that belong in the recipe. When there are too many, those that the request names win.
fn select<'a>(changes: &'a [FileChange], message: &str, include: &[String]) -> Result<Vec<&'a FileChange>, Skip> {
    if changes.iter().any(|change| change.has_secret || is_sensitive_secret_file(&change.path)) {
        return Err(Skip::SecretDetected);
    }
    if changes.iter().any(|change| change.is_binary) {
        return Err(Skip::TooLarge);
    }
    let key = |path: &str| plain(path).to_lowercase();
    let named: HashSet<String> = include.iter().map(|path| key(path)).chain(intent::mentioned_paths(message).iter().map(|path| key(path))).collect();
    let is_named = |change: &FileChange| named.contains(&key(&change.path));
    let mut kept: Vec<_> = changes.iter().filter(|change| is_named(change) || !is_noise(&change.path)).collect();
    kept.sort_by(|a, b| js::locale_compare(&a.path, &b.path));
    if kept.len() > MAX_FILES {
        if kept.iter().any(|change| is_named(change)) {
            kept.retain(|change| is_named(change));
        }
        kept.truncate(MAX_FILES);
    }
    let sizes = || kept.iter().filter(|change| change.hash.is_some()).map(|change| change.bytes);
    match sizes().any(|bytes| bytes > MAX_FILE_BYTES) || sizes().sum::<u64>() > MAX_RECIPE_BYTES {
        true => Err(Skip::TooLarge),
        false if kept.is_empty() => Err(Skip::NoChanges),
        false => Ok(kept),
    }
}

/// Gives a check that ran no command the one of the settings, so that a replay checks something.
fn with_command(verdict: Verdict, command: &str, danger: Danger<'_>) -> Verdict {
    let command = js::trim(command);
    let is_missing = verdict.command.as_deref().is_none_or(str::is_empty);
    if is_missing && !command.is_empty() && command_problem(command, danger).is_none() { Verdict { command: Some(command.into()), ..verdict } } else { verdict }
}

fn steps(changes: &Changes, selected: &[&FileChange], commands: Vec<String>) -> Vec<Step> {
    let file = |change: &&FileChange| Step {
        kind: if change.hash.is_some() { StepKind::WriteFile } else { StepKind::DeleteFile },
        path: Some(change.path.clone()),
        blob_hash: change.hash.clone(),
        base_blob_hash: change.base_hash.clone(),
        checkpoint_id: Some(changes.checkpoint_id.clone()),
        command: None,
    };
    selected.iter().map(file).chain(commands.iter().map(|command| Step::command(command))).collect()
}

/// The recipe that the turn makes.
fn candidate(turn: &Turn<'_>, changes: &Changes, verdict: &Verdict, mut commands: Vec<String>, danger: Danger<'_>, at_ms: i64) -> Result<NewRecipe, Skip> {
    let fingerprint = intent::fingerprint(turn.message).key;
    if fingerprint.is_empty() {
        return Err(Skip::NoIntent);
    }
    let selected = if changes.files.is_empty() { Vec::new() } else { select(&changes.files, turn.message, turn.include)? };
    if selected.is_empty() && commands.is_empty() {
        let check = verdict.command.as_ref().filter(|check| turn.allows_commands && !check.is_empty() && command_problem(check, danger).is_none());
        commands.extend(check.cloned());
    }
    let steps = steps(changes, &selected, commands);
    if steps.is_empty() {
        return Err(Skip::NoChanges);
    }
    let paths: Vec<_> = selected.iter().map(|change| &change.path).collect();
    let label = turn::label(turn.message, &paths);
    let message = js::trim(turn.message);
    Ok(NewRecipe {
        project_id: turn.project_id.into(),
        title: if label.is_empty() { js::truncate(&message.split_whitespace().collect::<Vec<_>>().join(" "), turn::MAX_LABEL).into() } else { label },
        intent_text: js::truncate(message, MAX_INTENT).into(),
        intent_fingerprint: fingerprint,
        preconditions: preconditions::of_steps(&steps),
        steps,
        oracle: Some(Oracle { kind: verdict.kind, passed_at: js::iso_string(at_ms), command: verdict.command.clone().filter(|command| !command.is_empty()) }),
        source_session_id: Some(turn.session_id.into()),
        ..NewRecipe::default()
    })
}

/// Stores a candidate and what follows from it: the same work seen again is another success (MC-15), a near repeat joins its
/// family, and whatever has enough evidence now is verified. Returns the recipe, whether it is new, and whether it was
/// promoted.
pub async fn store_candidate(brain: &Brain, new: &NewRecipe, blobs: Option<&dyn Blobs>) -> Result<(Recipe, bool, bool)> {
    let (recipe, is_new) = {
        let db = brain.db()?;
        db.atomic(|| {
            let (recipe, is_new) = store::create(&db, new)?;
            match &new.oracle {
                Some(oracle) if !is_new && recipe.is_live() => Ok((store::record_capture(&db, &recipe.id, oracle)?, is_new)),
                _ => Ok((recipe, is_new)),
            }
        })?
    };
    let id = recipe.id.clone();
    let linked = family::link(brain, recipe, blobs).await;
    if let Err(error) = &linked {
        LOG.warn(format!("Recipe {} stays without a family: {error:#}", js::truncate(&id, 8)));
    }
    let db = brain.db()?;
    let (recipe, decision) = promotion::promote_if_eligible(&db, &id)?;
    if let Some(family) = recipe.family_id.as_deref().filter(|_| is_new) {
        let query = Query { reach: Reach::Project(&recipe.project_id), statuses: Some(&LIVE), family_id: Some(family), ..Query::default() };
        for member in store::list_all(&db, &query)?.into_iter().filter(|member| member.id != recipe.id) {
            promotion::promote_if_eligible(&db, &member.id)?;
        }
    }
    Ok((store::must_get(&db, &id)?, is_new, decision.promotes()))
}

fn family_of(new: &NewRecipe) -> Result<String> {
    family::family_id(family::Procedure {
        project_id: &new.project_id,
        intent_text: &new.intent_text,
        intent_fingerprint: &new.intent_fingerprint,
        slots: &new.slots,
        slot_values: &new.slot_values,
        steps: &new.steps,
    })
}

/// ORG-186: captures what a ticket of the Department landed. Its own check verified it, so there are no events to look at. The caller
/// keeps the bytes of the steps afterwards: the row of the recipe is what pins them.
pub async fn capture_landing(brain: &Brain, turn: &Turn<'_>, changes: &Changes, verdict: &Verdict, blobs: &dyn Blobs, at_ms: i64) -> Result<Outcome> {
    let mut new = match candidate(turn, changes, verdict, Vec::new(), &|_| None, at_ms) {
        Ok(new) => new,
        Err(skip) => return Ok(Outcome::Skipped(skip)),
    };
    new.family_id = family_of(&new)?;
    let (recipe, is_new, is_promoted) = store_candidate(brain, &new, Some(blobs)).await?;
    Ok(Outcome::Captured { recipe, is_new, is_promoted })
}

/// Captures a turn. It is silent: a turn that does not qualify costs neither a checkpoint nor an answer. Without `memories`
/// the recipe gets no fact.
pub async fn capture(brain: &Brain, turn: &Turn<'_>, source: &dyn Source, memories: Option<&dyn Memories>, at_ms: i64) -> Result<Outcome> {
    if turn.session_id.is_empty() {
        return Ok(Outcome::Skipped(Skip::NoSession));
    }
    let Some(mark) = turn.mark else { return Ok(Outcome::Skipped(Skip::NoTurnMark)) };
    let danger = |command: &str| source.danger(command);
    let events = events_of(turn, mark, source);
    let (base, verdict) = match evidence(turn, &events, mark, &|tool| source.writes_files(tool), &danger) {
        Ok(found) => found,
        Err(skip) => return Ok(Outcome::Skipped(skip)),
    };
    let changes = source.changes_since(&base).await?;
    if changes.is_none() && !(turn.allows_commands && !commands(&events, mark, verdict.command.as_deref(), &danger).is_empty()) {
        return Ok(Outcome::Skipped(Skip::NoChanges));
    }
    let changes = changes.unwrap_or(Changes { checkpoint_id: base, files: Vec::new() });
    let verdict = with_command(verdict, turn.verify_command, &danger);
    let commands = commands(&events, mark, verdict.command.as_deref(), &danger);
    let mut new = match candidate(turn, &changes, &verdict, commands, &danger, at_ms) {
        Ok(new) => new,
        Err(skip) => return Ok(Outcome::Skipped(skip)),
    };
    match preconditions::of_workspace(source).await {
        Ok(found) => new.preconditions.extend(found),
        Err(error) => LOG.warn(format!("A recipe without the checks of its language: {error:#}")),
    }
    new.family_id = family_of(&new)?;
    let blobs: &dyn Blobs = source;
    let (mut recipe, is_new, is_promoted) = store_candidate(brain, &new, Some(blobs)).await?;
    if let Some(memories) = memories.filter(|_| recipe.status == Status::Verified) {
        match memory_link::link(brain, recipe.clone(), memories).await {
            Ok(linked) => recipe = linked,
            Err(error) => LOG.warn(format!("Recipe {} has no fact yet: {error:#}", recipe.short_id())),
        }
    }
    Ok(Outcome::Captured { recipe, is_new, is_promoted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{Facts, Folder, guard};
    use crate::recipes::{OracleKind, Precondition, Slot, SlotKind};
    use crate::testing::TestBrain;

    const NOW: i64 = 1_780_272_000_000;

    fn passed() -> Option<Verdict> {
        Some(Verdict { kind: OracleKind::Build, passed: true, command: Some("npm run build".into()), signature: None })
    }

    fn failed() -> Option<Verdict> {
        passed().map(|verdict| Verdict { passed: false, ..verdict })
    }

    fn event(episodic_id: i64, tool: &str, oracle: Option<Verdict>) -> Recorded {
        let files = if tool == "builtin_edit_file" { vec!["src/Button.tsx".into()] } else { Vec::new() };
        let workspace_checkpoint_id = Some("cp_before".into());
        Recorded { event: Event { tool_name: Some(tool.into()), files, workspace_checkpoint_id, oracle, ok: true, ..Event::default() }, episodic_id }
    }

    fn edit(episodic_id: i64, oracle: Option<Verdict>) -> Recorded {
        event(episodic_id, "builtin_edit_file", oracle)
    }

    fn run(episodic_id: i64, command: &str, oracle: Option<Verdict>) -> Recorded {
        let mut run = event(episodic_id, "builtin_run_terminal_command", oracle);
        run.event.metadata.insert("command".into(), json!(command));
        run
    }

    fn at(checkpoint: Option<&str>, mut event: Recorded) -> Recorded {
        event.event.workspace_checkpoint_id = checkpoint.map(Into::into);
        event
    }

    fn turn<'a>(events: &'a [Recorded]) -> Turn<'a> {
        Turn { project_id: "p1", session_id: "s1", message: "Create a Button component", events, mark: Some(10), ..Turn::default() }
    }

    fn hash(letter: &str) -> String {
        letter.repeat(64)
    }

    fn file(path: &str, letter: &str) -> FileChange {
        FileChange { path: path.into(), hash: Some(hash(letter)), ..FileChange::default() }
    }

    fn found(turn: Turn<'_>) -> Result<(String, Verdict), Skip> {
        evidence(&turn, turn.events, 10, &|tool| tool == "builtin_edit_file", &guard)
    }

    #[test]
    fn a_change_and_a_check_that_passed_qualify() {
        let events = [edit(5, None), at(Some("cp_first"), edit(11, None)), at(Some("cp_later"), edit(12, passed()))];
        assert_eq!(found(turn(&events)), Ok(("cp_first".into(), passed().unwrap())));
        for (events, skip) in [
            (vec![edit(5, passed())], Skip::NoMutation),
            (vec![edit(11, None)], Skip::NoOracle),
            (vec![edit(11, passed()), edit(12, failed())], Skip::OracleFailed),
            (vec![event(11, "builtin_read_file", passed())], Skip::NoMutation),
            (vec![Recorded { event: Event { kind: EventKind::ToolError, ..edit(11, passed()).event }, episodic_id: 11 }], Skip::NoMutation),
            (vec![at(None, edit(11, passed()))], Skip::NoCheckpoint),
        ] {
            assert_eq!(found(turn(&events)), Err(skip));
        }
        assert!(found(turn(&[edit(11, failed()), edit(12, passed())])).is_ok());
    }

    #[test]
    fn what_the_user_changed_before_the_turn_is_not_part_of_it() {
        let after = |events: &[Recorded]| found(Turn { start_checkpoint_id: Some("cp_start"), ..turn(events) }).unwrap().0;
        assert_eq!(after(&[at(None, event(11, "builtin_read_file", None)), at(Some("cp_own"), edit(12, passed()))]), "cp_own");
        // The first change has no checkpoint: a later one would leave it out.
        assert_eq!(after(&[at(None, edit(11, None)), at(Some("cp_later"), edit(12, passed()))]), "cp_start");
        assert_eq!(after(&[at(None, run(11, "npm run gen", None)), at(Some("cp_later"), edit(12, passed()))]), "cp_start");
        // A job of the turn before ended.
        let mut job = at(None, run(11, "", None));
        job.event.metadata.insert("jobId".into(), json!("sh_1"));
        assert_eq!(after(&[job, at(Some("cp_own"), edit(12, passed()))]), "cp_own");
    }

    #[test]
    fn a_turn_whose_start_is_gone_needs_its_checkpoint() {
        let mut events: Vec<_> = (0..journal::MAX_HISTORY as i64).map(|n| edit(11 + n, passed())).collect();
        assert_eq!(found(turn(&events)), Err(Skip::HistoryTruncated));
        assert_eq!(found(Turn { start_checkpoint_id: Some("cp_start"), ..turn(&events) }).unwrap().0, "cp_start");
        events[0] = edit(5, None);
        assert!(found(turn(&events)).is_ok());
    }

    #[test]
    fn a_turn_of_commands_takes_consent() {
        let events = [run(11, "npm test", Some(Verdict { kind: OracleKind::Test, passed: true, command: Some("npm test".into()), signature: None }))];
        assert_eq!(found(turn(&events)), Err(Skip::NoMutation));
        assert_eq!(found(Turn { allows_commands: true, ..turn(&events) }).unwrap().0, "cp_before");
    }

    #[test]
    fn commands_that_may_run_again() {
        let mut job = run(15, "", None);
        job.event.summary = "Background job sh_1 exited 0: npx tsc --noEmit".into();
        let events = [
            run(9, "npm run old", None),
            run(11, "npm test", None),
            run(12, " npm test ", None),
            run(13, "curl https://example.com", None),
            run(14, "npm run lint", None),
            job,
        ];
        assert_eq!(commands(&events, 10, Some("npm test"), &guard), ["npm run lint", "npx tsc --noEmit"]);
        let many: Vec<_> = (0..12).map(|n| run(11 + n, &format!("npm run {n}"), None)).collect();
        assert_eq!(commands(&many, 10, None, &guard).len(), MAX_COMMANDS);
    }

    #[test]
    fn build_output_is_left_out() {
        for path in ["package-lock.json", "dist/app.js", "./a\\Build\\x.ts", "Cargo.lock", "a.min.css", "x.js.map", "api.gen.ts", "web/node_modules/a.js"] {
            assert!(is_noise(path), "{path}");
        }
        for path in ["src/Button.tsx", "src/builder/x.ts", "outline.md", "lock.ts", ""] {
            assert!(!is_noise(path), "{path}");
        }
    }

    fn selected<'a>(changes: &'a [FileChange], message: &str, include: &[&str]) -> Result<Vec<&'a str>, Skip> {
        let include: Vec<_> = include.iter().map(ToString::to_string).collect();
        select(changes, message, &include).map(|kept| kept.into_iter().map(|change| change.path.as_str()).collect())
    }

    #[test]
    fn the_files_of_a_recipe() {
        let changes = [file("package-lock.json", "a"), file("dist/out.js", "a"), file("src/Button.tsx", "a"), file("src/noise.min.js", "a")];
        assert_eq!(selected(&changes, "create src/Button.tsx", &[]), Ok(vec!["src/Button.tsx"]));
        assert_eq!(selected(&changes[..2], "", &[]), Err(Skip::NoChanges));
        assert_eq!(selected(&[file("src/a.ts", "b"), file("package-lock.json", "a")], "", &["package-lock.json"]), Ok(vec!["package-lock.json", "src/a.ts"]));
        for (change, skip) in [
            (file(".env", "a"), Skip::SecretDetected),
            (file("src/.env.local", "a"), Skip::SecretDetected),
            (FileChange { has_secret: true, ..file("a.ts", "a") }, Skip::SecretDetected),
            (FileChange { is_binary: true, ..file("src/a.bin", "a") }, Skip::TooLarge),
            (FileChange { bytes: 600_000, ..file("src/huge.ts", "a") }, Skip::TooLarge),
        ] {
            assert_eq!(selected(&[change, file("src/a.ts", "a")], "", &[]), Err(skip));
        }
        let large: Vec<_> = (0..5).map(|n| FileChange { bytes: 500_000, ..file(&format!("{n}.ts"), "a") }).collect();
        assert_eq!((selected(&large, "", &[]), selected(&large[..4], "", &[]).unwrap().len()), (Err(Skip::TooLarge), 4));
        let mut many: Vec<_> = (0..60).map(|n| file(&format!("src/f{n}.ts"), "a")).collect();
        assert_eq!(selected(&many, "", &[]).unwrap().len(), MAX_FILES);
        many.push(file("src/Button.tsx", "b"));
        assert_eq!(selected(&many, "create src/Button.tsx", &[]), Ok(vec!["src/Button.tsx"]));
    }

    #[test]
    fn a_change_is_read_from_its_blob() {
        let secret = "const key = \"sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD\"";
        let of = |content: &[u8]| FileChange::new("a.ts", Some("base"), Some(("hash", content)));
        assert_eq!(
            of(b"text"),
            FileChange { path: "a.ts".into(), hash: Some("hash".into()), base_hash: Some("base".into()), bytes: 4, ..FileChange::default() }
        );
        assert!(of(secret.as_bytes()).has_secret && of(b"a\0b").is_binary && of(b"\xff").is_binary);
        assert_eq!(FileChange::new("a.ts", None, None), FileChange { path: "a.ts".into(), ..FileChange::default() });
    }

    #[test]
    fn a_check_without_a_command_gets_that_of_the_settings() {
        let command = |own: Option<&str>, setting: &str| {
            with_command(Verdict { kind: OracleKind::Lsp, passed: true, command: own.map(Into::into), signature: None }, setting, &guard).command
        };
        assert_eq!(command(None, " npm test ").as_deref(), Some("npm test"));
        assert_eq!(command(Some("make"), "npm test").as_deref(), Some("make"));
        assert_eq!(command(None, "curl https://x"), None);
    }

    async fn captured(brain: &TestBrain, turn: Turn<'_>, changes: Vec<FileChange>) -> Outcome {
        capture(&brain.brain, &turn, &Folder::default().changed(changes), None, NOW).await.unwrap()
    }

    async fn stored(brain: &TestBrain, turn: Turn<'_>, changes: Vec<FileChange>) -> Recipe {
        match captured(brain, turn, changes).await {
            Outcome::Captured { recipe, .. } => recipe,
            Outcome::Skipped(skip) => panic!("skipped: {skip}"),
        }
    }

    fn count(brain: &TestBrain) -> i64 {
        brain.db().count("SELECT COUNT(*) FROM brain_recipes", []).unwrap()
    }

    #[tokio::test]
    async fn a_turn_becomes_one_candidate() {
        let brain = TestBrain::new();
        let events = [edit(11, passed()), run(12, "npm test", None)];
        let changes = vec![FileChange { base_hash: Some(hash("a")), ..file("src/index.ts", "b") }, file("src/Button.tsx", "a")];
        let folder = Folder::of(&[("package.json", r#"{"dependencies":{"react":"19"}}"#), ("tsconfig.json", "{}")]).changed(changes.clone());
        let Outcome::Captured { recipe, is_new: true, is_promoted: false } = capture(&brain.brain, &turn(&events), &folder, None, NOW).await.unwrap() else {
            panic!("no candidate")
        };
        assert_eq!(folder.log(), ["changes since cp_before"]);
        assert_eq!((recipe.status, recipe.project_id.as_str(), recipe.title.as_str()), (Status::Candidate, "p1", "Create a Button component · 2 files in src"));
        assert_eq!((recipe.source_checkpoint_ids.as_slice(), recipe.source_session_id.as_deref()), (&["cp_after".to_owned()][..], Some("s1")));
        let oracle = Oracle { kind: OracleKind::Build, passed_at: js::iso_string(NOW), command: Some("npm run build".into()) };
        assert_eq!(recipe.oracle, Some(oracle));
        let write = |path: &str, letter: &str, base: Option<&str>| Step {
            kind: StepKind::WriteFile,
            path: Some(path.into()),
            blob_hash: Some(hash(letter)),
            base_blob_hash: base.map(hash),
            checkpoint_id: Some("cp_after".into()),
            command: None,
        };
        assert_eq!(recipe.steps, [write("src/Button.tsx", "a", None), write("src/index.ts", "b", Some("a")), Step::command("npm test")]);
        for (kind, value) in [
            ("file_absent", "src/Button.tsx"),
            ("file_exists", "src/index.ts"),
            ("clean_paths", "src/Button.tsx"),
            ("clean_paths", "src/index.ts"),
            ("language", "typescript"),
            ("framework", "react"),
        ] {
            assert!(recipe.preconditions.contains(&Precondition::new(kind, value)), "{kind} {value}");
        }
        // MC-12: the blobs must survive the clean-up of the checkpoints.
        let mut pinned = store::pinned_blobs(&brain.db()).unwrap();
        pinned.sort();
        assert_eq!(pinned, [hash("a"), hash("b")]);

        // The same work again is no second recipe but a second success (MC-15).
        let again = capture(&brain.brain, &turn(&events), &folder, None, NOW).await.unwrap();
        assert!(matches!(again, Outcome::Captured { recipe: Recipe { status: Status::Verified, capture_count: 2, .. }, is_new: false, is_promoted: true }));
        assert_eq!(count(&brain), 1);
    }

    /// MC-17.
    #[tokio::test]
    async fn a_verified_recipe_gets_one_fact() {
        let brain = TestBrain::new();
        let events = [edit(11, passed())];
        let folder = Folder::default().changed(vec![file("src/Button.tsx", "a")]);
        let facts = Facts(&brain.brain);
        let mut ids = Vec::new();
        for _ in 0..3 {
            let Outcome::Captured { recipe, .. } = capture(&brain.brain, &turn(&events), &folder, Some(&facts), NOW).await.unwrap() else { panic!() };
            ids.push(recipe.memory_id);
        }
        assert!(ids[0].is_none() && ids[1].is_some() && ids[1] == ids[2], "{ids:?}");
        assert_eq!(brain.db().count("SELECT COUNT(*) FROM brain_semantic", []).unwrap(), 1);
    }

    #[tokio::test]
    async fn a_turn_that_does_not_qualify_costs_nothing() {
        let brain = TestBrain::new();
        let folder = Folder::default().changed(Vec::new());
        let events = [edit(11, None)];
        for (turn, skip) in [
            (turn(&events), Skip::NoOracle),
            (Turn { mark: None, ..turn(&events) }, Skip::NoTurnMark),
            (Turn { session_id: "", ..turn(&events) }, Skip::NoSession),
        ] {
            assert_eq!(capture(&brain.brain, &turn, &folder, None, NOW).await.unwrap(), Outcome::Skipped(skip));
        }
        assert_eq!((folder.log().len(), count(&brain)), (0, 0));
    }

    #[tokio::test]
    async fn what_is_not_captured() {
        let brain = TestBrain::new();
        let events = [edit(11, passed())];
        assert_eq!(captured(&brain, turn(&events), Vec::new()).await, Outcome::Skipped(Skip::NoChanges));
        let without_checkpoint = capture(&brain.brain, &turn(&events), &Folder::default(), None, NOW).await.unwrap();
        assert_eq!(without_checkpoint, Outcome::Skipped(Skip::NoChanges));
        let button = file("src/Button.tsx", "a");
        assert_eq!(captured(&brain, turn(&events), vec![button.clone(), file(".env", "b")]).await, Outcome::Skipped(Skip::SecretDetected));
        assert_eq!(captured(&brain, turn(&events), vec![FileChange { has_secret: true, ..button.clone() }]).await, Outcome::Skipped(Skip::SecretDetected));
        assert_eq!(captured(&brain, Turn { message: " ? ", ..turn(&events) }, vec![button]).await, Outcome::Skipped(Skip::NoIntent));
        assert_eq!(count(&brain), 0);
        assert!(capture(&brain.brain, &turn(&events), &Folder::default().failing("changes since", "EIO"), None, NOW).await.is_err());
    }

    #[tokio::test]
    async fn a_large_turn_is_cut_and_noise_is_dropped() {
        let brain = TestBrain::new();
        let events = [edit(11, passed())];
        let many = (0..51).map(|n| file(&format!("src/f{n}.ts"), "a")).collect();
        assert_eq!(stored(&brain, turn(&events), many).await.steps.len(), MAX_FILES);
        let noise = vec![file("src/Button.tsx", "a"), file("package-lock.json", "b"), file("dist/app.js", "b")];
        assert_eq!(stored(&brain, turn(&events), noise).await.step_paths().collect::<Vec<_>>(), ["src/Button.tsx"]);
        let truncated: Vec<_> = (0..20).map(|n| edit(11 + n, passed())).collect();
        let marked = Turn { start_checkpoint_id: Some("cp_start"), message: "add a card", ..turn(&truncated) };
        assert_eq!(stored(&brain, marked, vec![file("src/Card.tsx", "a")]).await.steps.len(), 1);
    }

    /// The events of a plan that was applied have no write, the list of the chat has.
    #[tokio::test]
    async fn the_tools_of_the_chat_fill_in_what_is_missing() {
        let brain = TestBrain::new();
        let events = [event(11, "builtin_read_file", passed())];
        let tool = |name: &str, args, is_done| ToolCall { name: name.into(), args, is_done };
        let tools = [
            tool("builtin_edit_file", json!({ "filepath": "src/Button.tsx" }), true),
            tool("builtin_run_terminal_command", json!(r#"{"command":" npm test "}"#), true),
            tool("builtin_run_terminal_command", json!({ "command": "npm run nope" }), false),
        ];
        let recipe = stored(&brain, Turn { tools: &tools, ..turn(&events) }, vec![file("src/Button.tsx", "a")]).await;
        assert_eq!(recipe.steps.iter().map(Step::subject).collect::<Vec<_>>(), ["src/Button.tsx", "npm test"]);
        let known = [edit(11, passed())];
        assert_eq!(events_of(&Turn { tools: &tools[..1], ..turn(&known) }, 10, &Folder::default()).len(), 1);
    }

    #[tokio::test]
    async fn a_recipe_of_commands() {
        let brain = TestBrain::new();
        let check = Verdict { command: Some("npx tsc --noEmit".into()), ..passed().unwrap() };
        let events = [run(11, "npx tsc --noEmit", Some(check))];
        let recipe = stored(&brain, Turn { allows_commands: true, ..turn(&events) }, Vec::new()).await;
        assert_eq!(recipe.steps, [Step::command("npx tsc --noEmit")]);
        let more = [run(11, "npm run lint", passed())];
        let without_checkpoint = capture(&brain.brain, &Turn { allows_commands: true, ..turn(&more) }, &Folder::default(), None, NOW).await.unwrap();
        assert!(matches!(without_checkpoint, Outcome::Captured { recipe, .. } if recipe.steps == [Step::command("npm run lint")]));
    }

    #[tokio::test]
    async fn a_deleted_file_is_a_step() {
        let brain = TestBrain::new();
        let gone = FileChange { path: "src/old.ts".into(), base_hash: Some(hash("b")), ..FileChange::default() };
        let recipe = stored(&brain, turn(&[edit(11, passed())]), vec![file("src/Button.tsx", "a"), gone]).await;
        let step = &recipe.steps[1];
        assert_eq!(
            (step.kind, step.file(), step.base_blob_hash.clone(), step.blob_hash.as_ref()),
            (StepKind::DeleteFile, Some("src/old.ts"), Some(hash("b")), None)
        );
    }

    /// P1.2.
    #[tokio::test]
    async fn a_near_repeat_makes_a_family_with_slots() {
        let brain = TestBrain::new();
        let events = [edit(11, passed())];
        let named = |message| Turn { message, ..turn(&events) };
        let first = stored(&brain, named("Create a React component Button"), vec![file("src/Button.tsx", "a")]).await;
        let second = stored(&brain, named("Create a React component Card"), vec![file("src/Card.tsx", "b")]).await;
        let slot = Slot { name: "componentName".into(), kind: SlotKind::Identifier, examples: vec!["Button".into(), "Card".into()], ..Slot::default() };
        assert_eq!((second.slots.as_slice(), second.slot_values["componentName"].as_str()), (&[slot][..], "Card"));
        let first = store::must_get(&brain.db(), &first.id).unwrap();
        assert_eq!(first.slot_values["componentName"], "Button");
        assert!(second.family_id.is_some() && first.family_id == second.family_id);
        assert_eq!((first.status, second.status), (Status::Verified, Status::Verified));
    }

    #[tokio::test]
    async fn a_secret_in_the_request_is_not_kept() {
        let brain = TestBrain::new();
        let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD";
        let message = format!("use key {secret} to add a.ts");
        let recipe = stored(&brain, Turn { message: &message, ..turn(&[edit(11, passed())]) }, vec![file("a.ts", "a")]).await;
        assert!(!serde_json::to_string(&recipe).unwrap().to_lowercase().contains(&secret[..20]));
    }
}
