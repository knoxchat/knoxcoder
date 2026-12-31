// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the editor shows when a turn starts: the active file, open editors, changed files and errors (P1.3, `core/context/turnContext.ts`).
//! It changes with each turn, so it goes to the end of the prompt.

use futures::future::join_all;
use knox_llm::messages::markers::TURN_CONTEXT;
use knox_types::{Ide, Problem, ProblemSeverity};
use knox_util::log::Logger;
use knox_util::redact::redact_secrets;
use knox_util::{js, uri};
use std::fmt::Write as _;

const LOG: Logger = Logger("TurnContext");
const OPEN_EDITORS: usize = 12;
const GIT_LINES: usize = 40;
const DIAGNOSTICS: usize = 8;

/// URIs or paths, as the editor gives them.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditorState<'a> {
    pub active: Option<&'a str>,
    /// 1-based.
    pub cursor_line: Option<u32>,
    pub open: &'a [String],
    /// The output of `git status --porcelain`.
    pub git_status: &'a str,
    pub problems: &'a [Problem],
}

/// The last three parts of a path.
fn short_path(path: &str) -> String {
    let raw = js::trim(path);
    let clean = if raw.contains("://") { uri::clean_path(raw) } else { raw.replace('\\', "/") };
    let last = |path: &str| {
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        (parts.len(), parts[parts.len().saturating_sub(3)..].join("/"))
    };
    let (count, short) = last(&clean);
    js::decode_uri_component(if count <= 3 { &clean } else { &short }).unwrap_or_else(|| {
        let short = last(&raw.replace('\\', "/")).1;
        if short.is_empty() { raw.into() } else { short }
    })
}

/// Empty when there is nothing to say.
pub fn describe(state: &EditorState<'_>) -> String {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push('\n');
        out += &text;
    };
    let active = state.active.filter(|path| !path.is_empty());
    if let Some(active) = active {
        let cursor = state.cursor_line.filter(|cursor| *cursor > 0).map(|cursor| format!(":{cursor}")).unwrap_or_default();
        line(format!("Active: {}{cursor}", short_path(active)));
    }
    let mut open: Vec<&str> = Vec::new();
    for path in state.open.iter().map(String::as_str) {
        if open.len() < OPEN_EDITORS && !path.is_empty() && Some(path) != active && !open.contains(&path) {
            open.push(path);
        }
    }
    let open: Vec<String> = open.into_iter().map(short_path).filter(|path| !path.is_empty()).collect();
    if !open.is_empty() {
        line(format!("Open: {}", open.join(", ")));
    }
    let git: Vec<&str> = js::trim(state.git_status).split('\n').collect();
    if git != [""] {
        line(format!("Git:\n{}", git[..git.len().min(GIT_LINES)].join("\n")));
        if git.len() > GIT_LINES {
            line(format!("… ({} more)", git.len() - GIT_LINES));
        }
    }
    if !state.problems.is_empty() {
        let count = |severity| state.problems.iter().filter(|problem| problem.severity.unwrap_or(ProblemSeverity::Error) == severity).count();
        line(format!("Diagnostics: {} error(s), {} warning(s) on open files.", count(ProblemSeverity::Error), count(ProblemSeverity::Warning)));
        for problem in state.problems.iter().take(DIAGNOSTICS) {
            let severity = match problem.severity {
                None | Some(ProblemSeverity::Error) => "",
                Some(ProblemSeverity::Warning) => "warning ",
                Some(ProblemSeverity::Info) => "info ",
                Some(ProblemSeverity::Hint) => "hint ",
            };
            let message = problem.message.split('\n').next().unwrap_or_default();
            line(format!("- {}:{}: {severity}{message}", short_path(&problem.filepath), problem.range.start.line + 1));
        }
        if state.problems.len() > DIAGNOSTICS {
            line(format!("… ({} more)", state.problems.len() - DIAGNOSTICS));
        }
    }
    if out.is_empty() {
        return out;
    }
    let mut text = String::new();
    let _ = write!(text, "## {TURN_CONTEXT}{out}");
    redact_secrets(&text).into_owned()
}

/// Asks the editor. What it cannot tell is left out.
pub async fn load(ide: &dyn Ide) -> String {
    fn or_default<T: Default>(what: &str, result: anyhow::Result<T>) -> T {
        result.unwrap_or_else(|error| {
            LOG.debug(format_args!("No {what}: {error:#}"));
            T::default()
        })
    }
    let (current, open, git) = tokio::join!(ide.current_file(), ide.open_files(), ide.git_status_porcelain());
    let current = or_default("active file", current).filter(|file| !file.is_untitled);
    let open: Vec<String> = or_default("open files", open).into_iter().filter(|path| !path.is_empty()).collect();
    let git = or_default("git status", git).unwrap_or_default();

    let active = current.as_ref().map(|file| file.path.as_str());
    let mut files: Vec<&str> = Vec::new();
    for path in active.into_iter().chain(open.iter().take(OPEN_EDITORS).map(String::as_str)) {
        if !path.is_empty() && !files.contains(&path) {
            files.push(path);
        }
    }
    let problems = join_all(files.into_iter().map(|path| ide.problems(Some(path)))).await;
    let problems: Vec<Problem> = problems.into_iter().flat_map(|problems| or_default("problems", problems)).collect();
    let cursor_line = current.as_ref().and_then(|file| file.cursor_line);
    describe(&EditorState { active, cursor_line, open: &open, git_status: &git, problems: &problems })
}

#[cfg(test)]
mod tests;
