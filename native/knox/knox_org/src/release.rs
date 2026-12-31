// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A release of what has landed (`rituals/release.ts`, ORG-110): the entry of the changelog, the next version, and a question to the CEO.
//!
//! The version follows a rule over the landed patches: an exported declaration that goes is a major release, a new one or a feature a minor
//! one. Below 1.0.0 the first is a minor one too. The Release seat writes only the summary; without it the entry of the code is proposed.
//! After a yes, [`tag`] commits the changelog alone and makes a local tag. Nothing is pushed.

use crate::board::EffectOutcome;
use crate::department::{LOG, Office, Proposal};
use crate::outputs::{OutputKind, ReleaseNotes, SeatOutput};
use crate::patch::{ApiChanges, api_changes};
use crate::runner::output_of;
use crate::session::{SeatRequest, SeatRunner, Section, Stopped};
use crate::trees::place;
use crate::types::*;
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use knox_types::Ide;
use knox_util::{js, uri};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

const CHANGELOG: &str = "CHANGELOG.md";
const GIT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bump {
    Patch,
    Minor,
    Major,
}

impl std::fmt::Display for Bump {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Patch => "patch",
            Self::Minor => "minor",
            Self::Major => "major",
        })
    }
}

/// The kind of release for landed tickets with their patches, and why.
pub fn propose_bump(landed: &[(Ticket, Option<String>)]) -> (Bump, Vec<String>) {
    let (mut bump, mut reasons) = (Bump::Patch, Vec::new());
    for (ticket, patch) in landed {
        let ApiChanges { removed, added, .. } = patch.as_deref().map(api_changes).unwrap_or_default();
        let some = |names: &BTreeSet<String>| names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        let id = &ticket.id;
        let (needs, reason) = if !removed.is_empty() {
            (Bump::Major, format!("{id} removes exported {}", some(&removed)))
        } else if !added.is_empty() {
            (Bump::Minor, format!("{id} adds exported {}", some(&added)))
        } else if matches!(ticket.kind, TicketType::Feature | TicketType::Contract) {
            (Bump::Minor, format!("{id} is a {}", ticket.kind))
        } else {
            continue;
        };
        bump = bump.max(needs);
        reasons.push(reason);
    }
    if reasons.is_empty() {
        reasons.push("fixes and chores only".into());
    }
    (bump, reasons)
}

/// `None` when `current` is no version.
pub fn next_version(current: &str, bump: Bump) -> Option<String> {
    let parts = re!(r"^v?(\d+)\.(\d+)\.(\d+)").captures(js::trim(current))?;
    let number = |at: usize| parts[at].parse::<u64>().ok();
    let (major, minor, patch) = (number(1)?, number(2)?, number(3)?);
    let (major, minor, patch) = match bump {
        Bump::Major if major > 0 => (major.checked_add(1)?, 0, 0),
        Bump::Major | Bump::Minor => (major, minor.checked_add(1)?, 0),
        Bump::Patch => (major, minor, patch.checked_add(1)?),
    };
    Some(format!("{major}.{minor}.{patch}"))
}

/// The version in `package.json`, or in `Cargo.toml`, and the name of that file.
pub fn workspace_version(dir: &Path) -> Option<(String, &'static str)> {
    let read = |name: &str| match fs::read_to_string(dir.join(name)) {
        Ok(text) => Some(text),
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                LOG.warn(format_args!("{name} cannot be read: {error}"));
            }
            None
        }
    };
    let package = read("package.json").and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(version) = package.as_ref().and_then(|package| package.get("version")?.as_str()) {
        return Some((version.into(), "package.json"));
    }
    let manifest = read("Cargo.toml")?;
    let package = manifest.split_once("[package]")?.1.split("\n[").next()?;
    let version = re!(r#"(?m)^\s*version\s*=\s*"([^"]+)""#).captures(package)?;
    Some((version[1].to_string(), "Cargo.toml"))
}

fn one_line(text: &str) -> String {
    js::trim(&re!(r"\s+").replace_all(text, " ")).into()
}

/// What the entry of a release is made of.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub version: &'a str,
    pub date: &'a str,
    pub tickets: &'a [Ticket],
    pub adrs: &'a [Rfc],
    pub notes: Option<&'a ReleaseNotes>,
}

pub fn changelog_entry(entry: &Entry) -> String {
    let Entry { version, date, tickets, adrs, notes } = *entry;
    let mut lines = vec![format!("## {version} ({date})"), String::new()];
    if let Some(notes) = notes {
        if !notes.summary.is_empty() {
            lines.extend([one_line(&notes.summary), String::new()]);
        }
        if !notes.highlights.is_empty() {
            lines.extend(notes.highlights.iter().map(|highlight| format!("- {}", one_line(highlight))));
            lines.push(String::new());
        }
    }
    let group_of = |ticket: &Ticket| match ticket.kind {
        TicketType::Feature | TicketType::Contract => "Features",
        TicketType::Bug | TicketType::Incident => "Fixes",
        TicketType::Docs => "Docs",
        _ => "Other",
    };
    let mut tickets: Vec<&Ticket> = tickets.iter().collect();
    tickets.sort_by(|a, b| compare_ids(&a.id, &b.id));
    let of_group = |group: &str| {
        tickets.iter().filter(|ticket| group_of(ticket) == group).map(|ticket| format!("- {} ({})", one_line(&ticket.title), ticket.id)).collect()
    };
    let mut groups: Vec<(&str, Vec<String>)> = ["Features", "Fixes", "Docs", "Other"].map(|group| (group, of_group(group))).into();
    let decision = |rfc: &Rfc| {
        let number = rfc.adr_number.map(|number| format!("ADR {number}: ")).unwrap_or_default();
        format!("- {number}{} ({})", one_line(&rfc.title), rfc.id)
    };
    groups.push(("Decisions", adrs.iter().map(decision).collect()));
    for (title, items) in groups.into_iter().filter(|(_, items)| !items.is_empty()) {
        lines.extend([format!("### {title}"), String::new()]);
        lines.extend(items);
        lines.push(String::new());
    }
    format!("{}\n", lines.join("\n").trim_end())
}

/// The changelog with a new entry below its heading, which is added when there is none.
pub fn changelog_with(existing: &str, entry: &str) -> String {
    let body = existing.strip_prefix('\u{feff}').unwrap_or(existing);
    if js::trim(body).is_empty() {
        return format!("# Changelog\n\n{entry}");
    }
    match re!(r"^# [^\n]*\n+").find(body) {
        Some(heading) => format!("{}{entry}\n{}", heading.as_str(), &body[heading.end()..]),
        None => format!("# Changelog\n\n{entry}\n{body}"),
    }
}

/// The tickets that landed and are in no release that the CEO approved.
pub fn unreleased_tickets(office: &Office) -> Result<Vec<Ticket>> {
    let mut released = HashSet::new();
    for decision in office.store.all::<DecisionRequest>()? {
        let is_approved = decision.state == DecisionState::Answered && decision.answer.is_some_and(|answer| answer.option_id.as_deref() == Some("approve"));
        let Some(effect) = decision.effect.filter(|effect| is_approved && effect.kind == DecisionEffectKind::ReleaseTag) else { continue };
        let ids = effect.data.and_then(|mut data| data.swap_remove("tickets")).unwrap_or_default();
        released.extend(ids.split(',').map(|id| js::trim(id).to_string()));
    }
    let mut tickets = office.store.all::<Ticket>()?;
    tickets.retain(|ticket| ticket.state.is_landed() && !released.contains(&ticket.id));
    tickets.sort_by(|a, b| compare_ids(&a.id, &b.id));
    Ok(tickets)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Release {
    /// Why nothing is asked.
    Skipped(String),
    Proposed {
        decision: Box<DecisionRequest>,
        version: String,
        bump: Bump,
        reasons: Vec<String>,
        changelog: String,
    },
}

/// Asks the CEO to release what has landed (`runReleaseRitual`). One question waits at a time.
pub async fn propose(office: &Office, runner: Option<&dyn SeatRunner>, workspace: &Path) -> Result<Release> {
    let skipped = |why: &str| Ok(Release::Skipped(why.into()));
    let is_release = |decision: &DecisionRequest| decision.effect.as_ref().is_some_and(|effect| effect.kind == DecisionEffectKind::ReleaseTag);
    if office.store.in_states::<DecisionRequest>(&[DecisionState::Open.as_str()])?.iter().any(is_release) {
        return skipped("a release proposal is already waiting for the CEO");
    }
    let tickets = unreleased_tickets(office)?;
    if tickets.is_empty() {
        return skipped("nothing landed since the last release");
    }
    let Some((current, _)) = workspace_version(workspace) else { return skipped("no version found (package.json or Cargo.toml)") };
    let landed = office.store.in_states::<ChangeRequest>(&["landed"])?;
    let patch_of = |ticket: &Ticket| landed.iter().find(|change| change.ticket_id == ticket.id).and_then(ChangeRequest::read_patch);
    let items: Vec<(Ticket, Option<String>)> = tickets.iter().map(|ticket| (ticket.clone(), patch_of(ticket))).collect();
    let (bump, reasons) = propose_bump(&items);
    let Some(version) = next_version(&current, bump) else { return skipped(&format!("version {current} is not semver")) };
    let mut adrs = office.store.in_states::<Rfc>(&[RfcState::Approved.as_str()])?;
    let is_about = |rfc: &Rfc, ticket: &Ticket| rfc.ticket_id.as_ref() == Some(&ticket.id) || (rfc.epic_id.is_some() && rfc.epic_id == ticket.epic_id);
    adrs.retain(|rfc| tickets.iter().any(|ticket| is_about(rfc, ticket)));

    let from = office.first_of(&[OrgRole::Release, OrgRole::HeadOfEngineering]).map_or("head-of-engineering", |seat| seat.id()).to_string();
    let notes = match (runner, office.first_with_role(OrgRole::Release)) {
        (Some(runner), Some(_)) => {
            let line = |ticket: &Ticket| format!("{} [{}] {}", ticket.id, ticket.kind, ticket.title);
            let mut sections = vec![
                Section::new(format!("Landed since {current}"), tickets.iter().map(line).collect::<Vec<_>>().join("\n")),
                Section::new(format!("Proposed {version} ({bump})"), reasons.join("\n")),
            ];
            if !adrs.is_empty() {
                let line = |rfc: &Rfc| format!("{} {}: {}", rfc.id, rfc.title, rfc.decision.as_deref().unwrap_or_default());
                sections.push(Section::new("Decisions", adrs.iter().map(line).collect::<Vec<_>>().join("\n")));
            }
            let task =
                format!("Write the release notes for {version}: a short summary for users and up to 8 highlights. Do not invent changes that are not listed.");
            let request = SeatRequest { sections, max_steps: Some(4), ..SeatRequest::new(&*from, OutputKind::ReleaseNotes, task) };
            match runner.run(request).await {
                Ok(session) => match session.output {
                    SeatOutput::ReleaseNotes(notes) => Some(notes),
                    _ => None,
                },
                Err(error) if error.is::<Stopped>() => return Err(error),
                Err(error) => {
                    LOG.warn(format_args!("no release notes for {version}: {error:#}"));
                    None
                }
            }
        }
        _ => None,
    };
    let date = &js::iso_string(office.store.now())[..10];
    let changelog = changelog_entry(&Entry { version: &version, date, tickets: &tickets, adrs: &adrs, notes: notes.as_ref() });
    let tag = format!("v{version}");
    let ids: Vec<&str> = tickets.iter().map(|ticket| ticket.id.as_str()).collect();
    let data = [
        ("version", version.as_str(), 16_000),
        ("changelog", &changelog, 16_000),
        ("tickets", &ids.join(","), 16_000),
        ("reasons", &reasons.join("\n"), 4_000),
    ];
    let data: IndexMap<String, String> = data.into_iter().map(|(name, text, most)| (name.to_string(), js::truncate(text, most).to_string())).collect();
    let consequence = format!("Adds the entry to CHANGELOG.md, commits that file, and creates the local tag {tag}. Nothing is pushed.\n\n{changelog}");
    let proposal = Proposal {
        from: &from,
        question: format!("Release {tag} ({bump} from {current}): {} ticket(s). Tag it?", tickets.len()),
        approve: (format!("Tag {tag}"), Some(consequence)),
        decline: ("Not now", Some("The tickets stay unreleased; the next epic proposes again.")),
        advice: None,
        blocking: Vec::new(),
        effect: DecisionEffect { kind: DecisionEffectKind::ReleaseTag, target: tag.clone(), data: Some(data) },
    };
    let decision = Box::new(office.propose(proposal, &format!("release {tag}"))?);
    Ok(Release::Proposed { decision, version, bump, reasons, changelog })
}

/// `git` in the user's repository, with the hooks of the user: it is their commit.
async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = knox_util::git::command(dir);
    command.args(args);
    let name = format!("git {}", args.first().unwrap_or(&""));
    Ok(String::from_utf8_lossy(&output_of(command, &name, GIT_TIMEOUT).await?).into_owned())
}

/// Does what the CEO approved (`release.tag`): the entry in the changelog, a commit of that file alone, and a tag. It never pushes. It goes on
/// to its end when nobody waits for it.
pub async fn tag(workspace: &Path, editor: &dyn Ide, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let name = effect.target.clone();
    let entry = effect.data.as_ref().and_then(|data| data.get("changelog")).filter(|entry| !entry.is_empty());
    let entry = entry.filter(|_| re!(r"^v\d+\.\d+\.\d+$").is_match(&name)).context("the proposal carries no valid tag or changelog")?.clone();
    let file = place(workspace, CHANGELOG)?;
    let open = editor.open_document_text(&uri::from_path(&file)).await?;
    let dir = workspace.to_path_buf();
    tokio::spawn(async move {
        let is_taken = git(&dir, &["for-each-ref", "--count=1", &format!("refs/tags/{name}")]).await.context("git failed")?;
        ensure!(is_taken.is_empty(), "tag {name} already exists");
        let edits = git(&dir, &["--no-optional-locks", "status", "--porcelain", "--", CHANGELOG]).await.context("git status failed")?;
        let before = match fs::read(&file) {
            Ok(bytes) => Some(String::from_utf8(bytes).ok().context("CHANGELOG.md is not UTF-8 text")?),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error).context("CHANGELOG.md cannot be read"),
        };
        if !js::trim(&edits).is_empty() || open.is_some_and(|text| Some(text) != before) {
            bail!("CHANGELOG.md has uncommitted edits; commit or discard them, then approve again");
        }
        let message = format!("Release {name}\n\n{entry}");
        let commit = async {
            fs::write(&file, changelog_with(before.as_deref().unwrap_or_default(), &entry))?;
            git(&dir, &["add", "--", CHANGELOG]).await?;
            git(&dir, &["commit", "--only", "--cleanup=whitespace", "-m", &message, "--", CHANGELOG]).await
        };
        if let Err(error) = commit.await {
            match &before {
                Some(text) => fs::write(&file, text).context("CHANGELOG.md is not as it was; the last commit has it")?,
                None => fs::remove_file(&file)?,
            }
            if let Err(error) = git(&dir, &["reset", "-q", "--", CHANGELOG]).await {
                LOG.warn(format_args!("CHANGELOG.md stays in the index: {error:#}"));
            }
            bail!("commit failed: {error:#}");
        }
        // Without the mode, git takes the headings for comments.
        git(&dir, &["tag", "--cleanup=whitespace", "-a", "-m", &message, &name]).await.context("committed CHANGELOG.md, but tagging failed")?;
        Ok(EffectOutcome { message: format!("Tagged {name} (local, not pushed)."), changed: Vec::new() })
    })
    .await?
}

#[cfg(test)]
mod tests;
