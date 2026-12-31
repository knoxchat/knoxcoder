// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands that give the chat something: code, files, a message, another session.

use super::edit::whole_lines;
use super::{Arguments, range_text};
use crate::editor::{FileDialog, Input};
use crate::language::text_of_uri;
use crate::{TEXTS, Window};
use anyhow::{Result, bail};
use knox_agent::edit::assist::{find_assist_targets, target_at_line};
use knox_config::sessions::{self, transcript};
use knox_types::protocol::events::UiEvent;
use knox_types::{FileType, Ide, Position, Range, RangeInFileWithContents, ToastType};
use knox_util::{js, links, uri};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const OPEN_CHAT: &str = "workbench.action.knox.openChat";
const HIDE_CHAT: &str = "workbench.action.closeAuxiliaryBar";
const TRANSCRIPTS: [&str; 3] = ["md", "markdown", "txt"];
const NONE: Result<Value> = Ok(Value::Null);

impl Window {
    async fn show_chat(&self) -> Result<()> {
        self.editor.run_command(OPEN_CHAT, Vec::new()).await.map(drop)
    }

    pub(super) async fn show_chat_with(&self, event: UiEvent) -> Result<Value> {
        self.show_chat().await?;
        self.messenger.send(event);
        NONE
    }

    async fn add_selection(&self) -> Result<Value> {
        if let Some(range) = self.selected_code().await? {
            self.messenger.send(UiEvent::HighlightedCode { range, prompt: None, should_run: false });
        }
        NONE
    }

    /// Asks the chat about a part of the active file.
    async fn ask_about(&self, range: Option<Range>, prompt: String) -> Result<Value> {
        let Some(file) = self.editor.active_file().await? else { return NONE };
        let range = range.unwrap_or_default();
        let range = RangeInFileWithContents { contents: range_text(&file.contents, &range), filepath: file.path, range };
        self.show_chat_with(UiEvent::HighlightedCode { range, prompt: Some(prompt), should_run: true }).await
    }

    /// Whether the edit mode has to wait for a change that is still shown.
    async fn has_change(&self, uri: &str) -> Result<bool> {
        Ok(self.editor.pending_diffs().await?.iter().any(|(file, _)| file == uri))
    }
}

/// `knox.openChat` of the API for extensions: shows the chat, and sends `prompt` when there is one.
pub(super) async fn open_chat(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let prompt = args.first().and_then(|options| options["prompt"].as_str()).map(js::trim).filter(|prompt| !prompt.is_empty());
    window.show_chat_with(prompt.map_or(UiEvent::FocusInput { clear: false }, |prompt| UiEvent::UserInput { input: prompt.into() })).await
}

pub(super) async fn new_session(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.show_chat_with(UiEvent::NewSession { prompt: None }).await
}

/// Starts a session with the selected code. From an empty chat that has the focus, it hides the chat.
pub(super) async fn add_to_new_chat(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let chat = window.editor.chat_state().await?;
    if chat.has_focus && !chat.has_messages {
        return window.editor.run_command(HIDE_CHAT, Vec::new()).await;
    }
    window.show_chat_with(UiEvent::FocusInput { clear: true }).await?;
    if chat.has_focus { NONE } else { window.add_selection().await }
}

/// Adds the selected code to the session, or hides the chat when it has the focus.
pub(super) async fn add_to_chat(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    if window.editor.chat_state().await?.has_focus {
        return window.editor.run_command(HIDE_CHAT, Vec::new()).await;
    }
    window.show_chat_with(UiEvent::FocusInput { clear: false }).await?;
    window.add_selection().await
}

#[derive(Deserialize)]
struct EditArguments {
    range: Option<Range>,
}

/// Starts the edit mode for the selected lines or the ones of a lens. Without a selection it takes the stub or the TODO at the
/// cursor, or the line of it.
pub(super) async fn edit_lines(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    window.show_chat_with(UiEvent::FocusEdit { clear: true }).await?;
    let Some(selection) = window.editor.selection().await? else { return NONE };
    if window.has_change(&selection.uri).await? {
        window.messenger.send(UiEvent::FocusInput { clear: false });
        return NONE;
    }
    let Some(text) = window.editor.document_text(&selection.uri).await? else { return NONE };
    let of_lens = args.parse::<EditArguments>(0).and_then(|args| args.range);
    let target = || {
        let is_empty = selection.range.start == selection.range.end;
        let targets = if is_empty { find_assist_targets(&text, &selection.language) } else { Vec::new() };
        target_at_line(&targets, selection.range.start.line as usize).map(|target| target.start_line as u32..target.end_line as u32 + 1)
    };
    let lines = match of_lens {
        Some(range) => range.start.line..range.end.line + 1,
        None => target().unwrap_or_else(|| whole_lines(&selection.range)),
    };
    let last = lines.end - 1;
    let length = text.split('\n').nth(last as usize).map_or(0, |line| js::len(line.strip_suffix('\r').unwrap_or(line)) as u32);
    let range = Range { start: Position { line: lines.start, character: 0 }, end: Position { line: last, character: length } };
    window.editor.mark_edit(Some((selection.uri.clone(), lines))).await?;
    window.messenger.send(UiEvent::EditCode(RangeInFileWithContents { contents: range_text(&text, &range), filepath: selection.uri, range }));
    NONE
}

/// Starts the edit mode for the selected code, or for the whole file.
pub(super) async fn edit_selection(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.show_chat_with(UiEvent::FocusEdit { clear: false }).await?;
    let Some(file) = window.editor.active_file().await? else { return NONE };
    if window.has_change(&file.path).await? {
        window.messenger.send(UiEvent::FocusInput { clear: false });
        return NONE;
    }
    let code = window.selected_code().await?.unwrap_or_else(|| whole_file(file.path, file.contents));
    window.messenger.send(UiEvent::EditCode(code));
    NONE
}

/// The range ends at the start of the last line, as the chat counts the lines of a file.
fn whole_file(filepath: String, contents: String) -> RangeInFileWithContents {
    let line = contents.split('\n').count() as u32 - 1;
    RangeInFileWithContents { filepath, range: Range { start: Position::default(), end: Position { line, character: 0 } }, contents }
}

pub(super) async fn exit_edit_mode(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.editor.mark_edit(None).await?;
    window.messenger.send(UiEvent::ExitEdit);
    NONE
}

/// "Ask Knox" of the light bulb: the lines around a problem, and its message.
pub(super) async fn explain_problem(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let message = args.text(1).unwrap_or_default();
    let prompt = TEXTS.t_with("commands.errorExplain", &[("message", &message)]);
    window.ask_about(args.parse(0), prompt).await
}

/// A quick action of the config that goes to the chat: a prompt and the range of the symbol.
pub(super) async fn quick_action(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    window.ask_about(args.parse(1), args.text(0).unwrap_or_default()).await
}

pub(super) async fn debug_terminal(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let contents = window.ide.terminal_contents().await?;
    let input = TEXTS.t_with("commands.debugTerminal", &[("contents", &js::trim(&contents))]);
    window.show_chat_with(UiEvent::UserInput { input }).await
}

pub(super) async fn add_model(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.show_chat_with(UiEvent::AddModel).await
}

pub(super) async fn send(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    if let Some(input) = args.text(0) {
        window.messenger.send(UiEvent::UserInput { input });
    }
    NONE
}

pub(super) async fn send_to_terminal(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    if let Some(command) = args.text(0) {
        window.ide.run_command(&command, Default::default()).await?;
    }
    NONE
}

pub(super) async fn focus_session(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let session_id = match args.text(0) {
        Some(id) => Some(id),
        None => window.editor.input(Input { prompt: TEXTS.t("commands.enterSessionId").into(), ..Default::default() }).await?,
    };
    match session_id.filter(|id| !id.trim().is_empty()) {
        Some(id) => window.show_chat_with(UiEvent::FocusSession { session_id: Some(id) }).await,
        None => NONE,
    }
}

pub(super) async fn apply_code(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.messenger.send(UiEvent::ApplyCodeFromChat);
    NONE
}

pub(super) async fn navigate(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(path) = args.text(0) else { return NONE };
    window.show_chat_with(UiEvent::Navigate { path, toggle: args.parse(1).unwrap_or(false) }).await
}

/// The files that are selected in the explorer; of a folder, the files right in it.
pub(super) async fn add_files(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let Some(selected) = args.parse::<Vec<Value>>(1).or_else(|| Some(vec![args.first().filter(|uri| !uri.is_null())?.clone()])) else {
        bail!("{}", TEXTS.t("commands.noFilesSelected"));
    };
    window.show_chat().await?;
    let mut files = Vec::new();
    for resource in selected {
        let resource = resource.as_str().map_or_else(|| text_of_uri(&resource), str::to_owned);
        if tokio::fs::metadata(uri::to_path(&resource)).await.is_ok_and(|found| found.is_dir()) {
            let entries = window.ide.list_dir(&resource).await?.into_iter().filter(|(_, kind)| *kind == FileType::File);
            files.extend(entries.map(|(name, _)| uri::editor_uri(&uri::to_path(&resource).join(name))));
        } else {
            files.push(resource);
        }
    }
    for file in files {
        // One that is binary or too big does not keep the others out.
        if let Ok(contents) = window.ide.read_file(&file).await {
            window.messenger.send(UiEvent::HighlightedCode { range: whole_file(file, contents), prompt: None, should_run: false });
        }
    }
    NONE
}

fn transcripts(button: &str) -> FileDialog {
    FileDialog { button: Some(button.into()), ..FileDialog::of("Markdown", &TRANSCRIPTS) }
}

/// Makes a session of a transcript: of a link after a question, as any web page can open one, of the explorer, or of a dialog.
pub(super) async fn import_transcript(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    const IMPORT: &str = "Import";
    let of_link = args.first().and_then(Value::as_str).filter(|path| !path.trim().is_empty()).map(PathBuf::from);
    let file = match (of_link, args.first().filter(|uri| uri.is_object())) {
        (Some(path), _) => {
            let question = format!("Import Knox transcript from {}?", name_of(&path));
            if window.editor.notify(ToastType::Info, &question, &[IMPORT.into()]).await?.as_deref() != Some(IMPORT) {
                return NONE;
            }
            Some(path)
        }
        (None, Some(resource)) => Some(uri::to_path(&text_of_uri(resource))),
        (None, None) => window.editor.open_dialog(transcripts("Import transcript")).await?,
    };
    let Some(file) = file else { return NONE };
    let text = String::from_utf8_lossy(&tokio::fs::read(&file).await?).into_owned();
    let Some(transcript) = transcript::parse(&text) else {
        bail!("Knox: no User/Assistant turns found, or the file is over 5 MB. Use a transcript from /share or Export as Markdown.");
    };
    let is_cut = transcript.is_cut;
    let folder = window.editor.workspace_folders().await?.into_iter().next().unwrap_or_default();
    let session = transcript.into_session(&folder.to_string_lossy());
    sessions::save(&session)?;
    if is_cut {
        window.show(ToastType::Warning, "Knox: transcript was long; imported the last 2000 messages.".into()).await?;
    }
    focus_session(window, vec![json!(session.session_id)]).await
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A link to the transcript in the active editor, or to one the user picks.
pub(super) async fn copy_share_link(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    let is_transcript = |uri: &str| uri.starts_with("file:") && TRANSCRIPTS.contains(&uri::extension(uri).to_lowercase().as_str());
    let active = window.editor.active_file().await?.map(|file| file.path).filter(|file| is_transcript(file));
    let file = match active {
        Some(active) => Some(uri::to_path(&active)),
        None => window.editor.open_dialog(transcripts("Copy share link")).await?,
    };
    let Some(file) = file else { return NONE };
    window.editor.copy_text(&links::share(&file)).await?;
    window.tell(format!("Knox: copied shareable link for {}", name_of(&file))).await
}

pub(super) async fn show_completion_stats(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.tell(window.completions.stats()).await
}
