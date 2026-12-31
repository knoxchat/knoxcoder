// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_git_bisect` (`implementations/gitBisect.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, number, text};
use crate::tools::git::{Ran, Repository, revision};
use crate::tools::terminal::{check_policy, quoted};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::process::shell_command;
use knox_types::ContextItem;
use knox_util::js;
use knox_util::log::Logger;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::time::sleep;

const LOG: Logger = Logger("Git bisect");

pub struct GitBisect;

#[async_trait]
impl BuiltinTool for GitBisect {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_BISECT,
            titles: ["gitBisect", "wouldLikeToGitBisect", "isGitBisecting", "hasGitBisected"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Git bisect loop for regressions. Prefer this over shell `git bisect` — it always `git bisect reset` on abort and never force-pushes.

Actions:
- start: begin (optional bad + good revs; default bad=HEAD).
- good / bad / skip: mark the current checkout (optional rev).
- run: execute command as the oracle (exit 0 = good, else bad). loop=true (default) continues until first bad or max_rounds. Use the workspace verifyCommand when it is the compile oracle.
- status: bisect log + visualize.
- reset: leave bisect (always do this when done)."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["start", "good", "bad", "skip", "run", "status", "reset"], "description": "Bisect step."},
                    "good": {"type": "string", "description": "Known-good rev for start."},
                    "bad": {"type": "string", "description": "Known-bad rev for start (default HEAD)."},
                    "rev": {"type": "string", "description": "Rev to mark for good/bad/skip."},
                    "command": {"type": "string", "description": "Oracle for action=run. Exit 0 = good. Not git push / force / reset --hard."},
                    "loop": {"type": "boolean", "description": "If true (default), keep marking until first bad or max_rounds."},
                    "max_rounds": {"type": "number", "description": "Cap for loop (default 32)."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(600))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let first = |keys: &[&str]| keys.iter().find_map(|key| text(&args, key));
        let is_set =
            |key: &str, value: bool| args.get(key).is_some_and(|given| *given == value || given.as_str() == Some(if value { "true" } else { "false" }));
        let Some(action) = first(&["action", "op", "operation"]).map(str::to_lowercase) else {
            bail!("Missing or invalid required parameter: action");
        };
        if is_set("force", true) {
            let text = "builtin_git_bisect never force-pushes or force-resets. Use action=reset to leave bisect (git bisect reset).";
            return Ok(item("refused", text.into()));
        }
        let repository = Arc::new(Repository::of(&*cx.ide).await?);
        if cx.cancel.is_cancelled() {
            bisect(&repository, &["reset"]).await;
            return Ok(item("reset on abort", "Aborted. Ran git bisect reset.".into()));
        }

        let mut guard = ResetOnDrop(Some(Arc::clone(&repository)));
        let result = match &*action {
            "reset" => {
                let ran = bisect(&repository, &["reset"]).await;
                Ok(item(if ran.ok { "reset" } else { "reset failed" }, ran.report("git bisect reset")))
            }
            "status" => {
                guard.0 = None;
                let log = bisect(&repository, &["log"]).await;
                let rest = bisect(&repository, &["visualize", "--oneline"]).await;
                let reports = [log.report("git bisect log"), rest.report("git bisect visualize --oneline")];
                Ok(item(if log.ok { "status" } else { "status failed" }, reports.join("\n\n---\n\n")))
            }
            "start" => start(&repository, text(&args, "bad"), text(&args, "good")).await,
            "good" | "bad" | "skip" => match first(&["rev", "revision", "commit"]).map(revision).transpose() {
                Ok(commit) => {
                    let ran = bisect(&repository, &[&[&*action], commit.as_slice()].concat()).await;
                    let description = if ran.ok { action.clone() } else { format!("{action} failed") };
                    Ok(item(&description, step(&format!("git bisect {action}"), &ran)))
                }
                Err(error) => Err(error),
            },
            "run" => {
                let max = number(&args, "max_rounds").filter(|rounds| *rounds > 0.0).map_or(MAX_ROUNDS, |rounds| rounds.min(MAX_ROUNDS as f64) as usize);
                let rounds = if is_set("loop", false) { 1 } else { max };
                search(&repository, first(&["command", "oracle", "verifyCommand"]), rounds, cx).await
            }
            _ => Ok(item("unknown action", format!("Unknown action \"{action}\". Use start, good, bad, skip, run, status, or reset."))),
        };
        guard.0 = None;
        result
    }
}

const MAX_ROUNDS: usize = 32;

fn item(description: &str, text: String) -> Vec<ContextItem> {
    vec![ContextItem::new("git bisect", description, text)]
}

async fn bisect(repository: &Repository, args: &[&str]) -> Ran {
    repository.git(&[&["bisect"], args].concat(), &format!("git bisect {}", args.join(" "))).await
}

/// Leaves the bisection when the call is dropped, as the turn ended: the user must not find another commit checked out.
struct ResetOnDrop(Option<Arc<Repository>>);

impl Drop for ResetOnDrop {
    fn drop(&mut self) {
        let Some(repository) = self.0.take() else { return };
        let Ok(runtime) = Handle::try_current() else { return };
        runtime.spawn(async move {
            // The git that was stopped may still hold its lock.
            for _ in 0..10 {
                if bisect(&repository, &["reset"]).await.ok {
                    return;
                }
                sleep(Duration::from_millis(300)).await;
            }
            LOG.error(format_args!("git bisect reset failed in {}", repository.root.display()));
        });
    }
}

async fn start(repository: &Repository, bad: Option<&str>, good: Option<&str>) -> Result<Vec<ContextItem>> {
    // The first revision is the bad one for git, also when it is the only one.
    let commits = match (bad, good) {
        (None, Some(good)) => vec!["HEAD", revision(good)?],
        (bad, good) => bad.into_iter().chain(good).map(revision).collect::<Result<Vec<_>>>()?,
    };
    let shown: String = commits.iter().map(|commit| format!(" {}", quoted(commit))).collect();
    // Without the dashes git takes a revision that it does not know for a path.
    let ran = bisect(repository, &[&["start"], &*commits, &["--"]].concat()).await;
    if !ran.ok {
        bisect(repository, &["reset"]).await;
    }
    Ok(item(if ran.ok { "started" } else { "start failed" }, step(&format!("git bisect start{shown}"), &ran)))
}

/// Runs the oracle on one commit after the other.
async fn search(repository: &Repository, oracle: Option<&str>, rounds: usize, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let Some(oracle) = oracle else {
        let text =
            "action=run needs command (the oracle). Exit 0 = good, non-zero = bad. Example: command=\"grep -q GOOD STATUS\" or the workspace verifyCommand.";
        return Ok(item("missing oracle", text.into()));
    };
    if re!(r"(?i)\bgit\s+push\b|(?:^|\s)--force\b|\bgit\s+reset\s+--hard\b|\brm\s+-[a-zA-Z]*r[a-zA-Z]*f\b").is_match(oracle) {
        let text = "Oracle command looks destructive (push/force/reset --hard/rm -rf). builtin_git_bisect will not run it.";
        return Ok(item("refused", text.into()));
    }
    check_policy(oracle, None, cx).await?;

    let mut traces = Vec::new();
    for round in 1..=rounds {
        let mut command = shell_command(oracle);
        command.current_dir(&repository.root);
        let tested = Ran::of(command, oracle).await;
        let verdict = if tested.ok { "good" } else { "bad" };
        let marked = bisect(repository, &[verdict]).await;

        let mut trace = vec![format!("round {round}: oracle {verdict} (exit {})", u8::from(!tested.ok))];
        let output = js::trim(if tested.stdout.is_empty() { &tested.stderr } else { &tested.stdout });
        if !js::trim(&tested.stdout).is_empty() || !js::trim(&tested.stderr).is_empty() {
            trace.push(format!("oracle output:\n{}", js::truncate(output, 800)));
        }
        trace.push(step(&format!("git bisect {verdict}"), &marked));
        traces.push(trace.join("\n"));
        if !marked.ok || re!(r"(?i)is the first '?bad'? commit|bisect complete").is_match(&format!("{}\n{}", marked.stdout, marked.stderr)) {
            break;
        }
    }
    let traces = traces.join("\n\n---\n\n");
    let description = first_bad(&traces).map_or_else(|| "step".into(), |commit| format!("first bad {commit}"));
    Ok(item(&description, traces))
}

fn first_bad(text: &str) -> Option<&str> {
    Some(re!(r"(?im)^([0-9a-f]{7,40})\s+is the first '?bad'? commit").captures(text)?.get(1)?.as_str())
}

/// The result of a step, and what to do next.
fn step(title: &str, ran: &Ran) -> String {
    let text = format!("{}\n{}", ran.stdout, ran.stderr);
    let mut notes = Vec::new();
    if let Some(commit) = first_bad(&text) {
        notes.push(format!("first_bad: {commit}"));
    }
    if let Some(left) = re!(r"(?i)Bisecting:\s+(\d+)\s+revisions left to test after this(?:\s+\(roughly (\d+) steps\))?").captures(&text) {
        let steps = left.get(2).map(|steps| format!(", roughly {} step(s)", steps.as_str())).unwrap_or_default();
        notes.push(format!("remaining: {} revision(s) left{steps}", &left[1]));
    }
    match notes.first() {
        None => return ran.report(title),
        Some(note) if note.starts_with("first_bad") => notes.push("Bisect finished. Run action=reset before other git work.".into()),
        Some(_) => notes.push("Checkout is at the next commit to test. Mark it good/bad, or action=run with an oracle command.".into()),
    }
    format!("{}\n\n{}", ran.report(title), notes.join("\n"))
}

#[cfg(test)]
mod tests;
