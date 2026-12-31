// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Problems of a file and their repair by a model (KN-352, `diagnostics.ts`).

use super::{Busy, LOG, fenced, file_argument, title_argument};
use crate::Window;
use crate::editor::Diagnostic;
use anyhow::{Context, Result, bail};
use knox_types::{CancellationToken, ProblemSeverity};
use knox_util::{js, uri};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// Language servers publish the problems of a saved file within this time, or they have nothing new to say.
const SETTLE: Duration = Duration::from_millis(1500);
/// After the first of them, for the others.
const MORE_SERVERS: Duration = Duration::from_millis(200);
/// Repairs of a file that fail before one is refused.
const MAX_ATTEMPTS: u32 = 3;
/// An answer with less of the file's lines is an explanation, not the file.
const MIN_LINE_RATIO: f64 = 0.3;
const MAX_ANSWER_TOKENS: u64 = 8192;

pub(crate) struct Checks {
    /// The documents whose problems were just published.
    published: broadcast::Sender<Vec<String>>,
    running: Busy<String>,
    attempts: Mutex<HashMap<String, u32>>,
}

impl Default for Checks {
    fn default() -> Self {
        Self { published: broadcast::Sender::new(64), running: Busy::default(), attempts: Mutex::default() }
    }
}

impl Checks {
    pub(super) fn forget_attempts(&self, uri: &str) {
        self.attempts.lock().unwrap().remove(uri);
    }
}

/// A problem as `knox.checkDiagnostics` gives it to extensions. Lines count from 0.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Issue {
    file_path: String,
    pub message: String,
    pub line: u32,
    character: u32,
    end_line: u32,
    end_character: u32,
    severity: ProblemSeverity,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

impl Issue {
    fn new(uri: &str, Diagnostic { problem, source, code }: Diagnostic) -> Self {
        Self {
            file_path: uri.into(),
            message: problem.message,
            line: problem.range.start.line,
            character: problem.range.start.character,
            end_line: problem.range.end.line,
            end_character: problem.range.end.character,
            severity: problem.severity.unwrap_or(ProblemSeverity::Info),
            code,
            source,
        }
    }

    pub(super) fn is_error(&self) -> bool {
        self.severity == ProblemSeverity::Error
    }
}

/// What a repair did.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Repair {
    /// No error is left.
    pub success: bool,
    pub fixed_issues: Vec<Issue>,
    pub remaining_issues: Vec<Issue>,
}

fn language(uri: &str) -> String {
    let extension = uri::basename(uri).rsplit_once('.').map(|(_, extension)| extension.to_owned()).unwrap_or_default();
    match extension.as_str() {
        "ts" => "TypeScript",
        "tsx" => "TypeScript (React)",
        "js" => "JavaScript",
        "jsx" => "JavaScript (React)",
        "py" => "Python",
        "java" => "Java",
        "cpp" => "C++",
        "c" => "C",
        "cs" => "C#",
        "go" => "Go",
        "rs" => "Rust",
        "php" => "PHP",
        "rb" => "Ruby",
        "swift" => "Swift",
        "kt" => "Kotlin",
        _ => return extension,
    }
    .into()
}

fn severity_name(severity: ProblemSeverity) -> &'static str {
    match severity {
        ProblemSeverity::Error => "error",
        ProblemSeverity::Warning => "warning",
        ProblemSeverity::Info => "info",
        ProblemSeverity::Hint => "hint",
    }
}

fn repair_prompt(uri: &str, content: &str, issues: &[Issue]) -> String {
    let line = |(index, issue): (usize, &Issue)| {
        let source = issue.source.as_deref().filter(|source| !source.is_empty()).map(|source| format!(" ({source})")).unwrap_or_default();
        format!("  {}. Line {} [{}]: {}{source}", index + 1, issue.line + 1, severity_name(issue.severity), issue.message)
    };
    let issues = issues.iter().enumerate().map(line).collect::<Vec<_>>().join("\n");
    format!(
        "Fix the following {} code diagnostics. Return ONLY the complete fixed file content with no explanation, no markdown fences, no extra text.\n\n\
         File: {}\nDiagnostics to fix:\n{issues}\n\nCurrent file content:\n{content}",
        language(uri),
        uri::to_path(uri).display(),
    )
}

/// The file in an answer; `None` when there is hardly any, because the answer explains something then.
fn repaired<'a>(answer: &'a str, before: &str) -> Option<&'a str> {
    let answer = js::trim(answer);
    let text = fenced(answer).map_or(answer, js::trim);
    let lines = |text: &str| text.split('\n').count() as f64;
    (!text.is_empty() && lines(text) >= lines(before) * MIN_LINE_RATIO).then_some(text)
}

/// Those of `before` that are gone. The same problem on another line counts as gone.
fn fixed(before: &[Issue], after: &[Issue]) -> Vec<Issue> {
    before.iter().filter(|issue| !after.iter().any(|later| later.line == issue.line && later.message == issue.message)).cloned().collect()
}

pub(super) fn serve(window: &Arc<Window>) {
    let published = window.agent.checks.published.clone();
    window.editor.on_did_change_problems(Arc::new(move |uris| {
        // Nobody waits most of the time.
        let _ = published.send(uris);
    }));
}

impl Window {
    pub(super) async fn issues(&self, uri: &str) -> Result<Vec<Issue>> {
        Ok(self.editor.diagnostics(uri).await?.into_iter().map(|diagnostic| Issue::new(uri, diagnostic)).collect())
    }

    /// Waits until the problems of a file that was just written are published, or for as long as that may take.
    pub(super) async fn problems_settled(&self, uri: &str, cancel: &CancellationToken) -> Result<()> {
        let mut published = self.agent.checks.published.subscribe();
        let first = async {
            loop {
                match published.recv().await {
                    Ok(uris) if !uris.iter().any(|published| published == uri) => {}
                    // One that was missed may have been of this file.
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => return,
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                }
            }
        };
        let settled = async {
            if tokio::time::timeout(SETTLE, first).await.is_ok() {
                tokio::time::sleep(MORE_SERVERS).await;
            }
        };
        tokio::select! {
            () = cancel.cancelled() => bail!("Aborted"),
            () = settled => Ok(()),
        }
    }

    /// Asks a model once to repair the problems of a file, and looks at what is left. It fails when it is cancelled.
    pub(super) async fn repair(&self, uri: &str, title: Option<&str>, cancel: &CancellationToken) -> Result<Repair> {
        let checks = &self.agent.checks;
        let Some(_running) = checks.running.start(uri.into()) else { return Ok(Repair::default()) };
        let before = self.issues(uri).await?;
        if before.is_empty() {
            return Ok(Repair { success: true, ..Default::default() });
        }
        {
            let mut attempts = checks.attempts.lock().unwrap();
            let attempts = attempts.entry(uri.into()).or_default();
            if *attempts >= MAX_ATTEMPTS {
                *attempts = 0;
                return Ok(Repair { remaining_issues: before, ..Default::default() });
            }
            *attempts += 1;
        }

        let document = self.read_document(uri).await?;
        let answer = match self.complete(repair_prompt(uri, &document.text, &before), title, Some(MAX_ANSWER_TOKENS), cancel).await {
            Ok(answer) => answer,
            Err(_) if cancel.is_cancelled() => bail!("Aborted"),
            Err(error) => {
                LOG.error(format!("No repair of {uri}: {error:#}"));
                return Ok(Repair { remaining_issues: before, ..Default::default() });
            }
        };
        let after = match repaired(&answer, &document.text) {
            Some(text) => {
                if cancel.is_cancelled() {
                    bail!("Aborted");
                }
                if !self.rewrite(&document, text).await? {
                    LOG.warn(format!("{uri} was changed while a model repaired it"));
                    return Ok(Repair { remaining_issues: before, ..Default::default() });
                }
                self.problems_settled(uri, cancel).await?;
                self.issues(uri).await?
            }
            None => {
                LOG.warn(format!("The answer for {uri} is empty or too short to be the file"));
                before.clone()
            }
        };
        let success = !after.iter().any(Issue::is_error);
        if success {
            checks.forget_attempts(uri);
        }
        Ok(Repair { success, fixed_issues: fixed(&before, &after), remaining_issues: after })
    }

    /// The file of a command's argument, else the active one.
    pub(super) async fn file_or_active(&self, argument: Option<&Value>, key: &str) -> Result<Option<String>> {
        match file_argument(argument, key) {
            Some(file) => self.uri_of(&file).await.map(Some),
            None => Ok(self.editor.active_file().await?.map(|file| file.path)),
        }
    }
}

/// `knox.checkDiagnostics`: the argument is a file, or `{ uri }`.
pub(crate) async fn check(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let uri = window.file_or_active(args.first(), "uri").await?.context("No file to check: open a file or pass a uri")?;
    let issues = window.issues(&uri).await?;
    let has = |severity| issues.iter().any(|issue| issue.severity == severity);
    Ok(json!({ "issues": issues, "hasErrors": has(ProblemSeverity::Error), "hasWarnings": has(ProblemSeverity::Warning) }))
}

/// `knox.fixDiagnostics`: the argument is a file, or `{ uri, selectedModelTitle }`.
pub(crate) async fn fix(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let uri = window.file_or_active(args.first(), "uri").await?.context("No file to fix: open a file or pass a uri")?;
    let repair = window.repair(&uri, title_argument(args.first()), &CancellationToken::new()).await?;
    Ok(serde_json::to_value(repair)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_types::{Position, Problem, Range};

    fn issue(line: u32, message: &str) -> Issue {
        let at = |character| Position { line, character };
        let problem = Problem {
            filepath: "file:///src/a.ts".into(),
            range: Range { start: at(1), end: at(8) },
            message: message.into(),
            severity: Some(ProblemSeverity::Error),
        };
        Issue::new("file:///src/a.ts", Diagnostic { problem, source: Some("ts".into()), code: Some("6133".into()) })
    }

    #[test]
    fn an_issue_has_the_range_the_code_and_the_source() {
        let expected = json!({
            "filePath": "file:///src/a.ts", "message": "unused", "line": 4, "character": 1, "endLine": 4, "endCharacter": 8,
            "severity": "error", "code": "6133", "source": "ts",
        });
        assert_eq!(serde_json::to_value(issue(4, "unused")).unwrap(), expected);
    }

    #[test]
    fn the_prompt_counts_lines_from_one() {
        let no_source = Issue { source: None, severity: ProblemSeverity::Hint, ..issue(0, "odd") };
        let prompt = repair_prompt("file:///src/a.ts", "const x = 1;", &[issue(2, "Cannot find name 'x'"), no_source]);
        let expected = format!(
            "Fix the following TypeScript code diagnostics. Return ONLY the complete fixed file content with no explanation, no markdown fences, \
             no extra text.\n\nFile: {}\nDiagnostics to fix:\n  1. Line 3 [error]: Cannot find name 'x' (ts)\n  2. Line 1 [hint]: odd\n\n\
             Current file content:\nconst x = 1;",
            uri::shown("file:///src/a.ts")
        );
        assert_eq!(prompt, expected);
        assert_eq!([language("file:///tmp/main.rs"), language("file:///tmp/a.zig"), language("file:///tmp/Makefile")], ["Rust", "zig", ""]);
    }

    #[test]
    fn an_answer_is_the_file_when_it_is_long_enough() {
        let file = (1..=10).map(|line| format!("line{line}")).collect::<Vec<_>>().join("\n");
        assert_eq!(repaired(&format!("```ts\n{file}\n```"), &file), Some(&*file));
        assert_eq!(repaired(&format!("```c++\n{file}\n```\n"), &file), Some(&*file));
        assert_eq!(repaired("a\nb\nc", &file), Some("a\nb\nc"));
        for answer in ["", "``` \n```", "nope", "a\nb"] {
            assert_eq!(repaired(answer, &file), None, "{answer}");
        }
    }

    #[test]
    fn what_is_gone_is_fixed() {
        assert_eq!(fixed(&[issue(1, "a"), issue(2, "b")], &[issue(2, "b")]), [issue(1, "a")]);
    }
}
