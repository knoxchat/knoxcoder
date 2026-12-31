// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent asks of the window besides documents: problems with who found them, the commands that the user runs in a
//! terminal, edits of several files, comparisons that close again, and breakpoints with conditions.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use gpui::{Context, Window};
use knox_host::editor::{Breakpoint, Diagnostic, FinishedCommand};
use knox_types::{Location, Position};
use serde_json::{Value, json};

use super::editor::problem;
use crate::debug::{Breakpoint as SourceBreakpoint, BreakpointData};
use crate::host_sync::tab_id;
use crate::markers::ReadOptions;
use crate::terminal::shell_integration::Command;
use crate::uri::Uri;
use crate::workbench::Workbench;

type Listeners<T> = Mutex<Vec<Arc<dyn Fn(T) + Send + Sync>>>;

/// Who hears of the window's problems and commands. The listeners only pass on what they hear.
#[derive(Default)]
pub(super) struct Reports {
    pub problems: Listeners<Vec<String>>,
    pub commands: Listeners<FinishedCommand>,
    /// The terminals in which Knox ran something.
    pub own_terminals: Mutex<HashSet<u32>>,
}

fn tell<T: Clone>(listeners: &Listeners<T>, news: &T) {
    let listeners = listeners.lock().unwrap().clone();
    listeners.iter().for_each(|listener| listener(news.clone()));
}

/// `{ value, target }` or the code itself.
fn code_text(code: &Value) -> Option<String> {
    let code = if code.is_object() { &code["value"] } else { code };
    code.as_str().map(str::to_owned).or_else(|| code.as_i64().map(|code| code.to_string()))
}

fn described(breakpoint: &SourceBreakpoint) -> Breakpoint {
    let base = &breakpoint.base;
    let position = Position { line: breakpoint.line_number().saturating_sub(1), character: breakpoint.column().unwrap_or(1).saturating_sub(1) };
    let uri = Uri::from_json(&breakpoint.uri).map_or_else(|_| breakpoint.uri_string(), |uri| uri.to_string(false));
    Breakpoint {
        location: Some(Location { filepath: uri, position }),
        id: base.id.clone(),
        enabled: base.enabled,
        condition: base.condition.clone(),
        hit_condition: base.hit_condition.clone(),
        log_message: base.log_message.clone(),
    }
}

impl Workbench {
    /// `resource` as the marker service has it.
    pub(super) fn knox_diagnostics(&self, resource: &str) -> Vec<Diagnostic> {
        let markers = self.diagnostics.service.read(ReadOptions { resource: Some(resource), ..Default::default() });
        markers.iter().map(|marker| Diagnostic { problem: problem(marker), source: marker.source.clone(), code: code_text(&marker.code) }).collect()
    }

    pub(super) fn tell_of_problems(&self, resources: &[String]) {
        tell(&self.knox.reports.problems, &resources.to_vec());
    }

    /// `onDidEndTerminalShellExecution`.
    pub(in crate::workbench) fn knox_command_finished(&self, terminal: u32, command: &Command, output: &str) {
        let reports = &self.knox.reports;
        if reports.commands.lock().unwrap().is_empty() || reports.own_terminals.lock().unwrap().contains(&terminal) {
            return;
        }
        let finished = FinishedCommand { command: command.command_line.clone(), output: output.to_owned(), exit_code: command.exit_code };
        tell(&reports.commands, &finished);
    }

    /// Closes the comparisons whose right side is `modified`, in every group. Their documents stay where they are open otherwise.
    pub(super) fn close_comparison(&mut self, modified: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let modified = crate::debug::uri_string(&Uri::parse(modified)?.to_json());
        let mut tabs = Vec::new();
        for group in self.groups_in_grid_order() {
            for editor in self.editors.group_tabs(group).0 {
                let is_wanted = |side: &crate::diff_editor::Side| crate::editor::uri_string(&side.scheme, &side.path) == modified;
                if self.editors.diffs.get(&editor.model_id).is_some_and(|diff| is_wanted(&diff.modified)) {
                    tabs.push(json!(tab_id(group, editor)));
                }
            }
        }
        drop(self.close_tabs(&tabs, window, cx));
        Ok(())
    }

    /// The breakpoints of the source, then those of functions and data, which have no place.
    pub(super) fn knox_breakpoints(&self) -> Vec<Breakpoint> {
        let model = &self.debug.model;
        let elsewhere = model.function_breakpoints.iter().map(|breakpoint| &breakpoint.base).chain(model.data_breakpoints.iter().map(|breakpoint| &breakpoint.base));
        let elsewhere = elsewhere.map(|base| Breakpoint {
            location: None,
            id: base.id.clone(),
            enabled: base.enabled,
            condition: base.condition.clone(),
            hit_condition: base.hit_condition.clone(),
            log_message: base.log_message.clone(),
        });
        model.breakpoints.iter().map(described).chain(elsewhere).collect()
    }

    pub(super) fn add_knox_breakpoints(&mut self, breakpoints: Vec<Breakpoint>, cx: &mut Context<Self>) -> Result<(), String> {
        for Breakpoint { location, enabled, condition, hit_condition, log_message, .. } in breakpoints {
            let Some(Location { filepath, position }) = location else { continue };
            let uri = Uri::parse(&filepath)?.to_json();
            let data = BreakpointData { enabled, condition, hit_condition, log_message, ..BreakpointData::at(position.line + 1) };
            let change = self.debug.model.add_breakpoints(&uri, vec![data]);
            self.breakpoints_changed(change, true, cx);
        }
        Ok(())
    }
}
