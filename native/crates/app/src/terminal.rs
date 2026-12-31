//! The integrated terminal's model: one `TerminalInstance` per terminal (terminalInstance.ts), its shell in a
//! PTY (terminalProcess.ts over node-pty) and its screen in libghostty-vt standing in for xterm.js.

pub mod accessible_buffer;
pub mod auto_replies;
pub mod colors;
pub mod completion_item;
pub mod completion_model;
pub mod completion_service;
pub mod keys;
pub mod kitty_keyboard;
pub mod label;
pub mod link_parsing;
pub mod mouse;
pub mod profiles;
pub mod prompt_input;
pub mod quick_fix;
pub mod environment_collection;
pub mod fixed_dims;
pub mod flow_control;
pub mod history;
pub mod sticky_scroll;
pub mod marks;
pub mod injection;
pub mod pty;
pub mod osc99;
pub mod search;
pub mod serialize;
pub mod serialize_html;
pub mod shell_integration;
pub mod skip_shell;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use ghostty_vt::{Column, Config, DefaultColors, Line, Point, Rgb, Scroll, SelectionType, Side, Term, TermMode};
use serde_json::json;

use self::flow_control::{FlowControl, Input};
use self::pty::{Pty, PtyEvent};
use self::shell_integration::{BufferPoint, ShellEvent, ShellIntegration};

/// What a terminal launches (terminal.ts `IShellLaunchConfig`, resolved).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShellLaunchConfig {
    /// The terminal's static name; the process name shows when it is `None`.
    pub name: Option<String>,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    /// The extension host's id of a terminal it created (`extHostTerminalId`).
    pub ext_host_terminal_id: Option<String>,
    pub hide_from_user: bool,
    /// `customPtyImplementation`: the process is an extension's `Pseudoterminal`, no PTY is spawned.
    pub extension_pty: bool,
    /// `isFeatureTerminal` (tasks): shell integration is not injected and `executeCommand` is not offered.
    pub is_feature_terminal: bool,
    /// `shellIntegrationNonce`.
    pub nonce: String,
}

pub struct TerminalInstance {
    /// `instanceId`, unique in the window, counting from 1.
    pub id: u32,
    pub launch: ShellLaunchConfig,
    pub term: Term,
    pty: Option<Pty>,
    pub pid: Option<i32>,
    /// When the instance was created; the resize overlay waits a second after it.
    pub started: Instant,
    /// The name the user gave with Rename (`TitleEventSource.Api` from the rename command).
    pub user_title: Option<String>,
    /// terminalInstance.ts `_icon`: the icon Change Icon picked, over the launch config's.
    pub user_icon: Option<String>,
    /// `${process}`: the foreground process of the PTY.
    pub process_title: String,
    /// `${sequence}`: the title the process set with OSC 0 or 2.
    pub sequence_title: Option<String>,
    /// `${cwd}` of the shell.
    pub cwd: Option<String>,
    /// `exitCode` once the process exited; `Some(None)` when a signal ended it.
    pub exit_code: Option<Option<i32>>,
    /// `waitOnExit` after the process: input is off and any key closes the terminal.
    pub waiting_on_exit: bool,
    pub spawn_error: Option<String>,
    /// The cell size in pixels, for `CSI 14 t`.
    pub cell_size: (f32, f32),
    /// The grid's top below its pane's, where the last layout put it.
    pub grid_top: f32,
    /// terminalInstance.ts `_fixedCols` from Toggle Size to Content Width: the columns over the pane's.
    pub fixed_cols: Option<u16>,
    /// The horizontal scroll of a fixed width terminal, in pixels.
    pub scroll_x: f32,
    /// An immediate scroll takes over from an animated wheel even at the same viewport row.
    pub scroll_revision: u64,
    /// Text the process asked to put on the clipboard (OSC 52).
    pub clipboard_requests: Vec<String>,
    /// OSC 99 notification sequences, the data after `99;`, for the workbench's handler.
    pub osc99_sequences: Vec<String>,
    pub osc99: osc99::Osc99,
    /// The selection parameter (`c`, `p`, ...) of each OSC 52 `?` query, answered with the clipboard's text.
    pub clipboard_loads: Vec<String>,
    /// The bell rang since it was last read.
    pub bell: bool,
    /// `terminal.integrated.autoReplies` as last read, and its responders.
    auto_reply_setting: serde_json::Value,
    auto_responders: Vec<auto_replies::AutoResponder>,
    launched: Instant,
    /// `ProcessState.KilledByUser`: the kill command ended the process.
    pub killed_by_user: bool,
    pub shell_integration: ShellIntegration,
    /// The bytes of a UTF-8 character the last chunk cut off.
    utf8_tail: Vec<u8>,
    /// Where the input of an extension pty goes (`$acceptProcessInput`); set for `launch.extension_pty`.
    pub process_input: Option<Box<dyn FnMut(&str)>>,
    /// `onDidInputData`: typed, pasted or sent text reached the process.
    pub on_input: Option<Box<dyn FnMut()>>,
    /// xtermTerminal.ts `lastInputEvent`: the last data typed, pasted or reported into the terminal.
    last_input_event: Option<String>,
    /// terminalProcess.ts `shellType`, from the foreground process name.
    pub shell_type: Option<&'static str>,
    /// Record Terminal Session: the events since recording started, and when the last one came.
    pub recording: Option<Recording>,
    /// commandDetectionCapability.ts `promptInputModel`, fed by the B, C, D and P sequences.
    pub prompt_input: prompt_input::PromptInputModel,
    /// commandDetectionCapability.ts `commands`: the finished commands of this session, oldest first.
    pub commands: Vec<FinishedCommand>,
    /// cwdDetectionCapability.ts `cwds`: each cwd once, the last one entered last.
    pub cwds: Vec<String>,
    /// The marks and output of the command being entered or run.
    current: FinishedCommand,
    /// markNavigationAddon.ts `_currentMarker` and its temporary decoration.
    current_mark: marks::CurrentMark,
    pub navigation_highlight: Option<marks::NavigationHighlight>,
    /// terminalStatusList.ts `statuses`, by id in the order added.
    pub statuses: Vec<TerminalStatus>,
    /// xterm `isCursorInitialized`: set by a focus, a key or a screen switch; the cursor draws only after it.
    pub cursor_initialized: bool,
    /// xterm.js `CompositionHelper`: the text an input method is composing, shown at the cursor and not yet sent.
    #[cfg(target_os = "macos")]
    pub preedit: Option<String>,
    /// A handler from an earlier visit must not commit into this pane after a switch back.
    #[cfg(target_os = "macos")]
    pub ime_generation: u64,
}

/// The pump owns the receiving end for exactly one launch. Dropping its future also
/// cancels a paused reader, even if the terminal itself is still alive.
pub struct PtyReceiver {
    pub events: UnboundedReceiver<PtyEvent>,
    pub flow: Arc<FlowControl>,
}

impl Drop for PtyReceiver {
    fn drop(&mut self) {
        self.flow.close();
    }
}

/// `ITerminalStatus`; `severity` counts as `Severity` does: 0 ignore, 1 info, 2 warning, 3 error.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalStatus {
    pub id: &'static str,
    pub severity: u8,
    pub icon: Option<&'static str>,
    pub tooltip: Option<std::borrow::Cow<'static, str>>,
}

/// `ITerminalCommand`: lines are absolute buffer lines, as `BufferPoint` counts them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FinishedCommand {
    pub command: String,
    pub cwd: Option<String>,
    pub exit_code: Option<i32>,
    /// Milliseconds since the Unix epoch when it finished.
    pub timestamp: u64,
    pub output: String,
    /// The A (prompt start), B (command start), C (executed) and D (finished) lines.
    pub prompt_line: Option<i64>,
    pub command_line: Option<i64>,
    pub executed_line: Option<i64>,
    pub end_line: Option<i64>,
    /// The cursor column at C (`executedX`).
    pub executed_column: Option<usize>,
    /// Milliseconds since the Unix epoch at C (`commandExecutedTimestamp`).
    pub executed_timestamp: Option<u64>,
    /// Milliseconds from C to D, 0 without a C (`commandDuration || 0`).
    pub duration: u64,
    /// The command line came with the session's nonce (`isTrusted`).
    pub is_trusted: bool,
}

/// What one chunk of process output did: its text (`onData`) and the shell integration events in stream order.
pub struct Processed {
    pub text: String,
    pub shell_events: Vec<ShellEvent>,
    /// The prompt input changed (`onDidChangeInput`).
    pub input_changed: bool,
    /// A DEC 2026 synchronized output hold ended during this chunk.
    pub render_hold_released: bool,
}

/// terminalProcessManager.ts `ErrorLaunchThresholdDuration`: an exit this soon after launch is a failed launch.
const ERROR_LAUNCH_THRESHOLD: Duration = Duration::from_millis(500);

impl TerminalInstance {
    pub fn new(id: u32, launch: ShellLaunchConfig, cols: u16, rows: u16, config: Config) -> (Self, Option<PtyReceiver>) {
        let term = Term::new(cols, rows, config);
        // terminalInstance.ts `_updateTitleProperties`: on Windows `path.win32.parse(title).name`, without `.exe`.
        let name = if cfg!(windows) { launch.executable.file_stem() } else { launch.executable.file_name() };
        let process_title = name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let nonce = launch.nonce.clone();
        let mut instance = TerminalInstance {
            id,
            launch,
            term,
            pty: None,
            pid: None,
            user_title: None,
            user_icon: None,
            process_title,
            sequence_title: None,
            cwd: None,
            exit_code: None,
            waiting_on_exit: false,
            spawn_error: None,
            cell_size: (0., 0.),
            grid_top: 0.,
            fixed_cols: None,
            scroll_x: 0.,
            scroll_revision: 0,
            clipboard_requests: Vec::new(),
            osc99_sequences: Vec::new(),
            osc99: osc99::Osc99::default(),
            recording: None,
            clipboard_loads: Vec::new(),
            bell: false,
            auto_reply_setting: serde_json::Value::Null,
            auto_responders: Vec::new(),
            launched: Instant::now(),
            killed_by_user: false,
            shell_integration: ShellIntegration::new(nonce),
            utf8_tail: Vec::new(),
            process_input: None,
            started: Instant::now(),
            on_input: None,
            last_input_event: None,
            shell_type: None,
            prompt_input: prompt_input::PromptInputModel::default(),
            commands: Vec::new(),
            cwds: Vec::new(),
            current: FinishedCommand::default(),
            current_mark: marks::CurrentMark::Bottom,
            navigation_highlight: None,
            statuses: Vec::new(),
            cursor_initialized: false,
            #[cfg(target_os = "macos")]
            preedit: None,
            #[cfg(target_os = "macos")]
            ime_generation: 0,
        };
        let receiver = instance.spawn(cols, rows, false);
        (instance, receiver)
    }

    /// The launch's process in a PTY; an extension pty has none.
    fn spawn(&mut self, cols: u16, rows: u16, conpty_inherit_cursor: bool) -> Option<PtyReceiver> {
        self.pty = None;
        if self.launch.extension_pty {
            return None;
        }
        let (sender, receiver) = unbounded();
        let flow_control = FlowControl::new();
        let launch = &self.launch;
        let batch_file = if cfg!(windows) { profiles::batch_file_launch(&launch.executable, &launch.args, &launch.env) } else { None };
        let (executable, args) = batch_file.as_ref().map_or((&launch.executable, &launch.args), |(cmd, args)| (cmd, args));
        match Pty::spawn(executable, args, &launch.cwd, &launch.env, cols, rows, conpty_inherit_cursor, sender, flow_control.clone()) {
            Ok(pty) => {
                self.pid = Some(pty.pid);
                self.pty = Some(pty);
                self.shell_type = shell_type(&self.process_title);
                Some(PtyReceiver { events: receiver, flow: flow_control })
            }
            Err(error) => {
                flow_control.close();
                // terminalProcess.ts `_validateCwd` and `_validateExecutable` messages before the spawn fails.
                let message = crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalInstance#launchFailed.errorMessage", "The terminal process failed to launch: {0}.", &[&format!("A native exception occurred during launch ({error})")]);
                self.spawn_error = Some(message);
                None
            }
        }
    }

    pub fn preedit(&self) -> Option<&str> {
        #[cfg(target_os = "macos")]
        return self.preedit.as_deref();
        #[cfg(not(target_os = "macos"))]
        None
    }

    pub fn reset_ime(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.preedit = None;
            self.ime_generation = self.ime_generation.wrapping_add(1);
        }
    }

    /// terminalInstance.ts `reuseTerminal`: the next process starts on a new line after `initial_text`, with input on
    /// again; the tab keeps its title and icon (`_staticTitle`, `_icon`) and shell integration its nonce.
    pub fn reuse(&mut self, launch: ShellLaunchConfig, initial_text: &str, colors: &colors::TerminalColors) -> Option<PtyReceiver> {
        self.term.release_render_hold();
        self.process(b"\n\x1b[G", colors);
        self.process(initial_text.as_bytes(), colors);
        self.reset_ime();
        self.osc99_sequences.clear();
        self.osc99 = Default::default();
        self.waiting_on_exit = false;
        self.exit_code = None;
        self.spawn_error = None;
        self.pid = None;
        self.killed_by_user = false;
        self.launched = Instant::now();
        let previous = std::mem::take(&mut self.launch);
        self.launch = ShellLaunchConfig { name: previous.name, icon: previous.icon, color: previous.color, nonce: previous.nonce, ..launch };
        // terminalInstance.ts sets `initialText` on a reused terminal so terminalProcess.ts passes `conptyInheritCursor`.
        self.spawn(self.term.columns() as u16, self.term.screen_lines() as u16, true)
    }

    /// terminalEnvironment.ts `preparePathForShell` off Windows: the path as this terminal's shell reads it back.
    pub fn prepare_path_for_shell(&self, path: &str) -> String {
        let path: String = path.chars().filter(|char| !matches!(*char as u32, 0x00..=0x1F | 0x7F..=0x9F)).collect();
        let executable = &self.launch.executable;
        if executable.as_os_str().is_empty() {
            return path;
        }
        let basename = executable.file_name().map(|name| name.to_string_lossy().trim_end_matches(".exe").to_owned()).unwrap_or_default();
        let title = self.title();
        let is_power_shell = ["pwsh", "powershell"].iter().any(|name| basename == *name || title == *name);
        if is_power_shell && (path.contains(' ') || path.contains('\'')) {
            return format!("& '{}'", path.replace('\'', "''"));
        }
        if is_power_shell && path.contains(['(', ')']) {
            return format!("& '{path}'");
        }
        escape_non_windows_path(&path, self.shell_type)
    }

    /// `_getIcon`: the picked icon, else the launch config's, else `terminal`.
    pub fn icon(&self) -> &str {
        self.user_icon.as_deref().or(self.launch.icon.as_deref()).unwrap_or("terminal")
    }

    /// The tab title, terminal.integrated.tabs.title `${process}` unless a name was given.
    pub fn title(&self) -> String {
        if let Some(title) = &self.user_title {
            return title.clone();
        }
        if let Some(name) = &self.launch.name {
            return name.clone();
        }
        self.process_title.clone()
    }

    /// Feeds the process's output to the parser and acts on what it raised; shell integration sequences are
    /// handled where they occur in the stream, so the command output between them is known.
    pub fn process(&mut self, bytes: &[u8], colors: &colors::TerminalColors) -> Processed {
        let text = self.decode(bytes);
        if self.recording.is_some() {
            self.record(json!({ "type": "output", "data": text }));
        }
        let mut shell_events = Vec::new();
        let mut fed = 0;
        let mut input_changed = false;
        let mut render_hold_released = false;
        for sequence in self.shell_integration.scan(&text) {
            if self.shell_integration.executing() && sequence.start > fed {
                self.push_shell_event(&mut shell_events, ShellEvent::ExecutionData(text[fed..sequence.start].to_owned()));
            }
            render_hold_released |= self.feed(&text[fed..sequence.end], colors);
            fed = sequence.end;
            if let Some(data) = sequence.payload.strip_prefix("99;") {
                self.osc99_sequences.push(data.to_owned());
            }
            if let Some(data) = sequence.payload.strip_prefix("52;") {
                self.clipboard_sequence(data);
            }
            let cursor = self.buffer_cursor();
            let command_start = self.shell_integration.command_start_point();
            input_changed |= self.prompt_sequence(&sequence.payload, cursor);
            for event in self.shell_integration.handle(&sequence.payload, cursor) {
                let event = match event {
                    ShellEvent::CommandExecuted(command) if command.command_line.is_empty() => match command_start {
                        Some((start, single_line_after_prompt)) => {
                            let line = self.buffer_text(start, cursor);
                            let confidence = if single_line_after_prompt && !line.contains('\n') { shell_integration::CONFIDENCE_MEDIUM } else { shell_integration::CONFIDENCE_LOW };
                            ShellEvent::CommandExecuted(self.shell_integration.set_buffer_command_line(line, confidence))
                        }
                        None => ShellEvent::CommandExecuted(command),
                    },
                    event => event,
                };
                self.push_shell_event(&mut shell_events, event);
            }
        }
        if self.shell_integration.executing() && fed < text.len() {
            self.push_shell_event(&mut shell_events, ShellEvent::ExecutionData(text[fed..].to_owned()));
        }
        render_hold_released |= self.feed(&text[fed..], colors);
        input_changed |= self.prompt_input.sync(&self.term);
        if input_changed && self.recording.is_some() {
            self.record(json!({ "type": "promptInputChange", "data": self.prompt_input.get_combined_string(false) }));
        }
        Processed { text, shell_events, input_changed, render_hold_released }
    }

    /// Keeps `commands` and `cwds` as the command and cwd detection capabilities do, then queues the event.
    fn push_shell_event(&mut self, events: &mut Vec<ShellEvent>, event: ShellEvent) {
        match &event {
            ShellEvent::ExecutionData(data) => self.current.output.push_str(data),
            ShellEvent::CommandFinished(command) => {
                let mut finished = std::mem::take(&mut self.current);
                finished.command = command.command_line.clone();
                finished.is_trusted = command.is_trusted;
                finished.cwd = command.cwd.clone();
                finished.exit_code = command.exit_code;
                finished.timestamp = now_ms();
                finished.duration = finished.executed_timestamp.map_or(0, |executed| finished.timestamp.saturating_sub(executed));
                self.commands.push(finished);
            }
            ShellEvent::Cwd(cwd) => {
                self.cwds.retain(|seen| seen != cwd);
                self.cwds.push(cwd.clone());
            }
            ShellEvent::CommandExecuted(command) => self.current.command = command.command_line.clone(),
            ShellEvent::CommandDetectionAdded => {}
        }
        events.push(event);
    }

    /// The prompt input model's side of shellIntegrationAddon.ts: B starts the input, C and D end it, `P;Prompt=`
    /// and `P;ContinuationPrompt=` tell it the prompt. Returns whether the input changed.
    fn prompt_sequence(&mut self, payload: &str, cursor: BufferPoint) -> bool {
        let (ps, pt) = payload.split_once(';').unwrap_or((payload, ""));
        if ps != "633" && ps != "133" {
            return false;
        }
        let mut args = pt.split(';');
        match args.next() {
            Some("A") => {
                self.current = FinishedCommand { prompt_line: Some(cursor.line), ..FinishedCommand::default() };
                false
            }
            Some("B") => {
                self.current.command_line = Some(cursor.line);
                self.prompt_input.command_start(&self.term, cursor)
            }
            Some("C") => {
                self.current.executed_line = Some(cursor.line);
                self.current.executed_column = Some(cursor.column);
                self.current.executed_timestamp.get_or_insert_with(now_ms);
                self.prompt_input.command_executed();
                true
            }
            Some("D") => {
                self.current.end_line = Some(cursor.line);
                self.prompt_input.command_finished();
                true
            }
            Some("P") if ps == "633" => {
                let value = shell_integration::deserialize_message(args.next().unwrap_or_default());
                match value.split_once('=') {
                    // `_updatePromptTerminator`: the prompt's last line without SGR sequences.
                    Some(("Prompt", prompt)) => {
                        let prompt = strip_sgr(prompt);
                        let last_line = prompt.rsplit('\n').next().unwrap_or_default();
                        self.prompt_input.set_last_prompt_line(&self.term, last_line)
                    }
                    Some(("ContinuationPrompt", prompt)) => self.prompt_input.set_continuation_prompt(&self.term, &strip_prompt_escapes(prompt)),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The OSC 4, 10, 11 and 12 queries answer with the theme's colors and `CSI 14 t` with the cell size, so both
    /// are set before the text is parsed. Returns whether a DEC 2026 render hold ended while parsing.
    fn feed(&mut self, text: &str, colors: &colors::TerminalColors) -> bool {
        let rgb = |color: gpui::Rgba| {
            let byte = |channel: f32| (channel * 255.).round() as u8;
            Rgb { r: byte(color.r), g: byte(color.g), b: byte(color.b) }
        };
        self.term.set_default_colors(DefaultColors { palette: colors.palette.map(rgb), foreground: rgb(colors.foreground), background: rgb(colors.background), cursor: rgb(colors.cursor) });
        self.term.set_cell_size(self.cell_size.0 as u32, self.cell_size.1 as u32);
        self.term.advance(text.as_bytes());
        let effects = self.term.take_effects();
        if !effects.pty_write.is_empty() {
            self.write_to_pty(effects.pty_write, Input::Reply);
        }
        if let Some(title) = effects.title {
            self.sequence_title = Some(title).filter(|title| !title.is_empty());
        }
        self.bell |= effects.bell;
        effects.render_hold_released
    }

    /// ClipboardAddon's `_setOrReportClipboard`: `?` queries the clipboard, anything else is base64 text for it.
    fn clipboard_sequence(&mut self, data: &str) {
        let mut args = data.split(';');
        let (Some(selection), Some(payload)) = (args.next(), args.next()) else { return };
        if payload == "?" {
            // xterm.js's parser drops C0 controls inside OSC; a CR echoed back in the reply would run a command.
            self.clipboard_loads.push(selection.chars().filter(|char| !char.is_control()).collect());
            return;
        }
        // `decodeText` failing leaves the text empty.
        let decoded = base64::engine::general_purpose::STANDARD.decode(payload).ok().and_then(|bytes| String::from_utf8(bytes).ok());
        self.clipboard_requests.push(decoded.unwrap_or_default());
    }

    /// The chunk as text; a character cut at its end waits for the next chunk (the PTY reads in 64 KiB pieces).
    fn decode(&mut self, bytes: &[u8]) -> String {
        if self.utf8_tail.is_empty() && let Ok(text) = std::str::from_utf8(bytes) {
            return text.to_owned();
        }
        let mut data = std::mem::take(&mut self.utf8_tail);
        data.extend_from_slice(bytes);
        let complete = match std::str::from_utf8(&data) {
            Ok(_) => data.len(),
            // An incomplete sequence at the end (`error_len` is `None`) is kept; invalid bytes become U+FFFD.
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => data.len(),
        };
        self.utf8_tail = data.split_off(complete);
        String::from_utf8_lossy(&data).into_owned()
    }

    fn buffer_cursor(&self) -> BufferPoint {
        let cursor = self.term.cursor().point;
        BufferPoint { line: self.term.history_size() as i64 + cursor.line.0 as i64, column: cursor.column.0 }
    }

    /// `extractCommandLine`: the text from the command start to `end`, wrapped lines joined, trailing blanks gone.
    fn buffer_text(&self, start: BufferPoint, end: BufferPoint) -> String {
        let history = self.term.history_size() as i64;
        let to_point = |point: BufferPoint| Point::new(Line((point.line - history).max(-history) as i32), Column(point.column.min(self.term.columns() - 1)));
        let (start, end) = (to_point(start), to_point(end));
        if end <= start {
            return String::new();
        }
        let mut text = self.term.bounds_to_string(start, Point::new(end.line, Column(end.column.0.saturating_sub(1))));
        text.truncate(text.trim_end().len());
        text
    }

    /// Reads the foreground process and the cwd the shell is in, for `${process}` and `${cwd}`. Returns whether
    /// either changed.
    pub fn refresh_process(&mut self) -> bool {
        let Some(pty) = &self.pty else { return false };
        let (process, cwd) = (pty.foreground_process(), pty.cwd());
        let process = process.as_deref();
        // node-pty unixTerminal.ts `process` falls back to the launch file if /proc has no name.
        #[cfg(target_os = "linux")]
        let process = process.or_else(|| self.launch.executable.to_str());
        let title = process.map(process_name);
        let changed = title.is_some_and(|title| title != self.process_title) || cwd != self.cwd;
        if let (Some(process), Some(title)) = (process, title) {
            self.shell_type = shell_type(process);
            self.prompt_input.set_is_fish(self.shell_type == Some("fish"));
            self.process_title = title.to_owned();
        }
        self.cwd = cwd;
        changed
    }

    pub fn has_child_processes(&self) -> bool {
        self.pty.as_ref().is_some_and(Pty::has_child_processes)
    }

    pub fn exited(&mut self, code: Option<i32>) {
        self.reset_ime();
        self.exit_code = Some(code);
        self.pty = None;
    }

    /// `TerminalAutoResponder`: the process output answered by the replies of `setting`; a changed setting
    /// starts new responders.
    pub fn answer_auto_replies(&mut self, setting: &serde_json::Value, data: &str) {
        if self.auto_reply_setting != *setting {
            self.auto_responders = auto_replies::responders(setting);
            self.auto_reply_setting = setting.clone();
        }
        let now = Instant::now();
        let replies: Vec<String> = self.auto_responders.iter_mut().filter_map(|responder| responder.feed(data, now)).collect();
        for reply in replies {
            self.write_to_pty(reply.into_bytes(), Input::Reply);
        }
    }

    /// `sendText` and typed input: the terminal follows the input (xterm.js `scrollOnUserInput`).
    pub fn input(&mut self, data: &str) {
        self.cursor_initialized = true;
        self.current_mark = marks::CurrentMark::Bottom;
        if self.recording.is_some() {
            self.record(json!({ "type": "input", "data": data }));
        }
        self.last_input_event = Some(data.to_owned());
        self.write_to_pty(data.as_bytes().to_vec(), Input::User);
        self.follow_input(data);
    }

    /// `record` of Record Terminal Session: the event goes to the recording, if one runs.
    pub fn record(&mut self, event: serde_json::Value) {
        if let Some(recording) = &mut self.recording {
            recording.events.push(event);
            recording.last_event = Instant::now();
        }
    }

    fn follow_input(&mut self, data: &str) {
        self.scroll(Scroll::Bottom);
        self.term.clear_selection();
        self.prompt_input.user_input(data);
        if let Some(on_input) = &mut self.on_input {
            on_input();
        }
    }

    /// terminalInstance.ts `sendText`: line breaks become carriage returns and an executed line ends with one.
    pub fn send_text(&mut self, text: &str, should_execute: bool) {
        let mut text = text.replace("\r\n", "\r").replace('\n', "\r");
        if should_execute && !text.ends_with('\r') {
            text.push('\r');
        }
        self.write_to_pty(text.as_bytes().to_vec(), Input::User);
        self.sent_text(&text);
    }

    /// terminal.notification.contribution.ts writeToProcess uses sendText(data, false).
    /// OSC 99 responses are already single-line and must share the parser's reply budget.
    pub fn answer_notification(&mut self, text: &str) {
        if self.write_to_pty(text.as_bytes().to_vec(), Input::Reply) {
            self.sent_text(text);
        }
    }

    fn sent_text(&mut self, text: &str) {
        if self.recording.is_some() {
            self.record(json!({ "type": "sendText", "data": text }));
        }
        self.follow_input(text);
    }

    /// xterm.js `paste`: line breaks become carriage returns, wrapped in bracketed paste mode markers when the
    /// process asked for them, unless `ignoreBracketedPasteMode` (Clipboard.ts `paste`: `bracketedPasteMode &&
    /// ignoreBracketedPasteMode !== true`).
    pub fn paste(&mut self, text: &str, ignore_bracketed_paste_mode: bool) {
        let data = paste_data(text, self.term.mode().contains(TermMode::BRACKETED_PASTE) && !ignore_bracketed_paste_mode);
        self.input(&data);
    }

    /// Answers the OSC 52 queries with the clipboard's text.
    pub fn answer_clipboard_loads(&mut self, text: &str) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(text);
        for selection in std::mem::take(&mut self.clipboard_loads) {
            self.write_to_pty(format!("\x1b]52;{selection};{encoded}\x07").into_bytes(), Input::Reply);
        }
    }

    fn write_to_pty(&mut self, data: Vec<u8>, source: Input) -> bool {
        if let Some(pty) = &self.pty {
            pty.flow.write(data, source)
        } else if let Some(process_input) = &mut self.process_input {
            process_input(&String::from_utf8_lossy(&data));
            true
        } else {
            false
        }
    }

    /// Returns whether the size changed.
    pub fn resize(&mut self, cols: u16, rows: u16) -> bool {
        if self.term.columns() == cols as usize && self.term.screen_lines() == rows as usize {
            return false;
        }
        self.term.resize(cols, rows);
        if let Some(pty) = &self.pty {
            pty.resize(cols, rows);
        }
        self.record(json!({ "type": "resize", "cols": cols, "rows": rows }));
        true
    }

    /// `sendSignal`: node-pty `kill(signal)` on the shell process.
    pub fn send_signal(&self, signal: i32) {
        if let Some(pty) = &self.pty {
            pty.kill(signal);
        }
    }

    /// `kill`: SIGHUP to the shell (node-pty `kill()`).
    pub fn kill(&mut self) {
        self.killed_by_user = true;
        self.pty = None;
    }

    /// Reuse and reload can give the same numeric id to a new shell while old events are queued.
    pub fn owns_pty(&self, flow: &FlowControl) -> bool {
        self.pty.as_ref().is_some_and(|pty| std::ptr::eq(pty.flow.as_ref(), flow))
    }

    /// terminalInstance.ts `parseExitResult`: the message of a non-zero exit, worded for a failed launch when the
    /// process ended within `ErrorLaunchThresholdDuration`.
    pub fn exit_message(&self, code: i32) -> Option<String> {
        if code == 0 {
            return None;
        }
        // An extension pty has no executable: the message names no command line.
        if self.launch.extension_pty {
            return Some(match self.failed_during_launch() {
                true => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalInstance#launchFailed.exitCodeOnly", "The terminal process failed to launch (exit code: {0}).", &[&code.to_string()]),
                false => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalInstance#terminated.exitCodeOnly", "The terminal process terminated with exit code: {0}.", &[&code.to_string()]),
            });
        }
        let mut command_line = self.launch.executable.to_string_lossy().into_owned();
        // `args.map(a => ` '${a}'`).join()`: Array.join's default separator is a comma.
        command_line += &self.launch.args.iter().map(|arg| format!(" '{arg}'")).collect::<Vec<_>>().join(",");
        Some(match self.failed_during_launch() {
            true => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalInstance#launchFailed.exitCodeAndCommandLine", "The terminal process \"{0}\" failed to launch (exit code: {1}).", &[&command_line, &code.to_string()]),
            false => crate::nls::localize_args("vs/workbench/contrib/terminal/browser/terminalInstance#terminated.exitCodeAndCommandLine", "The terminal process \"{0}\" terminated with exit code: {1}.", &[&command_line, &code.to_string()]),
        })
    }

    /// terminalInstance.ts `_onProcessExit`: a non-zero exit notifies when the launch failed, or with
    /// `terminal.integrated.showExitAlert` unless Ctrl+D was the last input.
    pub fn shows_exit_alert(&self, show_exit_alert: bool) -> bool {
        self.failed_during_launch() || (show_exit_alert && self.last_input_event.as_deref() != Some("\x04"))
    }

    /// `ProcessState.KilledDuringLaunch`.
    pub fn failed_during_launch(&self) -> bool {
        !self.killed_by_user && self.launched.elapsed() < ERROR_LAUNCH_THRESHOLD
    }

    /// xterm.js `clear`: the cursor's line becomes the buffer's first and the scrollback goes.
    pub fn clear(&mut self) {
        self.term.release_render_hold();
        let cursor = self.term.cursor().point;
        self.scroll(Scroll::Bottom);
        // SU (no scrollback in a full scroll region), ED 3 and CUP, as xterm.js `clear` moves the lines.
        let lines = cursor.line.0;
        let sequences = format!("{}\x1b[3J\x1b[1;{}H", if lines > 0 { format!("\x1b[{lines}S") } else { String::new() }, cursor.column.0 + 1);
        self.term.advance(sequences.as_bytes());
        self.term.clear_selection();
    }

    /// The settings xterm.js reads live (`scrollback`, `wordSeparators`, `cursorStyle`, `vtExtensions`) changed.
    pub fn configure(&mut self, config: Config) {
        self.term.set_options(config);
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        self.scroll_revision = self.scroll_revision.wrapping_add(1);
        self.term.scroll_display(scroll);
    }

    /// Starts a selection at a cell of the viewport (line 0 is the viewport's first line).
    pub fn start_selection(&mut self, kind: SelectionType, line: i32, column: usize, side: Side) {
        let point = self.viewport_point(line, column);
        self.term.start_selection(kind, point, side);
    }

    pub fn extend_selection(&mut self, line: i32, column: usize, side: Side) {
        let point = self.viewport_point(line, column);
        self.term.update_selection(point, side);
    }

    pub fn select_all(&mut self) {
        let top = Point::new(Line(-(self.term.history_size() as i32)), Column(0));
        let bottom = Point::new(Line(self.term.screen_lines() as i32 - 1), Column(self.term.columns() - 1));
        self.term.start_selection(SelectionType::Simple, top, Side::Left);
        self.term.update_selection(bottom, Side::Right);
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|text| !text.is_empty())
    }

    /// `serializeAsHTML({ onlySelection: true })`.
    pub fn selection_html(&self, colors: &colors::TerminalColors, font_family: &str, font_size: f32) -> Option<String> {
        let range = self.term.selection_range()?;
        let history = self.term.history_size() as i64;
        let start = (range.start.line.0 as i64 + history, range.start.column.0);
        let end = (range.end.line.0 as i64 + history, range.end.column.0 + 1);
        Some(self.serialize_html(start, end, &colors.palette, font_family, font_size))
    }

    fn viewport_point(&self, line: i32, column: usize) -> Point {
        let offset = self.term.display_offset() as i32;
        let last_line = self.term.screen_lines() as i32 - 1;
        Point::new(Line(line.clamp(0, last_line) - offset), Column(column.min(self.term.columns() - 1)))
    }

    /// Writes `text` as if the shell printed it, for messages the terminal shows itself.
    /// `TerminalStatusList.add`: a status replaces the one with its id, going last.
    pub fn add_status(&mut self, status: TerminalStatus) {
        if self.statuses.contains(&status) {
            return;
        }
        self.statuses.retain(|existing| existing.id != status.id);
        self.statuses.push(status);
    }

    pub fn remove_status(&mut self, id: &str) {
        self.statuses.retain(|status| status.id != id);
    }

    /// `TerminalStatusList.primary`: the most severe status, a later one winning ties unless only the earlier has
    /// an icon.
    pub fn primary_status(&self) -> Option<&TerminalStatus> {
        let mut result: Option<&TerminalStatus> = None;
        for status in &self.statuses {
            if result.is_none_or(|current| status.severity >= current.severity && (status.icon.is_some() || current.icon.is_none())) {
                result = Some(status);
            }
        }
        result
    }

    pub fn write_message(&mut self, text: &str, colors: &colors::TerminalColors) {
        self.process(text.replace('\n', "\r\n").as_bytes(), colors);
    }
}

/// terminalStrings.ts `formatMessageForTerminal` with `excludeLeadingNewLine`: the inverted ` * ` mark, the message.
pub fn format_message_for_terminal(message: &str) -> String {
    format!("\x1b[0m\x1b[7m * \x1b[0m {message} \x1b[0m\n\r")
}

/// terminalStrings.ts `formatMessageForTerminal` with `loudFormatting`: a new line, the mark, the message on blue.
pub fn format_loud_message_for_terminal(message: &str) -> String {
    format!("\r\n\x1b[0m\x1b[7m * \x1b[0;104m {message} \x1b[0m\n\r")
}

/// terminalTaskSystem.ts `initialText` of a shell or process task: `taskShellIntegrationStartSequence`, the echoed
/// message, `getTaskShellIntegrationOutputSequence` (E with `command_line`, `<serialized>;<nonce>`, then C), and
/// `writeln`'s new line; without the echo it is written as is.
pub fn task_initial_text(cwd: &std::path::Path, message: Option<&str>, command_line: Option<&str>) -> String {
    let mut text = format!("\x1b]633;P;HasRichCommandDetection=True\x07\x1b]633;A\x07\x1b]633;P;Task=True\x07\x1b]633;P;Cwd={}\x07\x1b]633;B\x07", shell_integration::serialize_message(&cwd.to_string_lossy()));
    if let Some(message) = message {
        text.push_str(&format_message_for_terminal(message));
    }
    if let Some(command_line) = command_line {
        text.push_str(&format!("\x1b]633;E;{command_line}\x07"));
    }
    text.push_str("\x1b]633;C\x07");
    if message.is_some() {
        text.push_str("\r\n");
    }
    text
}

/// terminalProcess.ts `posixShellTypeMap` and `generalShellTypeMap` (AI agent CLIs left out) over the process name.
/// platform terminalEnvironment.ts `escapeNonWindowsPath`: the characters a shell would expand are dropped, then the
/// path is quoted the way the shell type closes and reopens its quotes.
pub fn escape_non_windows_path(path: &str, shell_type: Option<&str>) -> String {
    let path: String = path.replace('\\', "\\\\").chars().filter(|char| !"`$|&>~#!^*;<".contains(*char)).collect();
    let (single, double) = (path.contains('\''), path.contains('"'));
    match shell_type {
        Some("fish") if single && double => format!("\"{}\"", path.replace('"', "\\\"")),
        Some("fish") if single => format!("'{}'", path.replace('\'', "\\'")),
        Some("pwsh") if single && double => format!("\"{}\"", path.replace('"', "`\"")),
        Some("pwsh") if single => format!("'{}'", path.replace('\'', "''")),
        _ if single && double => format!("$'{}'", path.replace('\'', "\\'")),
        _ if single => format!("'{}'", path.replace('\'', "'\\''")),
        _ => format!("'{path}'"),
    }
}

/// terminalInstance.ts `_updateTitleProperties`, `TitleEventSource.Process`: the file name of a path, as Linux gives the
/// process's first argument, else the first word. Windows cut it already (`conpty::process_name`).
fn process_name(process: &str) -> &str {
    match process {
        _ if cfg!(windows) => process,
        path if path.starts_with('/') => path.trim_end_matches('/').rsplit('/').next().unwrap_or_default(),
        command => command.split(' ').next().unwrap_or_default(),
    }
}

pub fn shell_type(process: &str) -> Option<&'static str> {
    // `_updateTitle` drops a leading `-` of a login shell and the path.
    let name = process.trim_start_matches('-').rsplit('/').next().unwrap_or_default();
    let types = [
        ("bash", "bash"), ("csh", "csh"), ("fish", "fish"), ("ksh", "ksh"), ("sh", "sh"), ("zsh", "zsh"), ("pwsh", "pwsh"), ("powershell", "pwsh"),
        ("python", "python"), ("julia", "julia"), ("nu", "nu"), ("node", "node"), ("xonsh", "xonsh"),
    ];
    types.iter().find(|(process, _)| *process == name).map(|(_, kind)| *kind)
}

/// Record Terminal Session's events (`type` resize, command, output, sendText, input, promptInputChange).
pub struct Recording {
    pub events: Vec<serde_json::Value>,
    pub last_event: Instant,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// shellIntegrationAddon.ts `value.replace(/\x1b\[[0-9;]*m/g, '')`.
fn strip_sgr(text: &str) -> String {
    let sgr = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    sgr.replace_all(text, "").into_owned()
}

/// strings.ts `removeAnsiEscapeCodesFromPrompt`: escapes, then bash's `\[...\]` non-printing markers.
fn strip_prompt_escapes(text: &str) -> String {
    let non_printable = regex::Regex::new(r"\\\[.*?\\\]").unwrap();
    non_printable.replace_all(&crate::tasks::problem_collector::strip_ansi(text), "").into_owned()
}

/// terminalClipboard.ts `shouldPasteTerminalText` before its prompt: what to paste without asking, else the number
/// of lines to ask about and the first `PASTE_PREVIEW_LINES` of them.
#[derive(Debug, PartialEq)]
pub enum PasteCheck {
    Paste(String),
    Ask { count: usize, preview: Vec<String> },
}

/// terminalClipboard.ts `shouldPasteTerminalText`: one line pastes; `terminal.integrated.enableMultiLinePasteWarning`
/// `never` pastes; `auto` pastes in bracketed paste mode, and drops a trailing empty line so a copied command does
/// not run; the rest asks. A boolean is the legacy form (`true` is `auto`), anything else is `auto`.
pub fn check_paste(text: &str, bracketed: bool, warning: &serde_json::Value) -> PasteCheck {
    // `text.split(/\r?\n/)`: a CR goes only with the LF after it.
    let mut lines: Vec<&str> = text.split('\n').collect();
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    if lines.len() == 1 {
        return PasteCheck::Paste(text.to_owned());
    }
    let warning = match warning {
        serde_json::Value::String(value) if value == "always" || value == "never" => value.as_str(),
        serde_json::Value::Bool(false) => "never",
        _ => "auto",
    };
    if warning == "never" {
        return PasteCheck::Paste(text.to_owned());
    }
    if warning == "auto" {
        if bracketed {
            return PasteCheck::Paste(text.to_owned());
        }
        if lines.len() == 2 && lines[1].chars().all(crate::fuzzy_scorer::is_js_whitespace) {
            return PasteCheck::Paste(lines[0].to_owned());
        }
    }
    PasteCheck::Ask { count: lines.len(), preview: lines.into_iter().take(PASTE_PREVIEW_LINES).map(str::to_owned).collect() }
}

/// terminalClipboard.ts `text.replace(/\r?\n/g, '')`: the text of a "Paste as one line".
pub fn one_line(text: &str) -> String {
    text.replace("\r\n", "").replace('\n', "")
}

/// terminalClipboard.ts `shouldPasteTerminalText`'s buttons, with their `&&` mnemonics: Paste, Paste as one line,
/// Cancel.
pub fn paste_buttons() -> [std::borrow::Cow<'static, str>; 3] {
    [
        crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/clipboard/browser/terminalClipboard#multiLinePasteButton"), "&&Paste"),
        crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/clipboard/browser/terminalClipboard#multiLinePasteButton.oneLine"), "Paste as &&one line"),
        crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel"),
    ]
}

/// terminalClipboard.ts `displayItemsCount`.
const PASTE_PREVIEW_LINES: usize = 3;
/// terminalClipboard.ts `maxPreviewLineLength`, in UTF-16 code units as `line.length` and `line.slice` count.
const PASTE_PREVIEW_LINE_LENGTH: usize = 30;

/// terminalClipboard.ts `shouldPasteTerminalText`'s prompt: its message for `count` lines and the preview of the
/// first `PASTE_PREVIEW_LINES`, each cut at `PASTE_PREVIEW_LINE_LENGTH`.
pub fn paste_prompt(count: usize, preview: &[String]) -> (String, String) {
    let mut detail = crate::nls::localize_key(Some("vs/workbench/contrib/terminalContrib/clipboard/browser/terminalClipboard#preview"), "Preview:").into_owned();
    for line in preview.iter().take(PASTE_PREVIEW_LINES) {
        detail.push('\n');
        if line.encode_utf16().count() <= PASTE_PREVIEW_LINE_LENGTH {
            detail.push_str(line);
            continue;
        }
        let mut units = 0;
        for c in line.chars() {
            if units + c.len_utf16() > PASTE_PREVIEW_LINE_LENGTH {
                // `slice` keeps the high surrogate of a pair it cuts, which draws as U+FFFD.
                if units < PASTE_PREVIEW_LINE_LENGTH {
                    detail.push('\u{fffd}');
                }
                break;
            }
            units += c.len_utf16();
            detail.push(c);
        }
        detail.push('…');
    }
    if count > PASTE_PREVIEW_LINES {
        detail.push_str("\n…");
    }
    (crate::nls::localize_args("vs/workbench/contrib/terminalContrib/clipboard/browser/terminalClipboard#confirmMoveTrashMessageFilesAndDirectories", "Are you sure you want to paste {0} lines of text into the terminal?", &[&count.to_string()]), detail)
}

fn paste_data(text: &str, bracketed: bool) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed {
        return text;
    }
    // xterm Clipboard.ts: ESC becomes U+241B, so pasted text cannot end the bracket and run as typed input.
    format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "\u{241b}"))
}

/// terminalEnvironment.ts `createTerminalEnvironment` for a local terminal: the window's environment, the
/// `terminal.integrated.env.osx` and profile overrides (a null value unsets), then `addTerminalEnvironmentKeys`.
pub fn create_environment(base: impl Iterator<Item = (String, String)>, overrides: &[HashMap<String, Option<String>>], version: &str, locale: &str, detect_locale: &str) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = base.collect();
    for (from, to) in [("VSCODE_NODE_OPTIONS", "NODE_OPTIONS"), ("VSCODE_NODE_REPL_EXTERNAL_MODULE", "NODE_REPL_EXTERNAL_MODULE")] {
        if let Some(value) = env.remove(from) {
            env.insert(to.into(), value);
        }
    }
    env.retain(|key, _| key == "VSCODE_IPC_HOOK_CLI" || !sanitized_away(key));
    for layer in overrides {
        for (key, value) in layer {
            match value {
                Some(value) => env.insert(key.clone(), value.clone()),
                None => env.remove(key),
            };
        }
    }
    env.insert("TERM_PROGRAM".into(), "vscode".into());
    env.insert("TERM_PROGRAM_VERSION".into(), version.into());
    let set_lang = match detect_locale {
        "on" => true,
        "off" => false,
        _ => env.get("LANG").is_none_or(|lang| !lang.ends_with(".UTF-8") && !lang.ends_with(".utf8") && !lang.contains(".euc")),
    };
    if set_lang {
        env.insert("LANG".into(), lang_variable(locale));
    }
    env.insert("COLORTERM".into(), "truecolor".into());
    // node-pty sets TERM to the terminal name terminalProcess.ts passes.
    env.insert("TERM".into(), "xterm-256color".into());
    env
}

/// processes.ts `sanitizeProcessEnvironment`: the variables Electron, VS Code, Snap and GDK set for themselves.
pub(crate) fn sanitized_away(key: &str) -> bool {
    let kept_vscode = ["PORTABLE", "SHELL_LOGIN", "ENV_REPLACE", "ENV_APPEND", "ENV_PREPEND"];
    let has_rest = |prefix: &str| key.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty());
    if has_rest("ELECTRON_") || has_rest("GDK_PIXBUF_") || key == "SNAP" || key.starts_with("SNAP_") {
        return true;
    }
    key.strip_prefix("VSCODE_").is_some_and(|rest| !rest.is_empty() && !kept_vscode.iter().any(|kept| rest.starts_with(kept)))
}

/// `getLangEnvVariable`: a language gets its most prominent region (`en` becomes `en_US.UTF-8`).
fn lang_variable(locale: &str) -> String {
    let mut parts: Vec<String> = locale.split('-').filter(|part| !part.is_empty()).map(str::to_owned).collect();
    match parts.len() {
        0 => return "en_US.UTF-8".into(),
        1 => {
            let variants = [
                ("af", "ZA"), ("am", "ET"), ("be", "BY"), ("bg", "BG"), ("ca", "ES"), ("cs", "CZ"), ("da", "DK"), ("de", "DE"), ("el", "GR"), ("en", "US"),
                ("es", "ES"), ("et", "EE"), ("eu", "ES"), ("fi", "FI"), ("fr", "FR"), ("he", "IL"), ("hr", "HR"), ("hu", "HU"), ("hy", "AM"), ("is", "IS"),
                ("it", "IT"), ("ja", "JP"), ("kk", "KZ"), ("ko", "KR"), ("lt", "LT"), ("nl", "NL"), ("no", "NO"), ("pl", "PL"), ("pt", "BR"), ("ro", "RO"),
                ("ru", "RU"), ("sk", "SK"), ("sl", "SI"), ("sr", "YU"), ("sv", "SE"), ("tr", "TR"), ("uk", "UA"), ("zh", "CN"),
            ];
            if let Some((_, region)) = variants.iter().find(|(language, _)| *language == parts[0]) {
                parts.push(region.to_string());
            }
        }
        _ => parts[1] = parts[1].to_uppercase(),
    }
    format!("{}.UTF-8", parts.join("_"))
}

#[cfg(test)]
mod tests;
