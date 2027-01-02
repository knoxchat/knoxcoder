// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands of the palette for what else has only a page or a file (`knoxProductCommands.ts`): settings, team bundles, hooks, the
//! Department, the Memory Brain and background agents.

use super::folder;
use crate::editor::{FileDialog, Input, Pick, PickItem, ShowDocument};
use crate::{TEXTS, Window};
use anyhow::{Context, Result, anyhow, bail};
use knox_config::rules::consent::{AllowRule, Answer, ProjectRules};
use knox_config::settings;
use knox_config::team_bundle::{self, BundleFile, ImportOptions, Trust};
use knox_tools::subagent::agents;
use knox_types::PermissionMode;
use knox_types::protocol::core::*;
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobKind, JobStatus};
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction};
use knox_util::log::Logger;
use knox_util::{atomic, js, paths, uri};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const LOG: Logger = Logger("Commands");
const NONE: Result<Value> = Ok(Value::Null);
/// The manifest of the built-in extension, which has Knox's settings.
const MANIFEST: &str = include_str!("../../../../../extensions/builtin/knox/package.json");

const AGENT_TEMPLATE: &str = "---
name: reviewer
description: Reviews diffs for risk
readonly: true
tools: [builtin_read_file, builtin_exact_search]
---
You review code changes. Be concise. Flag bugs, security issues, and missing tests.
";

impl Window {
    async fn choose(&self, placeholder: &str, items: impl IntoIterator<Item = PickItem>) -> Result<Option<usize>> {
        self.editor.pick(Pick { title: None, placeholder: placeholder.into(), items: items.into_iter().collect() }).await
    }

    async fn verified_skills(&self) -> Vec<BundleFile> {
        let Some(recipes) = self.recipes() else { return Vec::new() };
        recipes.skills().await.unwrap_or_else(|error| {
            LOG.warn(format_args!("The recipes are not offered for the bundle: {error:#}"));
            Vec::new()
        })
    }

    /// Asks until `check` has nothing to say about the answer.
    pub(super) async fn ask<P: Into<String>>(&self, mut input: Input, check: impl Fn(&str) -> Option<P>) -> Result<Option<String>> {
        loop {
            let Some(answer) = self.editor.input(input.clone()).await? else { return Ok(None) };
            let Some(problem) = check(&answer) else { return Ok(Some(answer)) };
            input = Input { value: answer, problem: Some(problem.into()), ..input };
        }
    }
}

pub(super) async fn open_settings(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manifest: Value = serde_json::from_str(MANIFEST)?;
    let ids: Vec<&str> = manifest["contributes"]["configuration"]["properties"].as_object().into_iter().flatten().map(|(id, _)| id.as_str()).collect();
    let groups = settings::group(&ids);
    let count = |ids: &[&str]| format!("{} settings", ids.len());
    let items = groups.iter().map(|(group, ids)| PickItem::new(group.label).description(count(ids)).detail(group.description));
    let all = PickItem::new("All Knox settings").description(count(&ids));
    let Some(picked) = window.choose("Knox settings group", items.chain([all])).await? else { return NONE };
    let shown = groups.get(picked).map_or(&ids, |(_, ids)| ids);
    window.editor.run_command("workbench.action.openSettings", vec![json!(settings::search_query(shown))]).await
}

fn bundle_key() -> PathBuf {
    paths::global().join("org/bundle-key.pem")
}

fn trusted_keys_file() -> PathBuf {
    paths::global().join("org/trusted-bundle-keys.json")
}

fn write_private(file: &Path, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(file.parent().expect("it is in a folder"))?;
    atomic::write_with_mode(file, text, Some(0o600))
}

/// The key this machine signs bundles with (ORG-144), made when it is first used. Only the user may read it.
fn load_or_create_key() -> Result<String> {
    let file = bundle_key();
    match std::fs::read_to_string(&file) {
        Ok(key) => return Ok(key),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error).with_context(|| format!("Could not read {}", file.display())),
        Err(_) => {}
    }
    let key = team_bundle::generate_key()?;
    write_private(&file, &key).with_context(|| format!("Could not write {}", file.display()))?;
    Ok(key)
}

fn trusted_keys() -> Vec<String> {
    let keys = std::fs::read_to_string(trusted_keys_file()).ok().and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok()).unwrap_or_default();
    let is_id = |key: &&str| key.len() == 16 && key.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    keys.iter().filter_map(Value::as_str).filter(is_id).map(str::to_owned).collect()
}

fn trust_key(id: String) -> Result<()> {
    let mut keys = trusted_keys();
    if !keys.contains(&id) {
        keys.push(id);
    }
    Ok(write_private(&trusted_keys_file(), &format!("{}\n", serde_json::to_string_pretty(&keys)?))?)
}

pub(super) async fn export_team(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let folder = folder(&window).await?;
    let dialog = FileDialog { default_path: Some(folder.join("knox-team-bundle.json")), ..FileDialog::of("JSON", &["json"]) };
    let Some(file) = window.editor.save_dialog(dialog).await? else { return NONE };
    let mut skills = window.verified_skills().await;
    if !skills.is_empty() {
        let paths = skills.iter().map(|skill| skill.path.as_str()).collect::<Vec<_>>().join(", ");
        let include = PickItem::new(format!("Include {} verified recipe(s) as skills", skills.len())).detail(js::truncate(&paths, 300));
        let question = "Recipes are exported as step lists (paths and commands, redacted), never file contents";
        match window.choose(question, [include, PickItem::new("Leave recipes out")]).await? {
            Some(0) => {}
            Some(_) => skills.clear(),
            None => return NONE,
        }
    }
    let (mut bundle, skipped) = team_bundle::export(&folder, None, skills);
    let sign = PickItem::new("Sign the bundle").detail("Importers see your key id and can tell if the files were changed.");
    let Some(picked) = window.choose("Team bundle export", [sign, PickItem::new("Export unsigned")]).await? else { return NONE };
    let mut note = String::new();
    if picked == 0 {
        bundle.sign(&load_or_create_key()?)?;
        let signature = bundle.signature.as_ref().context("the bundle was signed")?;
        note = format!(", signed by key {}", team_bundle::key_id(&signature.public_key)?);
    }
    std::fs::write(&file, format!("{}\n", serde_json::to_string_pretty(&bundle)?)).with_context(|| format!("Could not write {}", file.display()))?;
    let skipped = if skipped.is_empty() { String::new() } else { format!(" ({} skipped)", skipped.len()) };
    window.tell(format!("Exported {} files{skipped}{note}", bundle.files.len())).await
}

/// Imports a bundle after the user has heard who signed it (ORG-144).
pub(super) async fn import_team(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    const TRUST: &str = "Trust this key and continue";
    let folder = folder(&window).await?;
    let Some(file) = window.editor.open_dialog(FileDialog::of("JSON", &["json"])).await? else { return NONE };
    let bundle = team_bundle::parse(&std::fs::read_to_string(&file)?)?;
    let candidates = "Department charters in it are imported as candidates and are not staffed until they pass the bench and you promote them.";
    match bundle.verify(&trusted_keys()) {
        Trust::Invalid { reason, .. } => {
            let warning = format!("This bundle's signature does not match its files ({reason}). It was changed after it was signed.");
            if !window.editor.confirm(&warning, "Import anyway").await? {
                return NONE;
            }
        }
        Trust::Unsigned => {
            if !window.editor.confirm(&format!("This bundle is not signed. {candidates}"), "Continue").await? {
                return NONE;
            }
        }
        Trust::Valid { trusted: true, .. } => {}
        Trust::Valid { key_id, trusted: false } => {
            let question = format!("This bundle is signed by key {key_id}, which you have not trusted before. {candidates}");
            match window.choose(&question, [PickItem::new("Continue"), PickItem::new(TRUST)]).await? {
                Some(0) => {}
                Some(_) => trust_key(key_id)?,
                None => return NONE,
            }
        }
    }
    let ways = ["Dry run (preview only)", "Import (keep existing files)", "Import and overwrite"].map(PickItem::new);
    let Some(way) = window.choose("Team bundle import", ways).await? else { return NONE };
    let (dry_run, overwrite) = (way == 0, way == 2);
    let has_hooks = bundle.files.iter().any(|file| file.path.to_lowercase().contains("hooks"));
    let question = "This bundle includes hooks that can run shell commands from the repo. Allow hooks?";
    let allow_hooks = has_hooks && !dry_run && window.editor.confirm(question, "Allow hooks").await?;
    let result = team_bundle::import(&bundle, &folder, ImportOptions { overwrite, allow_hooks, dry_run })?;
    let charters = if result.candidates.is_empty() { String::new() } else { format!("; {} charter(s) as candidates", result.candidates.len()) };
    let done = if dry_run { "Would write" } else { "Wrote" };
    window.tell(format!("{done} {} files ({} skipped){charters}", result.written.len(), result.skipped.len())).await
}

/// K-025.
pub(super) async fn list_agents(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let mut agents = agents::load(&*window.ide).await;
    if agents.is_empty() {
        return window.tell("No custom agents in .knoxcoder/agents (or ~/.knoxcoder/agents). Use Knox: Create Custom Agent.").await;
    }
    let items = agents.iter().map(|agent| {
        let detail = if agent.description.is_empty() { &agent.source } else { &agent.description };
        PickItem::new(&agent.name).description(if agent.readonly { "readonly" } else { "" }).detail(detail)
    });
    let Some(picked) = window.choose("Custom agents", items).await? else { return NONE };
    window.editor.show_document(ShowDocument { uri: agents.swap_remove(picked).source, ..Default::default() }).await.map(|()| Value::Null)
}

pub(super) async fn create_agent(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let folder = folder(&window).await?.join(agents::WORKSPACE_FOLDER);
    let name = Input { prompt: "Agent name (letters, numbers, _-)".into(), value: "reviewer".into(), ..Default::default() };
    let Some(name) = window.ask(name, |name| (!agents::is_name(js::trim(name))).then_some("Use a short identifier")).await? else { return NONE };
    let name = js::trim(&name);
    let file = folder.join(format!("{name}.md"));
    fs::create_dir_all(&folder).with_context(|| format!("Could not create {}", folder.display()))?;
    // Never over a file that is there.
    let mut new = match File::create_new(&file) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => bail!("{} already exists", file.display()),
        opened => opened.with_context(|| format!("Could not write {}", file.display()))?,
    };
    new.write_all(AGENT_TEMPLATE.replacen("name: reviewer", &format!("name: {name}"), 1).as_bytes())?;
    window.editor.show_document(ShowDocument { uri: uri::editor_uri(&file), ..Default::default() }).await.map(|()| Value::Null)
}

pub(super) async fn test_hook(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    folder(&window).await?;
    let ask = |action: &str, event| AgentHooks { action: action.into(), limit: Some(1), event };
    let mut events = window.messenger.request(ask("status", None)).await?.events;
    if events.is_empty() {
        bail!("No hooks configured (.knoxcoder/hooks.json)");
    }
    let Some(picked) = window.choose("Hook event to test", events.iter().map(PickItem::new)).await? else { return NONE };
    let event = events.swap_remove(picked);
    let status = window.messenger.request(ask("test", Some(event.clone()))).await?;
    let result = status.entries.last().map_or_else(|| "ok".to_owned(), |entry| knox_config::hooks::log::format(entry));
    window.tell(format!("Hook {event}: {result}")).await
}

/// The allow rules of the open projects. Those that the user checks count.
pub(super) async fn review_rules(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let core = window.core().context("Knox was closed")?;
    let projects = core.project_rules().await;
    let rules: Vec<_> = projects.iter().flat_map(|project| project.rules.iter().map(move |rule| (project, rule))).collect();
    if rules.is_empty() {
        return window.tell(TEXTS.t("rules.none")).await;
    }
    // In a list, `$(name)` is an icon, so a rule could look like another one.
    let item = |(project, rule): &(&ProjectRules, &AllowRule)| PickItem::new(rule.line().replace("$(", "$<U+0028>")).description(project.name());
    let pick = Pick { title: None, placeholder: TEXTS.t("rules.review"), items: rules.iter().map(item).collect() };
    let allowed: Vec<usize> = (0..rules.len()).filter(|index| rules[*index].1.answer == Some(Answer::Allow)).collect();
    let Some(picked) = window.editor.pick_many(pick, &allowed).await? else { return NONE };
    let picked: HashSet<usize> = picked.into_iter().collect();
    let answers = rules.iter().enumerate().map(|(index, (project, rule))| {
        let answer = if picked.contains(&index) { Answer::Allow } else { Answer::KeepAsking };
        (ProjectRules { folder: project.folder.clone(), rules: vec![(*rule).clone()] }, answer)
    });
    core.answer_project_rules(answers.collect()).await?;
    NONE
}

async fn act(window: &Window, action: OrgCeoAction, or: &'static str) -> Result<Vec<String>> {
    let OrgActionResult { ok, error, changed } = window.messenger.request(OrgAction { action }).await?;
    if ok { Ok(changed) } else { Err(anyhow!(error.unwrap_or_else(|| or.into()))) }
}

/// ORG-106.
pub(super) async fn pause_department(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    act(&window, OrgCeoAction::Pause { epic_id: None }, "Could not pause the Department").await?;
    window.tell("Department paused. Running seats were stopped with handoffs; worktrees are kept.").await
}

/// ORG-160.
pub(super) async fn continue_department(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let changed = act(&window, OrgCeoAction::Continue, "Could not continue").await?;
    window.tell(format!("The Department is continuing {}.", changed.join(", "))).await
}

/// ORG-140: a goal for a period, for which the Head of Engineering drafts a roadmap.
pub(super) async fn set_goal(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let goal = Input {
        title: Some("Department goal".into()),
        prompt: "What should the Department deliver this period? The Head of Engineering drafts a roadmap; nothing runs until you adopt it in the CEO inbox."
            .into(),
        keep_open: true,
        ..Default::default()
    };
    let Some(goal) = window.editor.input(goal).await?.filter(|goal| !js::trim(goal).is_empty()) else { return NONE };
    let weeks = Input { title: Some("Period (weeks)".into()), value: "13".into(), ..Default::default() };
    let is_period = |text: &str| js::trim(text).parse().is_ok_and(|weeks: u32| (1..=52).contains(&weeks));
    let Some(weeks) = window.ask(weeks, |text| (!is_period(text)).then_some("1 to 52")).await? else { return NONE };
    let cap = Input { title: Some("Token cap (empty = none)".into()), ..Default::default() };
    let is_cap = |text: &str| js::trim(text).is_empty() || js::trim(text).parse::<u64>().is_ok();
    let Some(cap) = window.ask(cap, |text| (!is_cap(text)).then_some("a whole number of tokens")).await? else { return NONE };
    let request = OrgRoadmap { goal, weeks: js::trim(&weeks).parse().ok(), budget_tokens: js::trim(&cap).parse().ok() };
    window.messenger.request(request).await?.map_err(|error| anyhow!(error))?;
    window.tell("The Head of Engineering is drafting the roadmap. Its adopt decision will appear in the CEO inbox.").await
}

/// ORG-147: the requirements in the active editor or in a file become an epic.
pub(super) async fn build_from_prd(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    // Also one that was never saved.
    let is_markdown = window.editor.selection().await?.is_some_and(|selection| selection.language == "markdown");
    let active = if is_markdown { window.editor.active_file().await?.filter(|file| !file.contents.is_empty()) } else { None };
    let prd = match active {
        Some(file) => file.contents,
        None => {
            let dialog = FileDialog { title: Some("Pick the PRD".into()), ..FileDialog::of("Markdown", &["md", "markdown"]) };
            let Some(file) = window.editor.open_dialog(dialog).await? else { return NONE };
            tokio::fs::read_to_string(&file).await.with_context(|| format!("Could not read {}", file.display()))?
        }
    };
    let request = OrgSpec { prd, permission_mode: Some(PermissionMode::AcceptEdits), tool_settings: None };
    let started = window.messenger.request(request).await?.map_err(|error| anyhow!(error))?;
    window.tell(format!("The Department is building \"{}\" ({} requirements). Follow it on the board.", started.title, started.requirements)).await
}

/// ORG-194: what the Department's records say about the active file.
pub(super) async fn why_file(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let file = window.editor.active_file().await?.filter(|file| file.path.starts_with("file:")).context("Open a file first")?;
    let answer = window.messenger.request(OrgWhyFileGet { path: file.path }).await?;
    match (answer.error, answer.markdown.filter(|text| !text.is_empty())) {
        (None, Some(text)) => window.editor.show_virtual_document("Why Is This Here.md", &text).await.map(|()| Value::Null),
        (error, _) => bail!(error.unwrap_or_else(|| "Nothing on record".into())),
    }
}

/// ORG-195: takes a whole epic off the tree.
pub(super) async fn undo_epic(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let mut epics = window.messenger.request(OrgBoard {}).await?.epics;
    epics.retain(|epic| epic.state != "cancelled");
    let Some(picked) = window.choose("Undo which epic?", epics.iter().map(|epic| PickItem::new(&epic.id).description(&epic.title))).await? else { return NONE };
    let id = epics.swap_remove(picked).id;
    let question =
        format!("Undo {id}? Every change it landed is taken off your files. Your own later edits stay; a conflict stops the undo with nothing changed.");
    if !window.editor.confirm(&question, "Undo Epic").await? {
        return NONE;
    }
    let changed = act(&window, OrgCeoAction::UndoEpic { epic_id: id.clone(), confirm: true }, "Could not undo the epic").await?;
    let tickets: Vec<String> = changed.into_iter().filter(|id| id.starts_with("KX-")).collect();
    window.tell(format!("{id} undone: {}. Restore the checkpoint to put it back.", tickets.join(", "))).await
}

pub(super) async fn stand_down(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let question = "Stand down the Department? Running seats stop, and the worktrees and change requests of every ticket in flight are discarded. Landed work is not touched.";
    if !window.editor.confirm(question, "Stand Down").await? {
        return NONE;
    }
    let changed = act(&window, OrgCeoAction::StandDown { confirm: true }, "Could not stand the Department down").await?;
    window.tell(format!("Department stood down ({} artifact(s) changed).", changed.len())).await
}

pub(super) async fn export_memory(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let exported = window.messenger.request(BrainExport { password: None }).await?;
    window.tell(exported.file_path.map_or(exported.data, |file| format!("Memories exported to {file}"))).await
}

pub(super) async fn wipe_memory(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let question = "Wipe Memory Brain? This permanently deletes the live database with all memories. A backup is kept under ~/.knoxcoder/memory/backups.";
    if !window.editor.confirm(question, "Wipe").await? {
        return NONE;
    }
    let backup = window.messenger.request(BrainWipe {}).await?.backup;
    window.tell(backup.map_or("Memory Brain wiped.".into(), |backup| format!("Memory Brain wiped. Backup: {backup}"))).await
}

/// The background agents, with what `action` changed.
async fn jobs(window: &Window, request: AgentJobs) -> Result<Vec<BackgroundJob>> {
    let answer = window.messenger.request(request).await?;
    if !answer.ok {
        bail!(answer.error.unwrap_or_else(|| "The background agents did not answer.".into()));
    }
    Ok(answer.jobs.into_iter().filter(|job| job.kind == JobKind::Bg).collect())
}

pub(super) async fn start_job(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    if window.editor.workspace_folders().await?.is_empty() {
        bail!("Open a folder to start a background agent.");
    }
    let task = Input { prompt: "Background agent task".into(), placeholder: Some("What should Knox do in a worktree?".into()), ..Default::default() };
    let Some(task) = window.editor.input(task).await?.map(|task| js::trim(&task).to_owned()).filter(|task| !task.is_empty()) else { return NONE };
    let modes = [
        PickItem::new("Auto (YOLO, default)").description("Writes and shell apply without asking"),
        PickItem::new("Edits").description("File writes apply; shell is denied (no prompt in background)"),
    ];
    let Some(mode) = window.choose("Background job permission", modes).await? else { return NONE };
    let permission_mode = Some(if mode == 0 { PermissionMode::FullAuto } else { PermissionMode::AcceptEdits });
    let jobs = jobs(&window, AgentJobs { action: JobAction::Start, task: Some(task), permission_mode, ..Default::default() }).await?;
    let id = jobs.first().map_or("started", |job| job.id.as_str());
    window.tell(format!("Background job {id} is running in a worktree. Merge or discard from Background Agents when finished.")).await
}

/// The core lists an agent that is done as `exited`, like a command, and says `done` in the detail.
fn status(job: &BackgroundJob) -> String {
    job.detail.clone().unwrap_or_else(|| json!(job.status).as_str().unwrap_or_default().to_owned())
}

/// Lets the user choose one of the jobs `offered`.
async fn choose_job(window: &Window, placeholder: &str, offered: impl Fn(&BackgroundJob) -> bool) -> Result<Option<BackgroundJob>> {
    let mut jobs = jobs(window, AgentJobs::default()).await?;
    jobs.retain(offered);
    if jobs.is_empty() {
        window.tell("No background agents.").await?;
        return Ok(None);
    }
    let items = jobs.iter().map(|job| PickItem::new(&job.id).description(status(job)).detail(js::truncate(&job.title, 80)));
    Ok(window.choose(placeholder, items).await?.map(|picked| jobs.swap_remove(picked)))
}

pub(super) async fn list_jobs(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let Some(job) = choose_job(&window, "Background agents", |_| true).await? else { return NONE };
    window.tell(format!("{} {}: {}", job.id, status(&job), js::truncate(&job.title, 120))).await
}

async fn settle_job(window: &Window, job: Option<BackgroundJob>, action: JobAction, done: &str) -> Result<Value> {
    let Some(job) = job else { return NONE };
    jobs(window, AgentJobs { action, job_id: Some(job.id.clone()), ..Default::default() }).await?;
    window.tell(format!("{done} {}", job.id)).await
}

pub(super) async fn merge_job(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let job = choose_job(&window, "Merge which background agent?", |job| job.status == JobStatus::Exited).await?;
    settle_job(&window, job, JobAction::Merge, "Merged").await
}

pub(super) async fn discard_job(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let job = choose_job(&window, "Discard which background agent?", |_| true).await?;
    settle_job(&window, job, JobAction::Discard, "Discarded").await
}
