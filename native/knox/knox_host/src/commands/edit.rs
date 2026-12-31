// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Changes a model makes in open files, which the user reviews in the text (`diff/vertical/manager.ts`,
//! `diff/applyToFile.ts`): edits on request, code of the chat that is applied, and the one edit offered after another.

use super::{Arguments, range_text};
use crate::editor::{DiffEvent, StartDiff, StartedDiff};
use crate::window::{resource, settle_files};
use crate::{TEXTS, Window};
use anyhow::{Context, Result};
use futures::StreamExt;
use knox_agent::edit::assist::{NextEditState, next_edit_prompt, should_offer_next_edit};
use knox_agent::edit::lazy::apply_instantly;
use knox_agent::edit::stream_diff_lines;
use knox_config::config::KnoxConfig;
use knox_config::project_path;
use knox_config::text::fence_language;
use knox_llm::messages::content::text_of;
use knox_llm::messages::tokens::{prune_lines_from_bottom, prune_lines_from_top};
use knox_llm::templates::{EditRequest, apply_prompt};
use knox_types::protocol::events::{ApplyState, EditStatus, UiEvent};
use knox_types::protocol::host::{ApplyToFile, EditExit, EditSendPrompt, InsertAtCursor, OverwriteFile};
use knox_types::{CancellationToken, DiffLine, DiffLineType, Ide, Llm, ModelRole, Range, RangeInFileWithContents, ToastType};
use knox_util::{js, uri};
use serde::Deserialize;
use serde_json::Value;
use std::ops;
use std::path::Path;
use std::sync::Arc;

const NEXT_EDIT_SETTING: &str = "knoxchat.editAssist.nextEdit";
/// The stream of the edit mode in the chat.
const EDIT_STREAM: &str = "edit";
/// Lines that came at once go to the editor together.
const LINES_AT_ONCE: usize = 200;

#[derive(Default)]
pub(crate) struct Edit {
    pub uri: String,
    /// Whole lines, counted from 0; `None` for the file.
    pub lines: Option<ops::Range<u32>>,
    pub prompt: String,
    /// The title of a model; the first one when there is no such model.
    pub model: Option<String>,
    pub stream_id: Option<String>,
    pub only_one_insertion: bool,
    /// Code to put in, for models that have a template for that.
    pub new_code: Option<String>,
}

/// The lines a range touches. The last one is out when nothing of it is in, as after a triple click.
pub(crate) fn whole_lines(range: &Range) -> ops::Range<u32> {
    let last = if range.end.character == 0 && range.end.line > range.start.line { range.end.line - 1 } else { range.end.line };
    range.start.line..last + 1
}

/// The title of the model for edits: of its role, or the one of the chat.
fn edit_model(config: &KnoxConfig) -> Option<String> {
    [ModelRole::Edit, ModelRole::Chat].iter().find_map(|role| config.settings.selected_model_by_role.get(role)?.as_ref()).map(|model| model.title.clone())
}

pub(crate) fn serve(window: &Arc<Window>) {
    window.on(|window, request: ApplyToFile| async move { window.apply_to_file(request).await });
    window.on(|window, EditSendPrompt { prompt, range, selected_model_title }| async move {
        let lines = Some(whole_lines(&range.range));
        let edit = Edit {
            uri: resource(&range.filepath),
            lines,
            prompt: text_of(&prompt).into_owned(),
            model: Some(selected_model_title),
            stream_id: Some(EDIT_STREAM.into()),
            ..Default::default()
        };
        let file_after_edit = window.stream_edit(edit).await?;
        let status = if file_after_edit.is_some() { EditStatus::Accepting } else { EditStatus::NotStarted };
        window.messenger.send(UiEvent::EditStatus { status, file_after_edit });
        Ok(())
    });
    window.on(|window, EditExit { should_focus_editor }| async move {
        if should_focus_editor {
            window.editor.run_command("workbench.action.focusActiveEditorGroup", Vec::new()).await?;
        }
        window.editor.mark_edit(None).await
    });
    window.on(|window, InsertAtCursor { text }| async move { window.editor.insert_text(&text).await });
    window.on(|window, OverwriteFile { filepath, prev_file_content }| async move { window.undo_edit(&resource(&filepath), prev_file_content).await });

    let weak = Arc::downgrade(window);
    window.editor.on_diff_event(Arc::new(move |event| {
        let Some(window) = weak.upgrade() else { return };
        match event {
            DiffEvent::State(state) => window.messenger.send(UiEvent::ApplyState(state)),
            DiffEvent::Settled { uri, accepted } => {
                // The answer in the chat is done, and so is the edit mode.
                window.messenger.send(UiEvent::EditStatus { status: EditStatus::Done, file_after_edit: None });
                window.messenger.send(UiEvent::ExitEdit);
                if accepted {
                    crate::runtime().spawn(async move { window.reported(window.offer_next_edit(&uri).await).await });
                }
            }
        }
    }));
}

/// The argument of `knox.editAssist.run`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assist {
    uri: String,
    start_line: u32,
    end_line: u32,
    prompt: String,
}

pub(super) async fn assist(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    if let Some(Assist { uri, start_line, end_line, prompt }) = args.parse(0) {
        window.assist(uri, Some(start_line..end_line + 1), prompt, false).await?;
    }
    Ok(Value::Null)
}

/// A lens of the config's quick actions: a prompt and the range of the symbol.
pub(super) async fn quick_action(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let prompt = args.text(0).context("the quick action has no prompt")?;
    window.edit_selection(prompt, args.parse(1), false).await
}

macro_rules! menu_edits {
    ($($name:ident: $field:ident, $text:literal, $only_one_insertion:literal;)*) => {$(
        pub(super) async fn $name(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
            let config = window.config.config().await?;
            let own = config.settings.experimental.as_ref().and_then(|experimental| experimental.context_menu_prompts.as_ref()?.$field.clone());
            let prompt = own.filter(|prompt| !prompt.is_empty()).unwrap_or_else(|| TEXTS.t($text));
            window.edit_selection(prompt, None, $only_one_insertion).await
        }
    )*};
}

menu_edits! {
    write_comments: comment, "commands.writeComments", false;
    write_docstring: docstring, "commands.writeDocstring", true;
    fix_code: fix, "commands.fixCode", false;
    optimize_code: optimize, "commands.optimizeCode", false;
    fix_grammar: fix_grammar, "commands.fixGrammar", false;
}

impl Window {
    /// Edits the selected lines, or those of `range`.
    async fn edit_selection(&self, prompt: String, range: Option<Range>, only_one_insertion: bool) -> Result<Value> {
        let config = self.config.config().await?;
        let Some(selection) = self.editor.selection().await? else { return Ok(Value::Null) };
        let lines = range.map_or_else(|| selection.range.start.line..selection.range.end.line + 1, |range| range.start.line..range.end.line + 1);
        self.stream_edit(Edit { uri: selection.uri, lines: Some(lines), prompt, model: edit_model(&config), only_one_insertion, ..Default::default() }).await?;
        Ok(Value::Null)
    }

    async fn assist(&self, uri: String, lines: Option<ops::Range<u32>>, prompt: String, follow_up: bool) -> Result<()> {
        let config = self.config.config().await?;
        self.ide.open_file(&uri).await?;
        *self.next_edit.lock().unwrap() = Some(NextEditState { file_uri: uri.clone(), prompt: prompt.clone(), follow_up });
        self.stream_edit(Edit { uri, lines, prompt, model: edit_model(&config), ..Default::default() }).await.map(drop)
    }

    /// One more edit in the file, when the accepted one came from a lens.
    async fn offer_next_edit(&self, uri: &str) -> Result<()> {
        const SHOW: &str = "Show one edit";
        let state = {
            let mut state = self.next_edit.lock().unwrap();
            if !should_offer_next_edit(state.as_ref(), uri, self.editor.setting(NEXT_EDIT_SETTING) != false) {
                return Ok(());
            }
            state.take().expect("there is one to offer")
        };
        let question = "Knox: look for one related edit in this file?";
        if self.editor.notify(ToastType::Info, question, &[SHOW.into(), "No thanks".into()]).await?.as_deref() == Some(SHOW) {
            self.assist(state.file_uri, None, next_edit_prompt(&state.prompt), true).await?;
        }
        Ok(())
    }

    async fn stream_edit(&self, edit: Edit) -> Result<Option<String>> {
        let config = self.config.config().await?;
        let llm = self.llm(config.model(edit.model.as_deref())?).await?;
        self.stream_edit_of(&*llm, edit).await
    }

    /// Asks the model and shows its answer in the file as it comes. The text of the file with all of it, or `None` when the user
    /// settled the change meanwhile, the document is not open, or the model failed, of which the user is told.
    pub(super) async fn stream_edit_of(&self, llm: &dyn Llm, edit: Edit) -> Result<Option<String>> {
        let start = StartDiff { uri: edit.uri.clone(), lines: edit.lines.clone(), stream_id: edit.stream_id.clone() };
        let Some(StartedDiff { id, text }) = self.editor.start_diff(start).await? else { return Ok(None) };
        self.editor.mark_edit(None).await?;
        let (prefix, code, suffix) = around_lines(&text, edit.lines.as_ref());
        match self.stream_into(id, llm, &edit, [&prefix, &code, &suffix]).await {
            Ok(Some(written)) => {
                self.editor.finish_diff(id).await?;
                Ok(Some(format!("{prefix}{}{suffix}", written.join("\n"))))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                self.editor.drop_diff(id).await?;
                let message = TEXTS.t_with("diff.streamError", &[("error", &format!("{error:#}"))]);
                self.show_error(message).await?;
                Ok(None)
            }
        }
    }

    /// The lines that stay or are new; `None` once nobody waits for more.
    async fn stream_into(&self, id: u64, llm: &dyn Llm, edit: &Edit, [prefix, code, suffix]: [&str; 3]) -> Result<Option<Vec<String>>> {
        let part = llm.context_length() as usize / 4;
        let request = EditRequest {
            user_input: &edit.prompt,
            prefix: prune_lines_from_top(prefix, part),
            code_to_edit: code,
            suffix: prune_lines_from_bottom(suffix, part),
            language: &fence_language(&edit.uri),
        };
        let messages = edit.new_code.as_deref().map(|new_code| apply_prompt(llm.description(), code, new_code)).transpose()?.flatten();
        let cancel = CancellationToken::new();
        let _cancelled_at_the_end = cancel.clone().drop_guard();
        let stream = stream_diff_lines(llm, &request, messages, edit.only_one_insertion, cancel).await?;
        let mut written = Vec::new();
        let mut chunks = stream.ready_chunks(LINES_AT_ONCE);
        while let Some(lines) = chunks.next().await {
            let lines: Vec<DiffLine> = lines.into_iter().collect::<Result<_>>()?;
            written.extend(lines.iter().filter(|line| line.kind != DiffLineType::Old).map(|line| line.line.clone()));
            if !self.editor.push_diff_lines(id, lines).await? {
                return Ok(None);
            }
        }
        Ok(Some(written))
    }

    /// The file that a block of the chat names. Models write the path in the workspace, which 2.x took for one from the root of the disk.
    async fn file_of_block(&self, file: &str) -> Result<String> {
        if file.contains("://") || Path::new(file).is_absolute() { Ok(resource(file)) } else { project_path::to_write(&*self.ide, file).await }
    }

    /// Puts code of the chat into a file, or into the active one: without a model when it is certain where it goes.
    async fn apply_to_file(&self, request: ApplyToFile) -> Result<()> {
        let ApplyToFile { text, stream_id, cur_selected_model_title, filepath } = request;
        let state = |status: &str, file_content: String, filepath: Option<String>| {
            let num_diffs = (status == "closed").then_some(0);
            self.messenger.send(UiEvent::ApplyState(ApplyState {
                stream_id: stream_id.clone(),
                status: Some(status.into()),
                num_diffs,
                filepath,
                file_content: Some(file_content),
            }));
        };
        state("streaming", text.clone(), filepath.clone());
        let uri = match filepath.as_deref().filter(|file| !file.is_empty()) {
            Some(file) => {
                let uri = match self.file_of_block(file).await {
                    Ok(uri) => uri,
                    Err(error) => {
                        self.show_error(format!("{error:#}")).await?;
                        state("closed", text, filepath);
                        return Ok(());
                    }
                };
                if !self.ide.file_exists(&uri).await? {
                    self.ide.write_file(&uri, "").await?;
                }
                self.ide.open_file(&uri).await?;
                Some(uri)
            }
            None => self.editor.active_file().await?.map(|file| file.path),
        };
        let contents = match &uri {
            Some(uri) => self.editor.document_text(uri).await?,
            None => None,
        };
        let (Some(uri), Some(contents)) = (uri, contents) else {
            self.show_error(TEXTS.t("diff.noActiveEditor")).await?;
            state("closed", text, filepath);
            return Ok(());
        };
        if js::trim(&contents).is_empty() {
            self.editor.write_document(&uri, &format!("{text}{contents}")).await?;
            state("closed", text, Some(uri));
            return Ok(());
        }
        let contents = match self.preview(&uri, &contents, &text).await {
            Ok(true) => {
                // The user may have closed the file, or gone on writing in it.
                self.ide.open_file(&uri).await?;
                self.editor.document_text(&uri).await?
            }
            Ok(false) => {
                state("closed", contents, Some(uri));
                return Ok(());
            }
            Err(error) => {
                self.show_error(format!("{error:#}")).await?;
                state("closed", contents, Some(uri));
                return Ok(());
            }
        };
        let Some(contents) = contents else {
            self.show_error(TEXTS.t("diff.noActiveEditor")).await?;
            state("closed", text, Some(uri));
            return Ok(());
        };

        let (config, errors) = match self.config.config().await {
            Ok(config) => (Some(config), None),
            Err(error) => (None, Some(error)),
        };
        let model = config.as_ref().and_then(|config| {
            let of_role = config.settings.selected_model_by_role.get(&ModelRole::Apply).and_then(Option::as_ref);
            of_role.or_else(|| config.settings.models.iter().find(|model| model.title == cur_selected_model_title)).map(|model| model.title.clone())
        });
        let Some(model) = model else {
            let message = match errors {
                Some(_) => TEXTS.t("diff.failedLoadConfig"),
                None => TEXTS.t_with("diff.modelNotFound", &[("title", &cur_selected_model_title)]),
            };
            self.show_error(message).await?;
            state("closed", text, Some(uri));
            return Ok(());
        };

        let (grammars, code, of) = (self.shared.grammars.clone(), text.clone(), uri.clone());
        // Reading a syntax tree of a big file takes a while.
        if let Some(lines) = tokio::task::spawn_blocking(move || apply_instantly(&grammars, &contents, &code, &of)).await? {
            let Some(StartedDiff { id, .. }) = self.editor.start_diff(StartDiff { uri, lines: None, stream_id: Some(stream_id) }).await? else { return Ok(()) };
            if self.editor.push_diff_lines(id, lines).await? {
                self.editor.finish_diff(id).await?;
            }
            return Ok(());
        }
        let selection = self.editor.selection().await?.filter(|selection| selection.uri == uri && selection.range.start != selection.range.end);
        let prompt = format!("The following code was suggested as an edit:\n```\n{text}\n```\nPlease apply it to the previous code.");
        let lines = selection.map(|selection| selection.range.start.line..selection.range.end.line + 1);
        let edit = Edit { uri, lines, prompt, model: Some(model), stream_id: Some(stream_id), new_code: Some(text), ..Default::default() };
        self.stream_edit(edit).await.map(drop)
    }

    /// Takes back what the chat wrote to a file. `before` is its text until then; without one the file was new.
    async fn undo_edit(&self, uri: &str, before: Option<String>) -> Result<()> {
        if let Some(before) = before {
            self.ide.open_file(uri).await?;
            return self.ide.write_file(uri, &before).await;
        }
        // A tab with unsaved changes could write the file again.
        self.editor.close_document(uri).await?;
        match tokio::fs::remove_file(uri::to_path(uri)).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                let message = TEXTS.t_with("diff.deleteFileFailed", &[("filepath", &uri::basename(uri))]);
                self.show_error(message).await
            }
            _ => Ok(()),
        }
    }

    /// The selected code for the chat, from the start of its first line when only blanks are before it. `None` without a
    /// selection.
    pub(super) async fn selected_code(&self) -> Result<Option<RangeInFileWithContents>> {
        let Some(selection) = self.editor.selection().await?.filter(|selection| selection.range.start != selection.range.end) else { return Ok(None) };
        let Some(text) = self.editor.document_text(&selection.uri).await? else { return Ok(None) };
        let range = selection.range;
        let line_start = Range { start: knox_types::Position { character: 0, ..range.start }, end: range.start };
        let from_line_start = js::trim(&range_text(&text, &line_start)).is_empty();
        let shown = if from_line_start { Range { start: line_start.start, end: range.end } } else { range };
        Ok(Some(RangeInFileWithContents { filepath: selection.uri, contents: range_text(&text, &shown), range }))
    }
}

/// KN-344: the page for the changes of several files.
pub(super) async fn show_batch(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.show_chat_with(UiEvent::Navigate { path: "/batch-diff".into(), toggle: false }).await
}

async fn settle(window: &Window, files: Option<Vec<String>>, accept: bool) -> Result<Value> {
    Ok(serde_json::to_value(settle_files(&*window.editor, files, accept).await?)?)
}

pub(super) async fn accept_all(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    settle(&window, None, true).await
}

pub(super) async fn reject_all(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    settle(&window, None, false).await
}

/// The argument is the URIs of the files.
pub(super) async fn accept_selected(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    settle(&window, Some(args.parse(0).unwrap_or_default()), true).await
}

pub(super) async fn reject_selected(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    settle(&window, Some(args.parse(0).unwrap_or_default()), false).await
}

/// The text before `lines`, theirs without the last line break, and the text after them.
fn around_lines(text: &str, lines: Option<&ops::Range<u32>>) -> (String, String, String) {
    let text = text.replace("\r\n", "\n");
    let Some(lines) = lines else { return (String::new(), text, String::new()) };
    let all: Vec<&str> = text.split('\n').collect();
    let start = (lines.start as usize).min(all.len() - 1);
    let end = (lines.end as usize).clamp(start + 1, all.len());
    let before: String = all[..start].iter().flat_map(|line| [*line, "\n"]).collect();
    let after: String = all[end..].iter().flat_map(|line| ["\n", *line]).collect();
    (before, all[start..end].join("\n"), after)
}
