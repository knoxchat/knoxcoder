// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Change requests as pull requests, for people who review on a host (`gitHosted.ts`, ORG-146). The queue of the Department still decides what
//! lands.
//!
//! It needs the setting `knoxchat.org.gitHosted`, and a yes of the CEO for each head: a new head is a new push and a new question, and a head
//! that was declined is not asked about again. Only the patch of the ticket goes out, on a branch from the base of the remote, made in a
//! checkout of its own; what the user has not committed stays here.

use crate::board::EffectOutcome;
use crate::department::{LOG, NewMemo, Office, Proposal};
use crate::patch;
use crate::policy::is_protected_path;
use crate::runner::output_of;
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use knox_util::js;
use knox_util::redact::{contains_secret, redact_secrets};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(120);

/// The remote and the branch that pull requests are for. An empty base is the default branch of the remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub remote: String,
    pub base: String,
}

impl Default for Target {
    fn default() -> Self {
        Self { remote: "origin".into(), base: String::new() }
    }
}

/// What the push needs, as it is when the CEO answers.
#[derive(Clone, Debug)]
pub struct GitHost {
    /// `knoxchat.org.gitHosted`. A question from before it was turned off pushes nothing.
    pub is_enabled: bool,
    /// The folder of the repo that the ticket is in; `None` when none is open.
    pub workspace: Option<PathBuf>,
    /// The `gh` program.
    pub gh: OsString,
}

/// A name that git cannot take for an option, a path or a range.
fn is_plain_ref(name: &str) -> bool {
    re!(r"^[A-Za-z0-9][A-Za-z0-9._\/-]{0,199}$").is_match(name) && !name.contains("..") && !name.ends_with(".lock") && !name.ends_with('/')
}

/// The branch of a ticket, and never one that people work on.
fn is_own_branch(branch: &str) -> bool {
    branch.starts_with("knox/") && is_plain_ref(branch)
}

fn is_mirrored(state: ChangeRequestState) -> bool {
    matches!(state, ChangeRequestState::Approved | ChangeRequestState::Queued | ChangeRequestState::Landed)
}

fn release_seat(office: &Office) -> String {
    office.first_of(&[OrgRole::Release, OrgRole::HeadOfEngineering]).map_or("release", |seat| seat.id()).into()
}

fn short(hash: &str) -> &str {
    js::truncate(hash, 12)
}

/// Asks the CEO about each reviewed head that nobody has asked about (`proposePrMirrors`).
pub fn propose(office: &Office, target: &Target) -> Result<Vec<DecisionRequest>> {
    let (remote, base) = (Some(js::trim(&target.remote)).filter(|remote| !remote.is_empty()).unwrap_or("origin"), js::trim(&target.base));
    if !is_plain_ref(remote) || !(base.is_empty() || is_plain_ref(base)) {
        LOG.warn(format_args!("no pull requests: \"{remote}\" or \"{base}\" is not a plain name"));
        return Ok(Vec::new());
    }
    let mut asked = office.store.all::<DecisionRequest>()?;
    asked.retain(|decision| decision.effect.as_ref().is_some_and(|effect| effect.kind == DecisionEffectKind::PrMirror));
    let is_asked = |change: &ChangeRequest| {
        let head_of = |effect: &DecisionEffect| effect.data.as_ref().and_then(|data| data.get("head")).cloned();
        let mut effects = asked.iter().filter_map(|decision| decision.effect.as_ref());
        effects.any(|effect| effect.target == change.id && head_of(effect).as_ref() == Some(&change.head_diff_hash))
    };
    let from = release_seat(office);
    let mut changes = office.store.all::<ChangeRequest>()?;
    changes.sort_by_key(|change| change.created_at);
    let mut decisions = Vec::new();
    for change in changes {
        let is_protected = change.diffstat.keys().any(|path| is_protected_path(path));
        if !is_mirrored(change.state) || is_asked(&change) || !is_own_branch(&change.branch) || is_protected {
            continue;
        }
        let ChangeRequest { id, ticket_id, branch, head_diff_hash: head, diffstat, .. } = &change;
        let title = office.store.get::<Ticket>(ticket_id)?.map(|ticket| format!(" {}", ticket.title)).unwrap_or_default();
        let against = if base.is_empty() { String::new() } else { format!(" against {base}") };
        let files = diffstat.keys().cloned().collect::<Vec<_>>().join("\n");
        let data = [("head", head.as_str()), ("remote", remote), ("base", base), ("files", js::truncate(&files, 8_000))];
        let data: IndexMap<String, String> = data.map(|(name, text)| (name.to_string(), text.to_string())).into_iter().collect();
        let consequence = "Only this change's patch is pushed, on a branch from the remote base; your local uncommitted work is not.";
        let proposal = Proposal {
            from: &from,
            question: format!(
                "Push {id} ({ticket_id}{title}, {} file(s), diff {}) to {remote} as {branch} and open or update its pull request{against}?",
                diffstat.len(),
                short(head)
            ),
            approve: (js::truncate(&format!("Push to {remote} and open the PR"), 200).into(), Some(consequence.into())),
            decline: ("Keep it local", None),
            advice: None,
            blocking: Vec::new(),
            effect: DecisionEffect { kind: DecisionEffectKind::PrMirror, target: id.clone(), data: Some(data) },
        };
        decisions.push(office.propose(proposal, "git-hosted mirror")?);
    }
    Ok(decisions)
}

/// The address of the pull request of a change, when there is one.
pub fn pull_request_url(office: &Office, change_id: &str) -> Result<Option<String>> {
    let mut memos = office.store.all::<Memo>()?;
    memos.sort_by_key(|memo| std::cmp::Reverse(memo.created_at));
    let url_of = |memo: &Memo| {
        let parts = re!(r"^PR: (CR-\d+) (https:\/\/\S+)").captures(&memo.subject)?;
        (parts[1] == *change_id).then(|| parts[2].to_string())
    };
    Ok(memos.iter().find_map(url_of))
}

/// What the local reviewers and QA said about this head.
fn review_comment(office: &Office, change: &ChangeRequest) -> Result<String> {
    let head = &change.head_diff_hash;
    let title = format!("Knox Department, {} at diff `{}` (local review; it does not approve this PR on GitHub).", change.id, short(head));
    let mut lines = vec![title, String::new()];
    let is_about = |review: &&Review| review.change_request_id == change.id && review.diff_hash == *head;
    for review in office.store.all::<Review>()?.iter().filter(is_about) {
        lines.push(format!("**{}**: {}", review.reviewer, review.verdict.as_str().replace('_', " ")));
        for Finding { file, line, severity, message } in &review.findings {
            let line = line.map(|line| format!(":{line}")).unwrap_or_default();
            lines.push(format!("- {severity} `{file}{line}`: {message}"));
        }
    }
    let is_about = |report: &&TestReport| report.ticket_id == change.ticket_id && report.diff_hash.as_ref() == Some(head);
    for report in office.store.all::<TestReport>()?.iter().filter(is_about) {
        let runs: Vec<String> = report.runs.iter().map(|run| format!("`{}` {}", run.command, if run.oracle.passed { "pass" } else { "fail" })).collect();
        let runs = if runs.is_empty() { String::new() } else { format!(", {}", runs.join(", ")) };
        lines.push(format!("**{}** (QA): {}{runs}", report.seat, if report.passed() { "green" } else { "red" }));
    }
    if lines.len() == 2 {
        lines.push("No review on this head yet.".into());
    }
    Ok(js::truncate(&redact_secrets(&lines.join("\n")), 60_000).into())
}

fn description_of(ticket: Option<&Ticket>, change: &ChangeRequest) -> String {
    let mut text = ticket.map(|ticket| format!("{}\n", ticket.description)).unwrap_or_default();
    let criteria = ticket.map(|ticket| ticket.acceptance.as_slice()).unwrap_or_default();
    if !criteria.is_empty() {
        let line = |criterion: &AcceptanceCriterion| format!("- [{}] {}", if criterion.met { "x" } else { " " }, criterion.text);
        text.push_str(&format!("\n**Acceptance**\n{}", criteria.iter().map(line).collect::<Vec<_>>().join("\n")));
    }
    text.push_str(&format!("\n\n_Mirrored by the Knox Department ({}). The local merge queue decides what lands._", change.id));
    js::truncate(&redact_secrets(&text), 60_000).into()
}

/// Says which step failed, without what may be in the address of a remote.
fn failed(step: &str, error: &anyhow::Error) -> anyhow::Error {
    anyhow!("{step} failed: {}", js::truncate(&redact_secrets(&format!("{error:#}")), 500))
}

/// `git` in one folder. The hooks of the user do not run for a commit of Knox. They do for the push: one of them may guard what leaves the
/// machine, or send the large files that go with it.
async fn git(dir: &Path, step: &str, args: &[&str]) -> Result<String> {
    let mut command = knox_util::git::command(dir);
    if args.first() != Some(&"push") {
        command.args(["-c", "core.hooksPath=/dev/null"]);
    }
    command.args(args);
    let output = output_of(command, step, TIMEOUT).await.map_err(|error| failed(step, &error))?;
    Ok(js::trim(&String::from_utf8_lossy(&output)).into())
}

/// What is pushed.
struct Push {
    workspace: PathBuf,
    gh: OsString,
    change: ChangeRequest,
    ticket: Option<Ticket>,
    patch: String,
    remote: String,
    base: String,
}

impl Push {
    async fn gh(&self, step: &str, args: &[&str]) -> Result<String> {
        let mut command = Command::new(&self.gh);
        command.args(args).current_dir(&self.workspace).env("GH_PROMPT_DISABLED", "1");
        let output = output_of(command, step, TIMEOUT).await.map_err(|error| failed(step, &error))?;
        Ok(js::trim(&String::from_utf8_lossy(&output)).into())
    }

    fn title(&self) -> String {
        let title = self.ticket.as_ref().map_or(&self.change.id, |ticket| &ticket.title);
        js::truncate(&format!("{}: {title}", self.change.ticket_id), 200).into()
    }

    /// The commit that the branch has on the remote, which must be one of Knox: people can add theirs to a pull request, and a push would lose
    /// them. `None` when there is no such branch.
    async fn pushed_before(&self) -> Result<Option<String>> {
        let (dir, remote, branch) = (&self.workspace, &self.remote, &self.change.branch);
        let full = format!("refs/heads/{branch}");
        let listed = git(dir, "git ls-remote", &["ls-remote", remote, &full]).await?;
        let Some(commit) = listed.lines().find_map(|line| line.split_once('\t').filter(|(_, name)| *name == full).map(|(commit, _)| commit)) else {
            return Ok(None);
        };
        git(dir, "git fetch", &["fetch", "--no-tags", remote, &full]).await?;
        let message = git(dir, "git log", &["log", "-1", "--format=%B", commit, "--"]).await?;
        ensure!(re!(r"(?m)^Knox Department CR-\d+, diff ").is_match(&message), "{branch} has commits of others on {remote}; nothing was pushed");
        Ok(Some(commit.into()))
    }

    /// Commits the patch on the base in a new checkout, pushes it, and gives the commit.
    async fn commit_and_push(&self, folder: &Path) -> Result<String> {
        let Self { workspace, change, remote, base, .. } = self;
        let branch = &change.branch;
        let before = self.pushed_before().await?;
        let (tree, file) = (folder.join("tree"), folder.join("change.patch"));
        std::fs::write(&file, &self.patch)?;
        let start = format!("refs/remotes/{remote}/{base}");
        git(workspace, "git worktree add", &["worktree", "add", "--detach", &tree.to_string_lossy(), &start]).await?;
        let applied = git(&tree, "git apply", &["apply", "--index", "--whitespace=nowarn", "--", &file.to_string_lossy()]).await;
        applied.with_context(|| format!("{} does not apply on {remote}/{base} (it may build on uncommitted local work; commit that first)", change.id))?;
        let about = format!("Knox Department {}, diff {}.", change.id, short(&change.head_diff_hash));
        git(&tree, "git commit", &["commit", "--no-verify", "-m", &self.title(), "-m", &about]).await?;
        let commit = git(&tree, "git rev-parse", &["rev-parse", "HEAD"]).await?;
        let lease = format!("--force-with-lease=refs/heads/{branch}:{}", before.unwrap_or_default());
        git(&tree, "git push", &["push", &lease, remote, &format!("HEAD:refs/heads/{branch}")]).await?;
        Ok(commit)
    }

    async fn run(&self, office: &Office) -> Result<EffectOutcome> {
        let Self { workspace, change, remote, base, .. } = self;
        let branch = &change.branch;
        git(workspace, &format!("git fetch {remote} {base}"), &["fetch", "--no-tags", remote, base]).await?;
        let folder = tempfile::Builder::new().prefix("knox-pr-").tempdir()?;
        let pushed = self.commit_and_push(folder.path()).await;
        let tree = folder.path().join("tree");
        if tree.exists() {
            let removed = git(workspace, "git worktree remove", &["worktree", "remove", "--force", &tree.to_string_lossy()]).await;
            if let Err(error) = removed {
                LOG.warn(format_args!("{error:#}"));
            }
        }
        drop(folder);
        let commit = pushed?;

        let is_url = |text: &&str| re!(r"^https:\/\/\S+$").is_match(text);
        // It fails when there is none.
        let known = self.gh("gh pr view", &["pr", "view", branch, "--json", "url", "--jq", ".url"]).await.unwrap_or_default();
        let url = if is_url(&known.as_str()) {
            known
        } else {
            let body = description_of(self.ticket.as_ref(), change);
            let created = self.gh("gh pr create", &["pr", "create", "--head", branch, "--base", base, "--title", &self.title(), "--body", &body]).await;
            let created = created.map_err(|error| anyhow!("pushed {branch} ({}), but {error:#}", short(&commit)))?;
            created.split_whitespace().find(is_url).unwrap_or_default().to_string()
        };
        if !url.is_empty() {
            let comment = review_comment(office, change)?;
            if let Err(error) = self.gh("gh pr comment", &["pr", "comment", &url, "--body", &comment]).await {
                LOG.warn(format_args!("{}: the reviews are not on {url}: {error:#}", change.id));
            }
        }
        let shown = if url.is_empty() { "(no url)" } else { &url };
        let memo = NewMemo {
            from: CEO_SEAT_ID,
            to: &release_seat(office),
            subject: format!("PR: {} {shown}", change.id),
            body: format!("Pushed {branch} at {commit} to {remote} (base {base})."),
            links: &[change.id.clone(), change.ticket_id.clone()],
        };
        let memo = office.send(memo, "pull request mirrored")?;
        let place = if url.is_empty() { String::new() } else { format!(": {url}") };
        Ok(EffectOutcome { message: format!("{} pushed as {branch} ({}){place}", change.id, short(&commit)), changed: vec![memo.id] })
    }
}

/// Does what the CEO approved (`pr.mirror`): pushes the change and opens its pull request, or brings it up to date. An error means that nothing
/// was pushed, or says what was. It goes on to its end when nobody waits for it.
pub async fn mirror(office: &Office, effect: &DecisionEffect, host: GitHost) -> Result<EffectOutcome> {
    ensure!(host.is_enabled, "git-hosted mode is off (knoxchat.org.gitHosted); nothing was pushed");
    let id = &effect.target;
    let change = office.store.get::<ChangeRequest>(id)?.with_context(|| format!("no change request {id}"))?;
    let asked = |name: &str| effect.data.as_ref().and_then(|data| data.get(name)).map(String::as_str).unwrap_or_default();
    ensure!(asked("head") == change.head_diff_hash, "{id} has a new head since you were asked; a new decision will ask about it");
    ensure!(is_mirrored(change.state), "{id} is {}; only reviewed changes are mirrored", change.state);
    let (remote, mut base) = (Some(asked("remote")).filter(|remote| !remote.is_empty()).unwrap_or("origin").to_string(), asked("base").to_string());
    let are_plain = is_plain_ref(&remote) && is_own_branch(&change.branch) && (base.is_empty() || is_plain_ref(&base));
    ensure!(are_plain, "the remote, base, or branch name is not a plain ref");
    let patch = change.read_patch().with_context(|| format!("{id} patch is missing or does not match its hash"))?;
    let paths = patch::diffstat(&patch);
    ensure!(!change.diffstat.keys().chain(paths.keys()).any(|path| is_protected_path(path)), "{id} touches .knoxcoder/ or .git/; it is never pushed");
    // ORG-197: the change of a checkpoint tree has only the hashes of binary files.
    let has_binary = change.source == Some(TreeSource::Checkpoint) && re!(r"(?m)^Binary files .* differ$").is_match(&patch);
    ensure!(!has_binary, "{id} changes a binary file; commit it yourself, it is not mirrored");
    ensure!(!contains_secret(&patch), "{id} patch contains what looks like a secret; not pushed");
    let ticket = office.store.get::<Ticket>(&change.ticket_id)?;
    let workspace = host.workspace.context("no workspace folder")?;
    if base.is_empty() {
        let head = git(&workspace, "git symbolic-ref", &["symbolic-ref", "--short", &format!("refs/remotes/{remote}/HEAD")]).await.unwrap_or_default();
        base = head.strip_prefix(&format!("{remote}/")).unwrap_or(&head).into();
        ensure!(is_plain_ref(&base), "could not tell {remote}'s default branch; set the base branch");
    }
    if base == change.branch {
        bail!("{base} is the branch of the change itself; set the base branch");
    }
    let (office, push) = (office.clone(), Push { workspace, gh: host.gh, change, ticket, patch, remote, base });
    tokio::spawn(async move { push.run(&office).await }).await?
}

#[cfg(test)]
mod tests;
