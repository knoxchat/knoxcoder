// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's commands (`commands.ts`, `knoxProductCommands.ts`). The workbench registers every id of [`ids`] and calls
//! [`Window::run`]; the ones that open a page or settle a change are its own.

mod chat;
mod checkpoint_config;
mod checkpoint_files;
mod checkpoints;
pub(crate) mod edit;
mod product;
#[cfg(test)]
mod tests;

use crate::agent::{debugging, diagnostics, mode, refactoring, screenshot, shadow};
use crate::{Window, memory, output, tips};
use anyhow::{Context, Result};
use futures::FutureExt;
use futures::future::BoxFuture;
use knox_types::{Range, ToastType};
use knox_util::js;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;

type Handler = fn(Arc<Window>, Vec<Value>) -> BoxFuture<'static, Result<Value>>;

macro_rules! commands {
    ($($id:literal => $handler:path,)*) => {
        const COMMANDS: &[(&str, Handler)] = &[$(($id, |window, args| $handler(window, args).boxed())),*];
    };
}

commands! {
    "knox.openChat" => chat::open_chat,
    "knox.newSession" => chat::new_session,
    "knoxchat.newSession" => chat::new_session,
    "knoxchat.focusKnoxInput" => chat::add_to_new_chat,
    "knoxchat.focusKnoxInputWithoutClear" => chat::add_to_chat,
    "knoxchat.focusEdit" => chat::edit_lines,
    "knoxchat.defaultQuickAction" => chat::edit_lines,
    "knoxchat.focusEditWithoutClear" => chat::edit_selection,
    "knoxchat.exitEditMode" => chat::exit_edit_mode,
    "knoxchat.quickFix" => chat::explain_problem,
    "knoxchat.customQuickActionSendToChat" => chat::quick_action,
    "knoxchat.debugTerminal" => chat::debug_terminal,
    "knoxchat.addModel" => chat::add_model,
    "knoxchat.sendMainUserInput" => chat::send,
    "knoxchat.sendToTerminal" => chat::send_to_terminal,
    "knoxchat.focusKnoxSessionId" => chat::focus_session,
    "knoxchat.applyCodeFromChat" => chat::apply_code,
    "knoxchat.selectFilesAsContext" => chat::add_files,
    "knoxchat.navigateTo" => chat::navigate,
    "knox.session.importTranscript" => chat::import_transcript,
    "knox.session.copyShareLink" => chat::copy_share_link,
    "knoxchat.showInlineCompletionStats" => chat::show_completion_stats,

    "knox.editAssist.run" => edit::assist,
    "knoxchat.customQuickActionStreamInlineEdit" => edit::quick_action,
    "knoxchat.writeCommentsForCode" => edit::write_comments,
    "knoxchat.writeDocstringForCode" => edit::write_docstring,
    "knoxchat.fixCode" => edit::fix_code,
    "knoxchat.optimizeCode" => edit::optimize_code,
    "knoxchat.fixGrammar" => edit::fix_grammar,

    "knox.batch.show" => edit::show_batch,
    "knox.batch.acceptAll" => edit::accept_all,
    "knox.batch.rejectAll" => edit::reject_all,
    "knox.batch.acceptSelected" => edit::accept_selected,
    "knox.batch.rejectSelected" => edit::reject_selected,
    "knoxchat.hideInlineTip" => tips::hide,
    "knoxchat.viewLogs" => output::show_log,
    "knoxchat.showJevLog" => output::show_judgments_log,
    "knoxchat.showHooksLog" => memory::show_hooks_log,

    "knox.openSettings" => product::open_settings,
    "knox.team.export" => product::export_team,
    "knox.team.import" => product::import_team,
    "knox.agents.list" => product::list_agents,
    "knox.agents.create" => product::create_agent,
    "knox.hooks.test" => product::test_hook,
    "knox.rules.review" => product::review_rules,
    "knox.org.pause" => product::pause_department,
    "knox.org.continue" => product::continue_department,
    "knox.org.setGoal" => product::set_goal,
    "knox.org.buildFromPrd" => product::build_from_prd,
    "knox.org.whyFile" => product::why_file,
    "knox.org.undoEpic" => product::undo_epic,
    "knox.org.standDown" => product::stand_down,
    "knox.memoryBrain.export" => product::export_memory,
    "knox.memoryBrain.wipe" => product::wipe_memory,
    "knox.bg.start" => product::start_job,
    "knox.bg.list" => product::list_jobs,
    "knox.bg.merge" => product::merge_job,
    "knox.bg.discard" => product::discard_job,

    "knox.toggleAgentMode" => mode::toggle,
    // An older id, which keybindings may name.
    "knox.toggleAgentModeCommand" => mode::toggle,
    "knox.undoLastOperation" => mode::undo,
    "knox.redoLastOperation" => mode::redo,
    "knox.enhancedUndo" => mode::undo,
    "knox.enhancedRedo" => mode::redo,
    "knox.showOperationHistory" => mode::show_history,
    "knox.clearOperationHistory" => mode::clear_history,
    "knox.applyShadowChanges" => shadow::apply,
    "knox.acceptShadowChanges" => shadow::accept,
    "knox.rejectShadowChanges" => shadow::reject,
    "knox.showDiffView" => shadow::show,
    "knox.checkDiagnostics" => diagnostics::check,
    "knox.fixDiagnostics" => diagnostics::fix,
    "knox.analyzeDebugSession" => debugging::analyze,
    "knox.suggestFixForError" => debugging::suggest_fix,
    "knox.addIntelligentBreakpoint" => debugging::add_breakpoint,
    "knox.captureScreenshot" => screenshot::take,
    "knox.renameSymbol" => refactoring::rename_symbol,
    "knox.extractMethod" => refactoring::extract_method,
    "knox.moveFile" => refactoring::move_file,
    "knox.extractInterface" => refactoring::extract_interface,
}

pub fn ids() -> impl Iterator<Item = &'static str> {
    let aliases = checkpoints::ALIASES.iter().map(|(alias, _)| *alias);
    COMMANDS.iter().chain(checkpoints::COMMANDS).map(|(id, _)| *id).chain(aliases)
}

impl Window {
    /// Runs a command. When it fails the user is told, and the answer is null.
    pub async fn run(self: &Arc<Self>, id: &str, args: Vec<Value>) -> Value {
        let id = checkpoints::ALIASES.iter().find(|(alias, _)| *alias == id).map_or(id, |(_, id)| id);
        let result = match COMMANDS.iter().chain(checkpoints::COMMANDS).find(|(known, _)| *known == id) {
            Some((_, run)) => run(self.clone(), args).await,
            None => Err(anyhow::anyhow!("There is no command {id}")),
        };
        self.reported(result).await
    }

    pub(crate) async fn reported<T: Default>(&self, result: Result<T>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => {
                drop(self.show_error(format!("{error:#}")).await);
                T::default()
            }
        }
    }

    pub(crate) async fn show(&self, kind: ToastType, message: String) -> Result<()> {
        self.editor.notify(kind, &message, &[]).await.map(drop)
    }

    pub(crate) async fn show_error(&self, message: String) -> Result<()> {
        self.show(ToastType::Error, message).await
    }

    async fn tell(&self, message: impl Into<String>) -> Result<Value> {
        self.show(ToastType::Info, message.into()).await.map(|()| Value::Null)
    }
}

/// The arguments of a command, which come from menus, keybindings, lenses and extensions.
trait Arguments {
    fn parse<T: DeserializeOwned>(&self, index: usize) -> Option<T>;

    fn text(&self, index: usize) -> Option<String> {
        self.parse(index)
    }
}

impl Arguments for Vec<Value> {
    fn parse<T: DeserializeOwned>(&self, index: usize) -> Option<T> {
        serde_json::from_value(self.get(index)?.clone()).ok()
    }
}

/// The part of `text` in `range`, whose columns count UTF-16 units.
fn range_text(text: &str, range: &Range) -> String {
    let (start, end) = (range.start, range.end);
    let lines = text.split('\n').enumerate().skip(start.line as usize).take((end.line.saturating_sub(start.line) + 1) as usize);
    let part = |(index, line): (usize, &str)| {
        let from = if index == start.line as usize { start.character as isize } else { 0 };
        let to = (index == end.line as usize).then_some(end.character as isize);
        js::slice(line, from, to).to_owned()
    };
    lines.map(part).collect::<Vec<_>>().join("\n")
}

/// The first folder of the workspace.
async fn folder(window: &Window) -> Result<std::path::PathBuf> {
    window.editor.workspace_folders().await?.into_iter().next().context("Open a folder first")
}
