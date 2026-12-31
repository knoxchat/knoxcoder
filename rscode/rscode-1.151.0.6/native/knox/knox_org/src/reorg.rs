// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Changes to the organisation that the records suggest (`reorg.ts`, ORG-143): Conway's law in reverse. Code counts who lands where and
//! how long tickets wait for a review, and proposes a new `org.yaml` to the CEO:
//!
//! - A folder gets the team that wrote most of its landed changes, when another team or nobody owns it.
//! - A team whose tickets wait much longer for a review than the others gets a second reviewer.
//!
//! [`review`] only files the decision. [`apply_org_change`] writes the file after a yes, if it is still the one that the proposal was about,
//! if the new organisation is a valid one, and if it takes away no protection.

use crate::board::EffectOutcome;
use crate::chart::{Key, OrgChart, OrgYaml, WORKSPACE_ORG_YAML};
use crate::charter::{Charter, CharterOrigin, CharterSet, WORKSPACE_ROLES_DIR};
use crate::department::{Office, Proposal};
use crate::org_files::{OrgFiles, short_hash};
use crate::ownership::OwnershipMap;
use crate::scorecard::{Move, TrackRecord, round_to};
use crate::types::*;
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use knox_brain::recipes::merge3::unified;
use knox_util::js;
use serde_json::json;
use std::collections::{HashMap, HashSet};

/// A folder with fewer landings says nothing about its team.
const MIN_LANDINGS: usize = 5;
/// The share of the landings that one team must have written.
const SHARE: f64 = 0.7;
/// A team waits too long above so many times the median of all.
const WAIT_FACTOR: f64 = 2.0;
/// A team with fewer reviewed tickets says nothing about its reviews.
const MIN_TICKETS: usize = 4;
/// The most that a decision can carry of one text.
pub(crate) const MAX_CARRIED: usize = 16_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrgEdit {
    /// `glob` gets a new team, and is no longer one of `from`.
    MoveOwnership {
        team: String,
        glob: String,
        from: Option<String>,
    },
    AddReviewer {
        team: String,
        seat: String,
    },
}

/// An edit that the records suggest, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub edit: OrgEdit,
    pub evidence: String,
    /// The changes or tickets that show it.
    pub cites: Vec<String>,
}

/// `src/api` for `src/api/x/y.ts`, and nothing for a file at the top.
fn folder_of(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts[..] {
        [] | [_] => None,
        [folder, _] => Some(folder.into()),
        [folder, inner, ..] => Some(format!("{folder}/{inner}")),
    }
}

/// How long a ticket was in review in total; `None` when no review of it ended.
fn review_wait(moves: &[Move]) -> Option<i64> {
    let ended = moves.windows(2).filter(|pair| pair[0].state == TicketState::InReview);
    ended.map(|pair| pair[1].at - pair[0].at).reduce(|total, wait| total + wait)
}

fn median(mut values: Vec<i64>) -> f64 {
    values.sort_unstable();
    let middle = values.len() / 2;
    match (values.get(middle), values.len() % 2) {
        (None, _) => 0.0,
        (Some(value), 1) => *value as f64,
        (Some(value), _) => (values[middle - 1] + value) as f64 / 2.0,
    }
}

fn first_ten<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    ids.into_iter().take(10).map(str::to_string).collect()
}

fn moved_folders(ownership: &OwnershipMap, team_of: &HashMap<&str, &str>, changes: &[ChangeRequest]) -> Vec<Suggestion> {
    #[derive(Default)]
    struct Folder<'a> {
        landings: usize,
        by_team: IndexMap<&'a str, Vec<&'a str>>,
    }
    let mut folders: HashMap<String, Folder> = HashMap::new();
    for change in changes.iter().filter(|change| change.state == ChangeRequestState::Landed) {
        for folder in change.diffstat.keys().filter_map(|path| folder_of(path)).collect::<HashSet<_>>() {
            let folder = folders.entry(folder).or_default();
            folder.landings += 1;
            if let Some(team) = team_of.get(change.author.as_str()) {
                folder.by_team.entry(team).or_default().push(&change.id);
            }
        }
    }
    let mut folders: Vec<_> = folders.into_iter().filter(|(_, folder)| folder.landings >= MIN_LANDINGS).collect();
    folders.sort_by(|a, b| js::locale_compare(&a.0, &b.0));
    let suggest = |(path, folder): (String, Folder)| {
        let most = |a: &(&str, Vec<&str>), b: &(&str, Vec<&str>)| a.1.len().cmp(&b.1.len()).then_with(|| js::locale_compare(b.0, a.0));
        let (team, landed) = folder.by_team.into_iter().max_by(most)?;
        let owner = ownership.declared_by(&format!("{path}/x"));
        if (landed.len() as f64) < SHARE * folder.landings as f64 || owner.is_some_and(|(owner, _)| owner == team) {
            return None;
        }
        let now = owner.map_or("nobody owns it".into(), |(owner, glob)| format!("it is owned by {owner} ({glob})"));
        Some(Suggestion {
            edit: OrgEdit::MoveOwnership { team: team.into(), glob: format!("{path}/**"), from: owner.map(|(owner, _)| owner.into()) },
            evidence: format!("{} of {} landed changes in {path}/ came from team {team}; {now}", landed.len(), folder.landings),
            cites: first_ten(landed),
        })
    };
    folders.into_iter().filter_map(suggest).collect()
}

fn slow_reviews(chart: &OrgChart, team_of: &HashMap<&str, &str>, record: &TrackRecord) -> Vec<Suggestion> {
    let of_all = median(record.moves.values().filter_map(|moves| review_wait(moves)).collect());
    let suggest = |team: &Team| {
        let of_team = |ticket: &&Ticket| ticket.assignee.as_deref().and_then(|seat| team_of.get(seat)) == Some(&team.id.as_str());
        let waits = record.tickets.iter().filter(of_team).filter_map(|ticket| Some((ticket.id.as_str(), review_wait(record.moves_of(&ticket.id))?)));
        let (ids, waits): (Vec<&str>, Vec<i64>) = waits.unzip();
        let wait = median(waits);
        let mut leads = chart.seats.iter().filter(|seat| seat.seat.team.as_ref() == Some(&team.id) && seat.role() == OrgRole::TechLead);
        let (Some(lead), None) = (leads.next(), leads.next()) else { return None };
        if ids.len() < MIN_TICKETS || of_all <= 0.0 || wait <= WAIT_FACTOR * of_all {
            return None;
        }
        Some(Suggestion {
            edit: OrgEdit::AddReviewer { team: team.id.clone(), seat: format!("{}-{}-2", lead.charter.name, team.id) },
            evidence: format!(
                "team {}'s median review wait is {} min over {} tickets, {}× the org median; it has one reviewer ({})",
                team.id,
                js::round(wait / 60_000.0),
                ids.len(),
                round_to(wait / of_all, 10.0),
                lead.id()
            ),
            cites: first_ten(ids),
        })
    };
    chart.teams.iter().filter_map(suggest).collect()
}

/// What the records say about the organisation (`proposeReorg`).
pub fn suggest(chart: &OrgChart, ownership: &OwnershipMap, record: &TrackRecord) -> Vec<Suggestion> {
    let team_of = chart.seats.iter().filter_map(|seat| Some((seat.id(), seat.seat.team.as_deref()?))).collect();
    [moved_folders(ownership, &team_of, &record.changes), slow_reviews(chart, &team_of, record)].concat()
}

/// The file with its teams and seats written out, or a new one for a chart without a file.
pub(crate) fn written_out(chart: &OrgChart, current: Option<&str>) -> Result<OrgYaml> {
    let Some(current) = current else { return OrgYaml::of_chart(chart) };
    let mut file = OrgYaml::parse(Some(current))?;
    file.write_out("teams", chart.team_specs())?;
    file.write_out("seats", chart.preset.spec().seats)?;
    Ok(file)
}

/// The new text of `org.yaml`, with its comments (`applyReorg`).
pub fn edited<'a>(chart: &OrgChart, current: Option<&str>, edits: impl IntoIterator<Item = &'a OrgEdit>) -> Result<String> {
    let mut file = written_out(chart, current)?;
    for edit in edits {
        let (OrgEdit::MoveOwnership { team, .. } | OrgEdit::AddReviewer { team, .. }) = edit;
        let Some(row) = file.row_of("teams", team) else { continue };
        match edit {
            OrgEdit::MoveOwnership { glob, from, .. } => {
                let owns = [Key::Name("teams"), Key::Index(row), Key::Name("owns")];
                if file.position(&owns, glob).is_none() {
                    file.add(&owns, &json!(glob))?;
                }
                // With the same glob in both teams, neither would clearly own it.
                if let Some(row) = from.as_ref().and_then(|from| file.row_of("teams", from)) {
                    let owns = [Key::Name("teams"), Key::Index(row), Key::Name("owns")];
                    while let Some(at) = file.position(&owns, glob) {
                        file.unset(&[owns.as_slice(), &[Key::Index(at)]].concat());
                    }
                }
            }
            OrgEdit::AddReviewer { seat, .. } => {
                let lead = file.get(&[Key::Name("teams"), Key::Index(row), Key::Name("lead")]).and_then(|lead| chart.seat(lead.as_str()?));
                let charter = lead.map_or("tech-lead", |lead| &lead.charter.name);
                file.add(&[Key::Name("seats")], &json!({ "id": seat, "charter": charter, "team": team }))?;
            }
        }
    }
    file.to_text()
}

/// What a look at the records led to (`ReorgReviewResult`).
#[derive(Clone, Debug, PartialEq)]
pub struct ReorgReview {
    pub suggestions: Vec<Suggestion>,
    /// The question to the CEO, or why there is none.
    pub decision: Result<DecisionRequest, String>,
}

/// The decisions about an effect of this kind.
pub(crate) fn decisions_about(office: &Office, kind: DecisionEffectKind) -> Result<Vec<DecisionRequest>> {
    let mut decisions: Vec<DecisionRequest> = office.store.all()?;
    decisions.retain(|decision| decision.effect.as_ref().is_some_and(|effect| effect.kind == kind));
    Ok(decisions)
}

pub(crate) fn has_hash(decision: &DecisionRequest, hash: &str) -> bool {
    let data = decision.effect.as_ref().and_then(|effect| effect.data.as_ref());
    data.and_then(|data| data.get("hash")).is_some_and(|known| known == hash)
}

/// The Head of Engineering, for what code asks in their name.
pub(crate) fn head(office: &Office) -> &str {
    office.first_with_role(OrgRole::HeadOfEngineering).map_or("head-of-engineering", |head| head.id())
}

/// Asks the CEO about a new `org.yaml` when the records suggest one (`runReorgReview`). There is one open question at a time, and a text that
/// the CEO has answered is not proposed again.
pub fn review(office: &Office, files: &OrgFiles) -> Result<ReorgReview> {
    let suggestions = suggest(&office.chart, office.env.ownership(), &TrackRecord::load(&office.store)?);
    let decision = propose(office, files, &suggestions)?;
    Ok(ReorgReview { suggestions, decision })
}

fn propose(office: &Office, files: &OrgFiles, suggestions: &[Suggestion]) -> Result<Result<DecisionRequest, String>> {
    if suggestions.is_empty() {
        return Ok(Err("the record supports no change".into()));
    }
    let earlier = decisions_about(office, DecisionEffectKind::OrgChange)?;
    if earlier.iter().any(|decision| decision.state == DecisionState::Open) {
        return Ok(Err("a reorg proposal is already open".into()));
    }
    let before = files.read_org_yaml()?;
    let after = edited(&office.chart, before.as_deref(), suggestions.iter().map(|suggestion| &suggestion.edit))?;
    let before_text = before.as_deref().unwrap_or_default();
    if before.as_ref() == Some(&after) {
        return Ok(Err("org.yaml already says this".into()));
    }
    // A text that is cut would be written cut.
    if [before_text, &after].iter().any(|text| js::len(text) > MAX_CARRIED) {
        return Ok(Err("org.yaml is too long for a proposal".into()));
    }
    let hash = short_hash(&after);
    if earlier.iter().any(|decision| has_hash(decision, &hash)) {
        return Ok(Err("the CEO already answered this proposal".into()));
    }
    let titles = suggestions.iter().map(|suggestion| match &suggestion.edit {
        OrgEdit::MoveOwnership { team, glob, .. } => format!("{glob} → team {team}"),
        OrgEdit::AddReviewer { team, .. } => format!("a second reviewer for team {team}"),
    });
    let evidence = suggestions.iter().map(|suggestion| format!("- {} ({})\n", suggestion.evidence, suggestion.cites.join(", ")));
    let proposal = Proposal {
        from: head(office),
        question: format!("Reorg: {}?", titles.collect::<Vec<_>>().join("; ")),
        approve: (
            "Apply the change to org.yaml".into(),
            Some(evidence.collect::<String>() + "\n" + &unified(WORKSPACE_ORG_YAML, before.as_deref(), Some(&after), 80)),
        ),
        decline: ("Keep the org as it is", None),
        advice: None,
        blocking: Vec::new(),
        effect: DecisionEffect {
            kind: DecisionEffectKind::OrgChange,
            target: WORKSPACE_ORG_YAML.into(),
            data: Some([("content", after.as_str()), ("before", before_text), ("hash", &hash)].map(|(key, text)| (key.into(), text.into())).into()),
        },
    };
    office.propose(proposal, "reorg proposal").map(Ok)
}

/// Why a new organisation may not replace the old one, although the CEO said yes.
pub fn org_change_refusal(before: &OrgChart, after: &OrgChart) -> Option<String> {
    let dropped: Vec<&str> = before.risky_paths.iter().filter(|path| !after.risky_paths.contains(path)).map(String::as_str).collect();
    if !dropped.is_empty() {
        return Some(format!("it removes risky paths ({})", dropped.join(", ")));
    }
    if before.dependencies != after.dependencies {
        return Some("it changes the dependency policy".into());
    }
    if before.worktree != after.worktree || before.epic_tokens != after.epic_tokens {
        return Some("it changes the worktree setup or the epic budget".into());
    }
    let changed = after.seats.iter().find_map(|seat| Some((seat, before.seat(seat.id())?)).filter(|(seat, was)| seat.role() != was.role()));
    changed.map(|(seat, was)| format!("seat {} changes role ({} → {})", seat.id(), was.role(), seat.role()))
}

/// The charter with `status: active`; `None` when it is not a candidate.
pub(crate) fn promoted(charter: &str) -> Option<String> {
    let candidate = re!(r"(?m)^status:\s*candidate\s*$");
    candidate.is_match(charter).then(|| candidate.replace(charter, "status: active").into_owned())
}

/// A promotion changes the status of a charter and nothing else (ORG-142).
pub fn promotion_refusal(before: &str, after: &str) -> Option<&'static str> {
    match promoted(before) {
        None => Some("the charter is not a candidate"),
        Some(promoted) if promoted != after => Some("the promotion changes more than the charter's status"),
        Some(_) => None,
    }
}

/// The name, the new text and the charter of a promotion that a decision carries.
fn promotion<'a>(files: &OrgFiles, data: &'a IndexMap<String, String>) -> Result<Option<(&'a str, &'a str, Charter)>> {
    let Some(name) = data.get("promote").filter(|name| !name.is_empty()) else { return Ok(None) };
    let (Some(now), Some(after)) = (files.read_charter(name)?, data.get("charter")) else { bail!("no candidate charter {name} to promote") };
    ensure!(data.get("charterBefore") == Some(&now), "{name} changed since the bench run; run the bench again");
    if let Some(refusal) = promotion_refusal(&now, after) {
        bail!("refused: {refusal}");
    }
    let charter = Charter::parse(after, &format!("{WORKSPACE_ROLES_DIR}/{name}.md"), CharterOrigin::Workspace);
    let charter = charter.ok().filter(|charter| !charter.candidate && charter.name == *name).context("the promoted charter does not parse as active")?;
    Ok(Some((name, after, charter)))
}

/// Applies an `org.change` that the CEO approved (`registerOrgChange`). `charters` are those of the workspace. An error means that nothing
/// was written.
pub fn apply_org_change(office: &Office, files: &OrgFiles, charters: &CharterSet, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let data = effect.data.as_ref().filter(|data| data.get("content").is_some_and(|content| !content.is_empty()));
    let data = data.context("the proposal carries no org.yaml")?;
    let current = files.read_org_yaml()?.unwrap_or_default();
    let before = data.get("before").map(String::as_str).unwrap_or_default();
    ensure!(before == current, "{WORKSPACE_ORG_YAML} changed since the proposal; it will be proposed again if the record still supports it");
    let promotion = promotion(files, data)?;
    let mut charters = charters.clone();
    if let Some((name, _, charter)) = &promotion {
        charters.charters.insert((*name).into(), charter.clone());
    }
    let content = &data["content"];
    let (chart, _) = OrgChart::of_yaml(content, WORKSPACE_ORG_YAML, &charters, office.chart.preset).map_err(|errors| {
        let errors: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        anyhow::anyhow!("the new org does not build: {}", errors.join("; "))
    })?;
    if let Some(refusal) = org_change_refusal(&office.chart, &chart) {
        bail!("refused: {refusal}");
    }
    // The charter goes first: an active one without a seat does nothing, but a seat of a candidate is a warning.
    let promoted =
        promotion.map(|(name, text, _)| Ok::<_, anyhow::Error>(format!("; {name} is active ({})", files.write_charter(name, text)?.display()))).transpose()?;
    let file = files.write_org_yaml(content)?;
    Ok(EffectOutcome { message: format!("Org updated: {}{}", file.display(), promoted.unwrap_or_default()), changed: Vec::new() })
}

#[cfg(test)]
pub(crate) mod tests;
