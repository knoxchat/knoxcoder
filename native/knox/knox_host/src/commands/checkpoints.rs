// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The commands of the checkpoints (`checkpoints/registerCommands.ts`, `autoCheckpointCommands.ts`, `analysisCommands.ts`,
//! `shareCommands.ts`, `commandIds.ts`). Those of files are in [`super::checkpoint_files`], those of the settings in
//! [`super::checkpoint_config`].
//!
//! Scripts, menus, lenses and the graph call them with arguments; what is missing is asked for.

use super::{Arguments, Handler, checkpoint_config as config, checkpoint_files as files};
use crate::Window;
use crate::editor::{FileDialog, Input, Pick, PickItem};
use anyhow::Result;
use futures::FutureExt;
use knox_checkpoints::TEXTS;
use knox_checkpoints::engine::analysis::markdown;
use knox_checkpoints::engine::create::CreateOptions;
use knox_checkpoints::engine::format;
use knox_checkpoints::engine::list::is_listable;
use knox_checkpoints::engine::transfer::ExportOptions;
use knox_checkpoints::events::Event;
use knox_checkpoints::manager::{BranchAction, DirectRestore};
use knox_checkpoints::model::Checkpoint;
use knox_checkpoints::time::Time;
use knox_types::ToastType;
use knox_types::checkpoint::{ApplyResult, BisectResult, BisectVerdict, CheckpointConflict};
use knox_types::protocol::host::{ImportSharedBundle, ShareCheckpoints};
use knox_util::{js, uri};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::Display;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

const NONE: Result<Value> = Ok(Value::Null);
const DESCRIPTION_LENGTH: usize = 100;

/// `knox.checkpoints.<name> => handler, "the text for an error";`. Without that text the error stands alone.
macro_rules! commands {
    ($($name:literal => $handler:path $(, $failed:literal)?;)*) => {
        pub(super) const COMMANDS: &[(&str, Handler)] = &[$((concat!("knox.checkpoints.", $name), |window, args| {
            or_failed(window.clone(), concat!($($failed)?), $handler(window, args)).boxed()
        })),*];
    };
}

commands! {
    "init" => init, "checkpoint.failedInit";
    "create" => create, "checkpoint.failedCreate";
    "view" => view, "checkpoint.failedShow";
    "list" => list, "checkpoint.failedShow";
    "stats" => stats, "checkpoint.failedStats";
    "cleanup" => clean_up, "checkpoint.failedCleanup";
    "export" => export, "checkpoint.failedExport";
    "share" => share, "checkpoint.share.failed";
    "import" => import, "checkpoint.failedImport";
    "restore" => restore, "checkpoint.failedRestore";
    "analyze" => analyze, "checkpoint.analysis.failed";

    "checkout" => checkout, "checkpoint.checkout.failed";
    "cherryPick" => cherry_pick, "checkpoint.cherryPick.failed";
    "revert" => revert, "checkpoint.revert.failed";
    "mergeContinue" => merge_continue, "checkpoint.merge.continueFailed";
    "mergeAbort" => merge_abort, "checkpoint.merge.abortFailed";
    "createBranch" => create_branch;
    "switchBranch" => switch_branch;
    "mergeBranch" => merge_branch;
    "deleteBranch" => delete_branch;
    "stash" => stash, "checkpoint.stash.failed";
    "stashPop" => stash_pop, "checkpoint.stash.failed";
    "stashList" => stash_list, "checkpoint.stash.failed";
    "materializeWorktree" => materialize_worktree, "checkpoint.worktree.failed";
    "removeWorktree" => remove_worktree, "checkpoint.worktree.failed";
    "bisectStart" => bisect_start, "checkpoint.bisect.failed";
    "bisectGood" => bisect_good, "checkpoint.bisect.failed";
    "bisectBad" => bisect_bad, "checkpoint.bisect.failed";
    "bisectSkip" => bisect_skip, "checkpoint.bisect.failed";
    "bisectReset" => bisect_reset, "checkpoint.bisect.failed";
    "exportPatch" => export_patch, "checkpoint.patch.failed";
    "applyPatch" => apply_patch, "checkpoint.patch.failed";

    "undo" => undo;
    "redo" => redo;
    "toggleAuto" => toggle_auto;
    "showUndoHistory" => show_undo_history;
    "health" => health;
    "healthMetrics" => health_metrics;
    "runRecovery" => run_recovery;

    "fileHistory" => files::file_history, "checkpoint.failedRestore";
    "blame" => files::blame, "checkpoint.blame.failed";
    "hideBlame" => files::hide_blame, "checkpoint.blame.failed";
    "revealBlamed" => files::reveal_blamed, "checkpoint.failedShow";
    "showInlineDiff" => files::show_inline_diff, "checkpoint.failedShow";
    "hideDiff" => files::hide_diff;
    "restoreLine" => files::restore_line, "checkpoint.failedRestore";
    "restoreLineFromGutter" => files::restore_line_from_gutter, "checkpoint.failedRestore";
    "restoreBlock" => files::restore_block, "checkpoint.failedRestore";
    "viewFileDiff" => files::view_file_diff, "checkpoint.failedShow";

    "showConfiguration" => config::show_configuration;
    "createKnoxIgnore" => config::create_knox_ignore, "checkpoint.config.failedCreateKnoxIgnore";
    "configureScanDepth" => config::configure_scan_depth, "checkpoint.config.failedUpdateScanDepth";
    "configureMaxFileSize" => config::configure_max_file_size, "checkpoint.config.failedUpdateMaxFileSize";
    "showScanMetrics" => config::show_scan_metrics;
    "resetConfiguration" => config::reset_configuration, "checkpoint.config.failedReset";
}

/// The ids of earlier versions, which keybindings and scripts still use (KN-387).
pub(super) const ALIASES: &[(&str, &str)] = &[
    ("knoxchat.checkpoints.create", "knox.checkpoints.create"),
    ("knoxchat.checkpoints.list", "knox.checkpoints.list"),
    ("knoxchat.checkpoints.restore", "knox.checkpoints.restore"),
    ("knoxchat.checkpoints.healthCheck", "knox.checkpoints.health"),
    ("knoxchat.checkpoints.showMetrics", "knox.checkpoints.healthMetrics"),
    ("knoxchat.checkpoints.runRecovery", "knox.checkpoints.runRecovery"),
    ("knox.checkpoint.undo", "knox.checkpoints.undo"),
    ("knox.checkpoint.redo", "knox.checkpoints.redo"),
    ("knox.checkpoint.toggleAuto", "knox.checkpoints.toggleAuto"),
    ("knox.checkpoint.showHistory", "knox.checkpoints.showUndoHistory"),
    ("knox.checkpoint.createBranch", "knox.checkpoints.createBranch"),
    ("knox.checkpoint.switchBranch", "knox.checkpoints.switchBranch"),
    ("knox.checkpoint.showConfiguration", "knox.checkpoints.showConfiguration"),
    ("knox.checkpoint.createKnoxIgnore", "knox.checkpoints.createKnoxIgnore"),
    ("knox.checkpoint.configureScanDepth", "knox.checkpoints.configureScanDepth"),
    ("knox.checkpoint.configureMaxFileSize", "knox.checkpoints.configureMaxFileSize"),
    ("knox.checkpoint.showMetrics", "knox.checkpoints.showScanMetrics"),
    ("knox.checkpoint.resetConfiguration", "knox.checkpoints.resetConfiguration"),
    ("knox.checkpoint.showInlineDiff", "knox.checkpoints.showInlineDiff"),
    ("knox.checkpoint.hideDiff", "knox.checkpoints.hideDiff"),
    ("knox.checkpoint.restoreLine", "knox.checkpoints.restoreLine"),
    ("knox.checkpoint.restoreLineFromGutter", "knox.checkpoints.restoreLineFromGutter"),
    ("knox.checkpoint.viewFileDiff", "knox.checkpoints.viewFileDiff"),
    ("knox.checkpoint.restoreBlock", "knox.checkpoints.restoreBlock"),
];

/// Shows an error of `run` with the text `key`.
async fn or_failed(window: Arc<Window>, key: &str, run: impl Future<Output = Result<Value>>) -> Result<Value> {
    match run.await {
        Err(error) if !key.is_empty() => window.fail(key, format!("{error:#}")).await,
        result => result,
    }
}

fn answer(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

/// `value` as text, or as an object with the text in `key`.
fn named_text(args: &[Value], key: &str) -> Option<String> {
    let arg = args.first()?;
    Some(js::trim(arg.as_str().or_else(|| arg[key].as_str())?)).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// `checkpointIdFromArg`.
pub(super) fn checkpoint_id(args: &[Value]) -> Option<String> {
    named_text(args, "checkpointId")
}

/// `checkpointDescriptionFromArg`.
fn description(args: &[Value]) -> Option<String> {
    named_text(args, "description")
}

/// `checkpointSkipConfirmFromArg`: a script wants no question.
fn is_direct(args: &[Value]) -> bool {
    args.first().is_some_and(|arg| arg["direct"] == true || arg["confirm"] == false)
}

pub(super) fn short(id: &str) -> &str {
    js::truncate(id, 11)
}

fn why(message: Option<&String>) -> String {
    message.filter(|message| !message.is_empty()).map_or("unknown error", String::as_str).to_owned()
}

fn paths(conflicts: &[CheckpointConflict]) -> String {
    conflicts.iter().map(|conflict| conflict.path.as_str()).collect::<Vec<_>>().join(", ")
}

/// A row of a list of checkpoints: its name, when it was made, and its id.
fn row(checkpoint: &Checkpoint) -> PickItem {
    let names = [checkpoint.label.as_ref(), Some(&checkpoint.description), Some(&checkpoint.id)];
    let name = names.into_iter().flatten().find(|name| !name.is_empty());
    PickItem::new(name.cloned().unwrap_or_default()).description(format::local(checkpoint.created)).detail(&checkpoint.id)
}

impl Window {
    /// Shows a text of the checkpoints.
    pub(super) async fn say(&self, kind: ToastType, key: &str, args: &[(&str, &(dyn Display + Sync))]) -> Result<Value> {
        let text = TEXTS.t_with(key, &args.iter().map(|(name, value)| (*name, *value as &dyn Display)).collect::<Vec<_>>());
        self.editor.notify(kind, &text, &[]).await.map(|_| Value::Null)
    }

    pub(super) async fn inform(&self, key: &str) -> Result<Value> {
        self.say(ToastType::Info, key, &[]).await
    }

    pub(super) async fn fail(&self, key: &str, error: String) -> Result<Value> {
        self.say(ToastType::Error, key, &[("error", &error)]).await
    }

    /// Shows a message with a button for the graph. The command does not wait for the button.
    fn say_with_history(self: &Arc<Self>, text: String) {
        let window = self.clone();
        crate::runtime().spawn(async move {
            let button = TEXTS.t("checkpoint.viewHistory");
            let pressed = window.editor.notify(ToastType::Info, &text, std::slice::from_ref(&button)).await;
            if matches!(pressed, Ok(Some(pressed)) if pressed == button) {
                window.run("knox.checkpoints.view", Vec::new()).await;
            }
        });
    }

    /// Lets the user choose one of `checkpoints`; says so when there is none.
    pub(super) async fn pick_checkpoint(&self, checkpoints: Vec<Checkpoint>, placeholder: &str, row: fn(&Checkpoint) -> PickItem) -> Result<Option<String>> {
        if checkpoints.is_empty() {
            self.inform("checkpoint.noCheckpoints").await?;
            return Ok(None);
        }
        let pick = Pick { title: None, placeholder: TEXTS.t(placeholder), items: checkpoints.iter().map(row).collect() };
        Ok(self.editor.pick(pick).await?.and_then(|index| Some(checkpoints.get(index)?.id.clone())))
    }

    /// The checkpoint that the argument names, else the one that the user picks.
    async fn checkpoint_or_pick(&self, args: &[Value], placeholder: &str) -> Result<Option<String>> {
        match checkpoint_id(args) {
            Some(id) => Ok(Some(id)),
            None => self.pick_checkpoint(self.checkpoints.history(), placeholder, row).await,
        }
    }

    /// The graph shows the stash, the merge and the bisect too, which are not in the history.
    fn graph_changed(&self) {
        self.checkpoints.manager.shared.events.fire(&Event::HistoryChanged);
    }
}

/// The stores open with the window; for scripts.
async fn init(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.open_checkpoints().await;
    window.inform("checkpoint.initialized").await
}

async fn create(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let scripted = description(&args);
    let description = match &scripted {
        Some(description) => description.clone(),
        None => {
            let (empty, long) = (TEXTS.t("checkpoint.descCannotBeEmpty"), TEXTS.t("checkpoint.descMaxLength"));
            let input = Input { prompt: TEXTS.t("checkpoint.enterDescription"), placeholder: Some(TEXTS.t("checkpoint.descPlaceholder")), ..Input::default() };
            let check = |text: &str| if js::trim(text).is_empty() { Some(empty.clone()) } else { (js::len(text) > DESCRIPTION_LENGTH).then(|| long.clone()) };
            let Some(typed) = window.ask(input, check).await? else { return NONE };
            js::trim(&typed).to_owned()
        }
    };
    let id = window.checkpoints.manager.create(CreateOptions { description: Some(description), ..CreateOptions::default() }).await?;
    match &id {
        _ if scripted.is_some() => {}
        Some(id) => window.say_with_history(TEXTS.t_with("checkpoint.created", &[("id", &js::truncate(id, 8))])),
        None => drop(window.inform("checkpoint.noChanges").await?),
    }
    answer(id)
}

async fn view(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.run_command("workbench.action.knox.openCheckpointGraph", Vec::new()).await?;
    window.show_blame_with_graph().await.map(|()| Value::Null)
}

async fn list(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.show_list().await;
    NONE
}

/// `formatBytes` of `registerCommands.ts`, which differs from [`format::file_size`].
fn size(bytes: u64) -> String {
    let (mut size, mut unit) = (bytes as f64, 0);
    while size >= 1024.0 && unit < 4 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{} {}", js::round(size * 100.0) / 100.0, ["Bytes", "KB", "MB", "GB", "TB"][unit])
}

async fn stats(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let (stats, store) = manager.read_active(|engine| Ok((engine.statistics(), engine.store.clone()))).await?;
    let date = |key: &str, time: Option<Time>| time.map(|time| TEXTS.t_with(key, &[("date", &format::local(time).replacen(',', "", 1))]));
    let lines = [
        Some(TEXTS.t("checkpoint.statsTitle")),
        Some(TEXTS.t_with("checkpoint.totalCheckpoints", &[("count", &stats.total_checkpoints)])),
        Some(TEXTS.t_with("checkpoint.activeSessions", &[("count", &stats.total_sessions)])),
        Some(TEXTS.t_with("checkpoint.storageUsed", &[("size", &size(stats.total_storage_bytes))])),
        Some(TEXTS.t_with("checkpoint.filesTracked", &[("count", &stats.files_tracked)])),
        Some(TEXTS.t_with("checkpoint.averageSize", &[("size", &size(stats.avg_checkpoint_size))])),
        Some(TEXTS.t_with("checkpoint.storageLocation", &[("path", &store.display())])),
        date("checkpoint.oldest", stats.oldest_checkpoint),
        date("checkpoint.newest", stats.newest_checkpoint),
    ];
    let text = lines.into_iter().flatten().collect::<Vec<_>>().join("\n");
    let actions = ["checkpoint.openStorageFolder", "checkpoint.exportData", "checkpoint.cleanupOld", "checkpoint.viewHistory"].map(|key| TEXTS.t(key));
    let Some(pressed) = window.editor.notify(ToastType::Info, &text, &actions).await? else { return NONE };
    let command = match actions.iter().position(|action| *action == pressed) {
        Some(0) => return window.editor.open_external(&uri::editor_uri(&store)).await.map(|()| Value::Null),
        Some(1) => "knox.checkpoints.export",
        Some(2) => "knox.checkpoints.cleanup",
        _ => "knox.checkpoints.view",
    };
    window.editor.run_command(command, Vec::new()).await
}

async fn clean_up(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let days = |text: &str| config::parse_int(text).filter(|days| (1.0..=365.0).contains(days));
    let input = Input { prompt: TEXTS.t("checkpoint.enterRetention"), value: "7".into(), ..Input::default() };
    let Some(typed) = window.ask(input, |text| days(text).is_none().then(|| TEXTS.t("checkpoint.retentionValidation"))).await? else { return NONE };
    let Some(days) = days(&typed) else { return NONE };
    match window.checkpoints.manager.clean_up(days as u32).await {
        0 => window.inform("checkpoint.noOldCheckpoints").await,
        count => window.say(ToastType::Info, "checkpoint.cleanedUp", &[("count", &count), ("days", &days)]).await,
    }
}

fn bundles() -> FileDialog {
    let mut dialog = FileDialog::of("Knox Checkpoint Bundles", &["json"]);
    dialog.filters.push(("All Files".into(), vec!["*".into()]));
    dialog
}

async fn export(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let name = format!("knox-checkpoints-{}.knoxcp.json", js::truncate(&Time::now().to_string(), 10));
    let Some(file) = window.editor.save_dialog(FileDialog { default_path: Some(name.into()), ..bundles() }).await? else { return NONE };
    let target = file.clone();
    window.checkpoints.manager.change_active("export", move |engine| engine.export(&target, &ExportOptions::default())).await?;
    let text = TEXTS.t_with("checkpoint.exportedSuccess", &[("path", &file.display())]);
    let actions = ["checkpoint.openFile", "checkpoint.showInExplorer"].map(|key| TEXTS.t(key));
    let Some(pressed) = window.editor.notify(ToastType::Info, &text, &actions).await? else { return NONE };
    let command = if pressed == actions[0] { "vscode.open" } else { "revealFileInOS" };
    window.editor.run_command(command, vec![json!(uri::editor_uri(&file))]).await
}

async fn share(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let shared = window.checkpoints.manager.pages().share(ShareCheckpoints::default()).await;
    match shared.message {
        Some(error) if !shared.success && shared.cancelled != Some(true) => window.fail("checkpoint.share.failed", error).await,
        _ => NONE,
    }
}

async fn import(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let Some(file) = window.editor.open_dialog(bundles()).await? else { return NONE };
    let ways = ["checkpoint.mergeExisting", "checkpoint.importAsNewIds", "checkpoint.replaceExisting"];
    let items = ways.map(|way| PickItem::new(TEXTS.t(way)).description(TEXTS.t(&format!("{way}Desc"))));
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.handleImported"), items: items.into() };
    let Some(way) = window.editor.pick(pick).await? else { return NONE };
    let request = ImportSharedBundle { file_path: file.to_string_lossy().into_owned(), merge: Some(way != 2), remap_ids: Some(way == 1) };
    let imported = window.checkpoints.manager.pages().import(request).await;
    if imported.success {
        let count = imported.imported_count.unwrap_or_default();
        window.say_with_history(TEXTS.t_with("checkpoint.importedSuccess", &[("count", &count)]));
        return NONE;
    }
    if imported.cancelled == Some(true) { NONE } else { window.fail("checkpoint.failedImport", why(imported.message.as_ref())).await }
}

async fn restore(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let named = checkpoint_id(&args);
    if let Some(id) = named.as_ref().filter(|_| is_direct(&args)) {
        return answer(manager.restore_direct(id, DirectRestore { silent: true, ..DirectRestore::default() }).await);
    }
    let id = match named {
        Some(id) => Some(id),
        None => {
            let row = |checkpoint: &Checkpoint| {
                let item = PickItem::new(format!("$(history) {}", checkpoint.description)).description(format::local(checkpoint.created));
                item.detail(format!("ID: {}...", js::truncate(&checkpoint.id, 8)))
            };
            window.pick_checkpoint(window.checkpoints.history(), "checkpoint.auto.selectCheckpoint", row).await?
        }
    };
    let Some(id) = id else { return NONE };
    match manager.folder_of(&id).and_then(|folder| folder.engine.find(&id)) {
        Some(checkpoint) => manager.restore_with_question(&checkpoint).await,
        None => drop(window.say(ToastType::Error, "checkpoint.notFound", &[]).await?),
    }
    NONE
}

async fn analyze(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    if !manager.is_ready() {
        return window.say(ToastType::Error, "checkpoint.systemNotInit", &[]).await;
    }
    let id = match checkpoint_id(&args) {
        Some(id) => Some(id),
        None => {
            let mut history = window.checkpoints.history();
            history.retain(is_listable);
            let row = |checkpoint: &Checkpoint| {
                PickItem::new(format!("$(graph) {}", checkpoint.description)).description(format::local(checkpoint.created)).detail(&checkpoint.id)
            };
            window.pick_checkpoint(history, "checkpoint.analysis.selectCheckpoint", row).await?
        }
    };
    let Some(id) = id else { return NONE };
    let analyzed = manager.read_at(&id, |engine, id| Ok(engine.analyze(id)?.map(|analysis| markdown(&analysis, &engine.suggest_groups(None))))).await?;
    let Some(text) = analyzed else { return window.say(ToastType::Warning, "checkpoint.notFound", &[]).await };
    window.editor.show_new_document(&text, "markdown").await.map(|()| Value::Null)
}

async fn checkout(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(id) = window.checkpoint_or_pick(&args, "checkpoint.checkout.pickCheckpoint").await? else { return NONE };
    let gone = window.checkpoints.manager.change_at(&id, "checkout", |engine, id| engine.checkout(id, None)).await?;
    let text = if !gone.success() {
        window.fail("checkpoint.checkout.failed", why(gone.message.as_ref())).await?;
        None
    } else if gone.detached {
        Some(TEXTS.t_with("checkpoint.checkout.detached", &[("id", &short(&id))]))
    } else {
        Some(TEXTS.t_with("checkpoint.checkout.switched", &[("name", &gone.branch_id.as_deref().unwrap_or(short(&id)))]))
    };
    if let Some(text) = text {
        window.editor.notify(ToastType::Info, &text, &[]).await?;
    }
    Ok(json!({
        "success": gone.success(), "message": gone.message, "branchId": gone.branch_id, "checkpointId": gone.checkpoint_id, "detached": gone.detached,
        "stashed": gone.stash_id.is_some(), "stashId": gone.stash_id,
    }))
}

/// Says how a cherry-pick, a revert or a merge ended; the texts are those below `group`.
async fn tell_applied(window: &Window, result: &ApplyResult, group: &str) -> Result<Value> {
    let key = |name: &str| format!("checkpoint.{group}.{name}");
    let is_merge = group == "merge";
    if !result.conflicts.is_empty() {
        let text = key(if is_merge { "unresolved" } else { "conflicts" });
        window.say(ToastType::Warning, &text, &[("paths", &paths(&result.conflicts))]).await?;
    } else if result.empty == Some(true) && !is_merge {
        window.inform(&key("empty")).await?;
    } else if !result.success {
        window.fail(&key(if is_merge { "continueFailed" } else { "failed" }), why(result.message.as_ref())).await?;
    } else {
        let id = result.checkpoint_id.as_deref().unwrap_or_default();
        window.say(ToastType::Info, &key(if is_merge { "continued" } else { "applied" }), &[("id", &short(id))]).await?;
    }
    answer(result)
}

async fn cherry_pick(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(id) = window.checkpoint_or_pick(&args, "checkpoint.cherryPick.pickCheckpoint").await? else { return NONE };
    let result = window.checkpoints.manager.change_at(&id, "cherry-pick", |engine, id| engine.cherry_pick(id)).await?;
    tell_applied(&window, &result, "cherryPick").await
}

async fn revert(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(id) = window.checkpoint_or_pick(&args, "checkpoint.revert.pickCheckpoint").await? else { return NONE };
    let result = window.checkpoints.manager.change_at(&id, "revert", |engine, id| engine.revert(id, None)).await?;
    tell_applied(&window, &result, "revert").await
}

async fn merge_continue(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let result = window.checkpoints.manager.change_active("merge", |engine| engine.continue_merge()).await?;
    window.graph_changed();
    tell_applied(&window, &result, "merge").await
}

async fn merge_abort(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let result = window.checkpoints.manager.change_active("merge", |engine| engine.abort_merge()).await?;
    window.graph_changed();
    if result.success {
        window.inform("checkpoint.merge.aborted").await?;
    } else {
        window.fail("checkpoint.merge.abortFailed", why(result.message.as_ref())).await?;
    }
    answer(result)
}

async fn create_branch(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let input =
        Input { prompt: TEXTS.t("checkpoint.auto.enterBranchName"), placeholder: Some(TEXTS.t("checkpoint.auto.branchPlaceholder")), ..Input::default() };
    let name = window.editor.input(input).await?.unwrap_or_default();
    if !js::trim(&name).is_empty() {
        window.checkpoints.manager.create_branch(js::trim(&name), "").await;
    }
    NONE
}

async fn switch_branch(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.choose_branch(BranchAction::Switch).await;
    NONE
}

async fn merge_branch(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.choose_branch(BranchAction::Merge).await;
    NONE
}

async fn delete_branch(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.choose_branch(BranchAction::Delete).await;
    NONE
}

async fn stash(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let message = match description(&args) {
        None if !is_direct(&args) => {
            let input = Input {
                prompt: TEXTS.t("checkpoint.stash.enterMessage"),
                placeholder: Some(TEXTS.t("checkpoint.stash.messagePlaceholder")),
                ..Input::default()
            };
            let Some(typed) = window.editor.input(input).await? else { return NONE };
            Some(js::trim(&typed).to_owned()).filter(|text| !text.is_empty())
        }
        message => message,
    };
    let result = window.checkpoints.manager.change_active("stash", move |engine| engine.push_stash(message.as_deref())).await?;
    window.graph_changed();
    if result.empty == Some(true) {
        window.inform("checkpoint.stash.empty").await?;
    } else if !result.success {
        window.fail("checkpoint.stash.failed", why(result.message.as_ref())).await?;
    } else {
        window.say(ToastType::Info, "checkpoint.stash.pushed", &[("count", &result.file_count.unwrap_or_default())]).await?;
    }
    answer(result)
}

/// Says how the files of a stash came back.
async fn tell_unstashed(window: &Window, result: &ApplyResult, done: &str) -> Result<()> {
    if !result.conflicts.is_empty() {
        window.say(ToastType::Warning, "checkpoint.stash.conflicts", &[("paths", &paths(&result.conflicts))]).await?;
    } else if !result.success {
        window.fail("checkpoint.stash.failed", why(result.message.as_ref())).await?;
    } else {
        let files = result.restored_files.len() + result.removed_files.len();
        window.say(ToastType::Info, done, &[("id", &short(result.stash_id.as_deref().unwrap_or_default())), ("files", &files)]).await?;
    }
    Ok(())
}

async fn stash_pop(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let id = checkpoint_id(&args);
    let result = window.checkpoints.manager.change_active("stash", move |engine| engine.pop_stash(id.as_deref())).await?;
    window.graph_changed();
    if result.empty == Some(true) {
        window.inform("checkpoint.stash.none").await?;
    } else {
        tell_unstashed(&window, &result, "checkpoint.stash.popped").await?;
    }
    answer(result)
}

async fn stash_list(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let stashes = manager.read_active(|engine| Ok(engine.stashes())).await?;
    if stashes.is_empty() {
        window.inform("checkpoint.stash.none").await?;
        return answer(stashes);
    }
    let items = stashes.iter().map(|stash| {
        let name = stash.message.clone().filter(|message| !message.is_empty()).unwrap_or_else(|| stash.id.clone());
        let detail = format!("{} file(s) · {}", stash.file_snapshots.len(), stash.id);
        PickItem::new(name).description(format::local(stash.created_at)).detail(detail)
    });
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.stash.listPlaceholder"), items: items.collect() };
    let listed = answer(&stashes);
    let Some(id) = window.editor.pick(pick).await?.and_then(|index| Some(stashes.get(index)?.id.clone())) else { return listed };
    let actions = ["popAction", "applyAction", "dropAction"].map(|action| PickItem::new(TEXTS.t(&format!("checkpoint.stash.{action}"))));
    let Some(action) = window.editor.pick(Pick { title: None, placeholder: id.clone(), items: actions.into() }).await? else { return listed };
    let stash = id.clone();
    if action == 2 {
        let dropped = manager.change_active("stash", move |engine| engine.drop_stash(Some(&stash))).await?;
        if dropped.success {
            window.say(ToastType::Info, "checkpoint.stash.dropped", &[("id", &short(&id))]).await?;
        } else {
            window.fail("checkpoint.stash.failed", why(dropped.message.as_ref())).await?;
        }
    } else {
        let bring =
            move |engine: &knox_checkpoints::engine::Engine| if action == 0 { engine.pop_stash(Some(&stash)) } else { engine.apply_stash(Some(&stash)) };
        let result = manager.change_active("stash", bring).await?;
        tell_unstashed(&window, &result, if action == 0 { "checkpoint.stash.popped" } else { "checkpoint.stash.applied" }).await?;
    }
    window.graph_changed();
    listed
}

async fn materialize_worktree(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(id) = window.checkpoint_or_pick(&args, "checkpoint.worktree.pickCheckpoint").await? else { return NONE };
    // Shows the folder too.
    let result = window.checkpoints.manager.pages().materialize_worktree(&id).await;
    match result.path.as_ref().filter(|_| result.success) {
        Some(path) => window.say(ToastType::Info, "checkpoint.worktree.created", &[("path", path)]).await?,
        None => window.fail("checkpoint.worktree.failed", why(result.message.as_ref())).await?,
    };
    answer(result)
}

async fn remove_worktree(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let worktrees = manager.read_active(|engine| Ok(engine.worktrees())).await?;
    if worktrees.is_empty() {
        return window.inform("checkpoint.worktree.none").await;
    }
    let items = worktrees.iter().map(|tree| PickItem::new(&tree.path).description(short(&tree.checkpoint_id)).detail(&tree.id));
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.worktree.pickRemove"), items: items.collect() };
    let Some(id) = window.editor.pick(pick).await?.and_then(|index| Some(worktrees.get(index)?.id.clone())) else { return NONE };
    let tree = id.clone();
    let result = manager.change_active("worktree", move |engine| engine.remove_worktree(&tree)).await?;
    if result.success {
        window.say(ToastType::Info, "checkpoint.worktree.removed", &[("id", &short(&id))]).await?;
    } else {
        window.fail("checkpoint.worktree.failed", why(result.message.as_ref())).await?;
    }
    answer(result)
}

async fn bisect_start(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let history = window.checkpoints.history();
    // 2.x asked for the bad checkpoint also when the argument named it.
    let Some(bad) = window.checkpoint_or_pick(&args, "checkpoint.bisect.pickBad").await? else { return NONE };
    let items = [PickItem::new("(branch base)")].into_iter().chain(history.iter().map(row)).collect();
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.bisect.pickGood"), items };
    let good = window.editor.pick(pick).await?.and_then(|index| Some(history.get(index.checked_sub(1)?)?.id.clone()));
    let result = window.checkpoints.manager.change_at(&bad, "bisect", move |engine, bad| engine.start_bisect(bad, good.as_deref())).await?;
    tell_bisect(&window, result, None).await
}

/// Says which checkpoint is next, or the first bad one.
async fn tell_bisect(window: &Window, result: BisectResult, verdict: Option<BisectVerdict>) -> Result<Value> {
    if !result.success {
        let none = verdict.map(|_| TEXTS.t("checkpoint.bisect.none"));
        let error = result.message.as_ref().filter(|message| !message.is_empty()).or(none.as_ref());
        window.fail("checkpoint.bisect.failed", why(error)).await?;
        return answer(result);
    }
    let current = short(result.current_id.as_deref().unwrap_or_default());
    let remaining = result.remaining;
    match (&result.first_bad_id, verdict) {
        (Some(bad), _) => window.say(ToastType::Info, "checkpoint.bisect.found", &[("id", &short(bad))]).await?,
        (None, None) => window.say(ToastType::Info, "checkpoint.bisect.started", &[("id", &current), ("remaining", &remaining)]).await?,
        (None, Some(verdict)) => {
            let verdict = match verdict {
                BisectVerdict::Good => "good",
                BisectVerdict::Bad => "bad",
                BisectVerdict::Skip => "skip",
            };
            window.say(ToastType::Info, "checkpoint.bisect.stepped", &[("verdict", &verdict), ("id", &current), ("remaining", &remaining)]).await?
        }
    };
    window.graph_changed();
    answer(result)
}

async fn mark_bisect(window: Arc<Window>, verdict: BisectVerdict) -> Result<Value> {
    let result = window.checkpoints.manager.change_active("bisect", move |engine| engine.mark_bisect(verdict)).await?;
    tell_bisect(&window, result, Some(verdict)).await
}

async fn bisect_good(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    mark_bisect(window, BisectVerdict::Good).await
}

async fn bisect_bad(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    mark_bisect(window, BisectVerdict::Bad).await
}

async fn bisect_skip(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    mark_bisect(window, BisectVerdict::Skip).await
}

async fn bisect_reset(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let result = window.checkpoints.manager.change_active("bisect", |engine| engine.reset_bisect()).await?;
    window.graph_changed();
    window.inform("checkpoint.bisect.reset").await?;
    answer(result)
}

fn patches() -> FileDialog {
    let mut dialog = FileDialog::of(&TEXTS.t("checkpoint.patch.filter"), &["patch", "diff"]);
    dialog.filters.push((TEXTS.t("checkpoint.graph.allFilesFilter"), vec!["*".into()]));
    dialog
}

async fn export_patch(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(id) = window.checkpoint_or_pick(&args, "checkpoint.patch.pickCheckpoint").await? else { return NONE };
    let exported = window.checkpoints.manager.read_at(&id, |engine, id| engine.export_patch(id)).await?;
    let Some(patch) = exported.patch.clone().filter(|patch| exported.success && !patch.is_empty()) else {
        window.fail("checkpoint.patch.failed", why(exported.message.as_ref())).await?;
        return answer(exported);
    };
    let name = PathBuf::from(format!("knox-checkpoint-{}.patch", js::truncate(&id, 12)));
    let mut result = serde_json::to_value(exported)?;
    let Some(file) = window.editor.save_dialog(FileDialog { default_path: Some(name), ..patches() }).await? else { return Ok(result) };
    tokio::fs::write(&file, patch).await?;
    window.say(ToastType::Info, "checkpoint.patch.exported", &[("id", &short(&id))]).await?;
    result["path"] = json!(file.to_string_lossy());
    Ok(result)
}

async fn apply_patch(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let patch = match args.text(0).filter(|text| text.contains("diff --git")) {
        Some(patch) => patch,
        None => {
            let dialog = FileDialog { button: Some(TEXTS.t("checkpoint.patch.pickFile")), ..patches() };
            let Some(file) = window.editor.open_dialog(dialog).await? else { return NONE };
            String::from_utf8_lossy(&tokio::fs::read(file).await?).into_owned()
        }
    };
    let result = window.checkpoints.manager.change_active("patch", move |engine| engine.apply_patch(&patch)).await?;
    if !result.conflicts.is_empty() {
        window.say(ToastType::Error, "checkpoint.patch.conflicts", &[("paths", &paths(&result.conflicts))]).await?;
    } else if !result.success {
        window.fail("checkpoint.patch.failed", why(result.message.as_ref())).await?;
    } else {
        window.graph_changed();
        window.say(ToastType::Info, "checkpoint.patch.applied", &[("id", &short(result.checkpoint_id.as_deref().unwrap_or_default()))]).await?;
    }
    answer(result)
}

async fn undo(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.undo().await;
    NONE
}

async fn redo(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.redo().await;
    NONE
}

async fn toggle_auto(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.toggle_auto().await;
    NONE
}

async fn show_undo_history(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    let undo = manager.undo_stack();
    let steps = undo.iter().flat_map(|undo| {
        undo.stack.iter().enumerate().map(|(index, id)| {
            let is_current = i64::try_from(index).is_ok_and(|index| index == i64::from(undo.current_index));
            let item = PickItem::new(format!("{}{}", if is_current { "$(arrow-right) " } else { "" }, js::truncate(id, 8)));
            if is_current { item.description("(current)") } else { item }
        })
    });
    let pick = Pick { title: None, placeholder: TEXTS.t("checkpoint.auto.selectCheckpoint"), items: steps.collect() };
    if let Some(index) = window.editor.pick(pick).await? {
        manager.jump(index).await;
    }
    NONE
}

async fn health(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.show_health().await;
    NONE
}

async fn health_metrics(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.show_health_metrics().await;
    NONE
}

async fn run_recovery(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.checkpoints.manager.choose_recovery().await;
    NONE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_those_of_the_statistics_of_2x() {
        for (bytes, text) in [(0, "0 Bytes"), (1000, "1000 Bytes"), (1536, "1.5 KB"), (1_234_567, "1.18 MB"), (5 << 40, "5 TB")] {
            assert_eq!(size(bytes), text);
        }
    }

    #[test]
    fn arguments_are_texts_or_objects() {
        let id = |arg: Value| checkpoint_id(&[arg]);
        assert_eq!((id(json!(" cp_1 ")), id(json!({ "checkpointId": "cp_2" }))), (Some("cp_1".into()), Some("cp_2".into())));
        assert_eq!((id(json!("  ")), id(json!({ "id": "cp_3" })), id(json!(null)), checkpoint_id(&[])), (None, None, None, None));
        assert_eq!(description(&[json!({ "description": "Before the merge" })]).as_deref(), Some("Before the merge"));
        assert!(is_direct(&[json!({ "direct": true })]) && is_direct(&[json!({ "confirm": false })]));
        assert!(!is_direct(&[json!("cp_1")]) && !is_direct(&[json!({ "confirm": true })]) && !is_direct(&[]));
    }
}
