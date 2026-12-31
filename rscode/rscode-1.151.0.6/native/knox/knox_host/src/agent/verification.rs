// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The check of a file after a tool changed it, with the problems of the editor (`postEditVerification.ts`,
//! `VerificationService.ts`). Which files are checked this way, and not by a build, is decided by the tools (K-082).

use super::diagnostics::Issue;
use super::{Busy, LOG};
use crate::Window;
use anyhow::{Result, bail};
use knox_types::{CancellationToken, ContextItem, PostEditVerification};
use knox_util::js;
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

const ENABLED: &str = "knoxchat.enablePostEditVerification";
/// Repairs after one edit.
const MAX_ITERATIONS: u32 = 5;
/// Checks of a file in a row that end with errors. Then no model tries it any more.
const MAX_FAILURES: u32 = 3;
/// The tools read it as "ran and clean", which is not the same as "did not run" (MC-13).
const CLEAN: &str = "Auto-verification: no diagnostics.";

#[derive(Default)]
pub(crate) struct Verifications {
    running: Busy<String>,
    /// Checks in a row that ended with errors, by the file.
    failures: Mutex<HashMap<String, u32>>,
}

#[derive(Debug, Default, PartialEq)]
struct Verified {
    is_clean: bool,
    iterations: u32,
    errors: Vec<Issue>,
    fixed: usize,
}

impl Window {
    /// The errors of a file after an edit, and what became of them when a model repaired them; nothing when that is off.
    pub(crate) async fn verify_edit(&self, request: PostEditVerification) -> Vec<ContextItem> {
        let Some(file) = request.file_path.as_deref().map(js::trim).filter(|file| !file.is_empty()) else { return Vec::new() };
        if self.editor.setting(ENABLED) == false {
            return Vec::new();
        }
        let failures = self.agent.verifications.failures.lock().unwrap().get(file).copied().unwrap_or_default();
        if failures >= MAX_FAILURES {
            let text =
                format!("Skipped auto-verification for {file}: {failures} consecutive unsuccessful fix attempts. Fix manually or reload the window to reset.");
            return vec![ContextItem::new("Auto-Verification Skipped", "Post-edit verification circuit breaker", text)];
        }
        let title = Some(request.selected_model_title.as_str()).filter(|title| !title.is_empty());
        let result = self.verify_and_repair(file, title, &request.cancel).await;
        // What a model repaired belongs to the edit when that is undone.
        if let Some(checkpoints) = self.checkpoints()
            && let Err(error) = checkpoints.refresh_tool_file(file).await
        {
            LOG.warn(format!("The undo of {file} does not know its repair: {error:#}"));
        }
        let (name, text, failed) = match result {
            Ok(verified) => {
                let failed = if verified.is_clean { Some(false) } else { (verified.iterations > 0).then_some(true) };
                ("Auto-Verification Result", report(&verified), failed)
            }
            Err(_) if request.cancel.is_cancelled() => return Vec::new(),
            Err(error) => {
                LOG.warn(format!("The check of {file} failed: {error:#}"));
                ("Auto-Verification Error", Some(format!("Auto-verification failed for {file}: {error:#}")), Some(true))
            }
        };
        let mut all = self.agent.verifications.failures.lock().unwrap();
        match failed {
            Some(true) => drop(all.insert(file.into(), failures + 1)),
            Some(false) => drop(all.remove(file)),
            None => {}
        }
        text.map(|text| ContextItem::new(name, "Post-edit diagnostic verification", text)).into_iter().collect()
    }

    async fn verify_and_repair(&self, file: &str, title: Option<&str>, cancel: &CancellationToken) -> Result<Verified> {
        let uri = self.uri_of(file).await?;
        let Some(_running) = self.agent.verifications.running.start(uri.clone()) else { return Ok(Verified::default()) };
        // One wait after the edit. A repair waits for its own.
        self.problems_settled(&uri, cancel).await?;

        let errors = async |uri: &str| Ok::<_, anyhow::Error>(self.issues(uri).await?.into_iter().filter(Issue::is_error).collect::<Vec<_>>());
        let mut verified = Verified { errors: errors(&uri).await?, ..Default::default() };
        let mut before = BTreeSet::new();
        while !verified.errors.is_empty() && verified.iterations < MAX_ITERATIONS {
            if cancel.is_cancelled() {
                bail!("Aborted");
            }
            let now: BTreeSet<(u32, String)> = verified.errors.iter().map(|issue| (issue.line, issue.message.clone())).collect();
            if now == before {
                LOG.warn(format!("The same errors are in {uri} after {} repairs", verified.iterations));
                break;
            }
            before = now;
            verified.iterations += 1;
            // Here the errors that stay end it, not the number of attempts.
            self.agent.checks.forget_attempts(&uri);
            verified.fixed += self.repair(&uri, title, cancel).await?.fixed_issues.len();
            verified.errors = errors(&uri).await?;
        }
        verified.is_clean = verified.errors.is_empty();
        Ok(verified)
    }
}

/// What the model reads of it.
fn report(Verified { is_clean, iterations, errors, fixed }: &Verified) -> Option<String> {
    let left = errors.len();
    Some(match (fixed, is_clean) {
        (1.., true) => format!("Auto-verification: fixed {fixed} diagnostic issue(s) in {iterations} iteration(s). File is now clean."),
        (1.., false) => format!("Auto-verification: fixed {fixed} issue(s) in {iterations} iteration(s), but {left} issue(s) remain."),
        (0, true) => CLEAN.into(),
        (0, false) if left > 0 => {
            // 2.x counted the lines from 0 here, unlike everything else that the model reads.
            let errors = errors.iter().map(|issue| format!("Line {}: {}", issue.line + 1, issue.message)).collect::<Vec<_>>().join("; ");
            format!("Auto-verification: {left} diagnostic issue(s) detected but could not be auto-fixed: {errors}")
        }
        // Another check of the file runs.
        _ => return None,
    })
}
