// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings tab of the Department (`orgConfig.ts`, ORG-170): what the person at the editor sees of the organisation, and changes.
//!
//! It works while the Department is off, so nothing here opens the store (contract I-11) but [`insights`]. An edit names the text that it
//! was made on, so one that was made elsewhere meanwhile is not lost, and it is written only when the whole file is then a valid organisation.
//! These are edits of the CEO. A seat cannot send them, so the Department still never edits its own rules (contract I-5).

use crate::TEXTS;
use crate::budget::spent;
use crate::chart::{
    DEFAULT_EPIC_TOKENS, HEADCOUNT_CAPS, Headcount, Key, OrgChart, OrgFile, OrgPreset, OrgYaml, PresetSetting, WORKSPACE_ORG_YAML, effective_preset,
    parse_org_yaml,
};
use crate::charter::{Charter, CharterOrigin, CharterSet, CustomAgent, WORKSPACE_ROLES_DIR, shipped_text};
use crate::department::Office;
use crate::dependencies::DependencyPolicy;
use crate::org_files::{OrgFiles, short_hash};
use crate::preflight::repo_problem;
use crate::roadmap::{active, epics_of};
use crate::scorecard::{Rate, TrackRecord};
use crate::store::{org_root, store_path};
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail, ensure};
use knox_types::ConfigValidationError;
use knox_types::ide::Ide;
use knox_types::protocol::org::*;
use knox_util::{js, uri};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

/// The settings of `org.yaml` that this page may edit. `version` is fixed.
const EDITABLE: &[&str] = &["preset", "headcount", "worktree", "budget", "models", "riskyPaths", "dependencies", "teams", "seats"];
const MAX_OPS: usize = 50;

/// What an edit names the text by that it was made on; empty for no file.
pub fn text_hash(text: Option<&str>) -> String {
    text.map(short_hash).unwrap_or_default()
}

fn key_of(value: &Value) -> Option<Key<'_>> {
    match value {
        Value::String(name) if re!(r"^[a-z][A-Za-z-]{0,31}$").is_match(name) => Some(Key::Name(name)),
        Value::Number(index) => index.as_u64().filter(|index| *index < 1_000).map(|index| Key::Index(index as usize)),
        _ => None,
    }
}

/// The steps to an editable setting, from an untrusted request.
fn path_of(path: &[Value]) -> Result<Vec<Key<'_>>> {
    let is_editable = path.first().and_then(Value::as_str).is_some_and(|key| EDITABLE.contains(&key));
    let keys: Option<Vec<Key>> = path.iter().map(key_of).collect();
    keys.filter(|keys| is_editable && keys.len() <= 4).with_context(|| TEXTS.t("org.notEditable"))
}

fn messages(errors: &[ConfigValidationError]) -> Vec<String> {
    errors.iter().map(|error| error.message.clone()).collect()
}

/// The text with the edits, or why it would not be a valid organisation (`editOrgYaml`). `preset` applies when the file names none.
pub fn edit(current: Option<&str>, ops: &[OrgConfigOp], charters: &CharterSet, preset: OrgPreset) -> Result<String> {
    ensure!(ops.len() <= MAX_OPS, TEXTS.t("org.tooManyChanges"));
    let mut file = OrgYaml::parse(current)?;
    for op in ops {
        let (OrgConfigOp::Set { path, .. } | OrgConfigOp::Add { path, .. } | OrgConfigOp::Unset { path }) = op;
        let keys = path_of(path)?;
        if let Key::Name(list @ ("teams" | "seats")) = keys[0]
            && (keys.len() > 1 || matches!(op, OrgConfigOp::Add { .. }))
            && !file.has_list(list)
        {
            // The rows of the preset are written out, and the preset is fixed, because they came from it.
            let named = file.get(&[Key::Name("preset")]).and_then(|preset| OrgPreset::parse(preset.as_str()?));
            let preset = named.unwrap_or(preset);
            file.set(&[Key::Name("preset")], &preset.as_str().into())?;
            match list {
                "teams" => file.write_out(list, preset.spec().teams)?,
                _ => file.write_out(list, preset.spec().seats)?,
            }
        }
        match op {
            OrgConfigOp::Set { value, .. } => file.set(&keys, value)?,
            OrgConfigOp::Add { value, .. } => file.add(&keys, value)?,
            OrgConfigOp::Unset { .. } => file.unset(&keys),
        }
    }
    let text = file.to_text()?;
    let built = OrgChart::of_yaml(&text, WORKSPACE_ORG_YAML, charters, preset);
    built.map_err(|errors| anyhow!(messages(&errors).join("\n")))?;
    Ok(text)
}

/// The page works on the first folder of the workspace.
async fn files_of(ide: &dyn Ide) -> Option<OrgFiles> {
    let dir = ide.workspace_dirs().await.unwrap_or_default().into_iter().next()?;
    Some(OrgFiles::new(uri::to_path(&dir)))
}

/// Where the user can open a charter.
fn uri_of(source: &str) -> String {
    if source.contains("://") || shipped_text(source).is_some() { source.into() } else { uri::from_path(&PathBuf::from(source)) }
}

fn headcount(of: Headcount) -> OrgHeadcount {
    let number = |number| u32::try_from(number).unwrap_or(u32::MAX);
    OrgHeadcount { seats_in_flight: number(of.seats_in_flight), worktrees: number(of.worktrees), background: number(of.background) }
}

fn whole(number: i64) -> u64 {
    number.try_into().unwrap_or_default()
}

fn charter_view(charter: &Charter, chart: Option<&OrgChart>) -> OrgConfigCharter {
    let seats = chart.into_iter().flat_map(|chart| &chart.seats).filter(|seat| seat.charter.name == charter.name);
    OrgConfigCharter {
        name: charter.name.clone(),
        description: charter.description.clone(),
        role: charter.role.to_string(),
        tier: charter.tier.to_string(),
        readonly: charter.readonly,
        authority: charter.authority.iter().map(ToString::to_string).collect(),
        write_scope: charter.write_scope.clone(),
        model: charter.model.clone(),
        origin: charter.origin.to_string(),
        candidate: charter.candidate,
        uri: uri_of(&charter.source),
        seats: seats.map(|seat| seat.id().into()).collect(),
    }
}

/// What the page reads and writes: the workspace, the setting for the preset, and the agents that are charters, too.
pub struct OrgConfig<'a> {
    pub ide: &'a dyn Ide,
    pub preset: PresetSetting,
    pub agents: Vec<CustomAgent>,
}

impl OrgConfig<'_> {
    async fn charters(&self) -> CharterSet {
        CharterSet::load(self.ide, self.agents.clone()).await
    }

    /// The whole page, from the files (`readOrgConfig`).
    pub async fn read(&self) -> OrgConfigSnapshot {
        let files = files_of(self.ide).await;
        let base = self.charters().await;
        let preset = self.preset.resolve_for(self.ide).await;
        let mut errors = Vec::new();
        let text = files.as_ref().map(OrgFiles::read_org_yaml).transpose().map(Option::flatten).unwrap_or_else(|error| {
            errors.push(format!("{error:#}"));
            None
        });
        let value = text.as_deref().map(|text| parse_org_yaml(text, WORKSPACE_ORG_YAML)).transpose().unwrap_or_else(|problems| {
            errors.extend(messages(&problems));
            None
        });
        let effective = value.as_ref().map_or(preset, |value| effective_preset(value, preset));
        let charters = base.staffed_from(effective);
        // The page shows what the parts say, also when the whole is not valid.
        let file = value.as_ref().and_then(|value| OrgFile::parse(value, WORKSPACE_ORG_YAML).ok()).unwrap_or_default();
        let mut warnings = Vec::new();
        let mut chart = None;
        if errors.is_empty() {
            match OrgChart::of_yaml(text.as_deref().unwrap_or("version: 1"), WORKSPACE_ORG_YAML, &base, preset) {
                Ok((built, notes)) => {
                    warnings = messages(&notes);
                    chart = Some(built);
                }
                Err(problems) => errors = messages(&problems),
            }
        }
        warnings.extend(charters.errors.iter().chain(&charters.warnings).map(|note| format!("{}: {}", note.source, note.message)));
        let mut roles: Vec<OrgConfigCharter> = charters.charters.values().map(|charter| charter_view(charter, chart.as_ref())).collect();
        roles.sort_by(|a, b| js::locale_compare(&a.name, &b.name));
        let root = files.as_ref().map(|files| files.root().to_string_lossy().to_string());
        let (builtin, defaults) = (effective.spec(), DependencyPolicy::default());
        OrgConfigSnapshot {
            problem: match &files {
                Some(files) => repo_problem(files.root()).await,
                None => None,
            },
            file: OrgConfigFile {
                path: WORKSPACE_ORG_YAML.into(),
                uri: files.as_ref().map(|files| uri::from_path(&files.org_yaml())),
                exists: text.is_some(),
                hash: text_hash(text.as_deref()),
            },
            errors,
            warnings,
            preset: effective.to_string(),
            file_preset: value.as_ref().and_then(|value| value["preset"].as_str()).map(str::to_string),
            headcount: headcount(file.headcount.resolve()),
            headcount_caps: headcount(HEADCOUNT_CAPS),
            epic_tokens: whole(file.budget.epic_tokens.unwrap_or(DEFAULT_EPIC_TOKENS)),
            worktree: OrgWorktreeConfig {
                setup: file.worktree.setup,
                link: file.worktree.link,
                link_dependencies: file.worktree.link_dependencies.unwrap_or(true),
                trees: file.worktree.trees.map(|trees| trees.to_string()),
            },
            risky_paths: file.risky_paths,
            builtin_risky_paths: builtin.risky_paths.into_iter().map(str::to_string).collect(),
            dependencies: OrgDependencyConfig {
                allow_licenses: file.dependencies.allow_licenses,
                deny_licenses: file.dependencies.deny_licenses,
                audit_npm: file.dependencies.audit.npm.unwrap_or(defaults.audit_npm),
                audit_cargo: file.dependencies.audit.cargo.unwrap_or(defaults.audit_cargo),
                builtin_allow: defaults.allow_licenses,
                builtin_deny: defaults.deny_licenses,
            },
            models: OrgModelConfig {
                low: file.models.low,
                mid: file.models.mid,
                top: file.models.top,
                pins: file.models.pins.into_iter().map(|(role, model)| (role.to_string(), model)).collect(),
            },
            teams_from_file: file.teams.is_some(),
            teams: file
                .teams
                .unwrap_or(builtin.teams)
                .into_iter()
                .map(|team| OrgConfigTeam { id: team.id, name: team.name, lead: team.lead, owns: team.owns })
                .collect(),
            seats_from_file: file.seats.is_some(),
            seats: file.seats.unwrap_or(builtin.seats).into_iter().map(Into::into).collect(),
            charters: roles,
            paths: OrgPaths {
                roles_dir: WORKSPACE_ROLES_DIR.into(),
                global_roles_dir: org_root().join("roles").to_string_lossy().into(),
                adr_dir: ".knoxcoder/org/adr".into(),
                state_dir: root.as_deref().and_then(|root| Some(store_path(root).ok()?.parent()?.to_string_lossy().into())),
            },
            workspace: root,
        }
    }

    /// Edits `org.yaml` (`writeOrgConfig`). `hash` is that of the text which the page read. Without edits it makes a missing file.
    pub async fn write(&self, hash: &str, ops: &[OrgConfigOp]) -> OrgConfigResult {
        let failed = |error: String, config| OrgConfigResult { ok: false, error: Some(error), config };
        let Some(files) = files_of(self.ide).await else { return failed(TEXTS.t("org.noFolder"), None) };
        let current = match files.read_org_yaml() {
            Ok(current) => current,
            Err(error) => return failed(format!("{error:#}"), None),
        };
        if hash != text_hash(current.as_deref()) {
            return failed(TEXTS.t_with("org.changedSince", &[("file", &WORKSPACE_ORG_YAML)]), Some(self.read().await));
        }
        let (charters, preset) = (self.charters().await, self.preset.resolve_for(self.ide).await);
        let written = edit(current.as_deref(), ops, &charters, preset).and_then(|text| {
            if current.as_ref() != Some(&text) {
                files.write_org_yaml(&text)?;
            }
            Ok(())
        });
        match written {
            Ok(()) => OrgConfigResult { ok: true, error: None, config: Some(self.read().await) },
            Err(error) => failed(format!("{error:#}"), None),
        }
    }

    /// Copies a charter into the workspace, where it comes before the original (`customizeCharter`). Never overwrites one.
    pub async fn customize(&self, name: &str) -> OrgCharterResult {
        match self.copy_charter(name).await {
            Ok(uri) => OrgCharterResult { ok: true, error: None, config: Some(self.read().await), uri: Some(uri) },
            Err(error) => OrgCharterResult { ok: false, error: Some(format!("{error:#}")), ..OrgCharterResult::default() },
        }
    }

    async fn copy_charter(&self, name: &str) -> Result<String> {
        let Some(files) = files_of(self.ide).await else { bail!(TEXTS.t("org.noFolder")) };
        let preset = self.preset.resolve_for(self.ide).await;
        let file = files.read_org_yaml()?.and_then(|text| parse_org_yaml(&text, WORKSPACE_ORG_YAML).ok());
        let charters = self.charters().await.staffed_from(file.map_or(preset, |file| effective_preset(&file, preset)));
        let charter = charters.charters.get(name).with_context(|| TEXTS.t("org.noSuchRole"))?;
        if matches!(charter.origin, CharterOrigin::Workspace | CharterOrigin::Legacy) {
            return Ok(uri_of(&charter.source));
        }
        Ok(uri::from_path(&files.create_charter(&charter.name, &charter.text()?)?))
    }
}

impl From<crate::chart::SeatSpec> for OrgConfigSeat {
    fn from(seat: crate::chart::SeatSpec) -> Self {
        Self {
            id: seat.id,
            charter: seat.charter,
            team: seat.team,
            tier: seat.tier.map(|tier| tier.to_string()),
            model: seat.model,
            holder: if seat.holder == Holder::Human { OrgHolder::Human } else { OrgHolder::Agent },
            sla_hours: seat.sla_hours.map(|hours| hours as f64),
            budget_tokens: seat.budget_tokens.map(whole),
            on_demand: seat.on_demand,
            background: seat.background,
            count: seat.count,
        }
    }
}

/// The roadmap at work and how each seat did (`orgInsights`). Needs the store, so the Department is on.
pub fn insights(office: &Office) -> Result<OrgInsights> {
    let record = TrackRecord::load(&office.store)?;
    let rate = |rate: Rate| OrgRate { k: rate.k, n: rate.n };
    let card = |card: crate::scorecard::Scorecard| OrgScorecardView {
        seat: card.key,
        role: card.role.map_or("unknown", OrgRole::as_str).into(),
        tickets: card.tickets,
        sessions: card.spend.sessions,
        first_pass: rate(card.first_pass),
        red_oracle: rate(card.red_oracle),
        reopen: rate(card.reopened),
        reverts: card.reverts,
        bounces: card.bounces,
        tokens: whole(card.spend.tokens),
    };
    let scorecards = record.scorecards(&office.chart.seats).by_seat.into_iter().map(card).collect();
    let Some(roadmap) = active(office)? else { return Ok(OrgInsights { roadmap: None, scorecards }) };
    let epics: HashMap<String, EpicState> = office.store.all::<Epic>()?.into_iter().map(|epic| (epic.id, epic.state)).collect();
    let tokens = spent(&epics_of(&roadmap), &record.tickets, record.ledger.iter());
    let item = |item: &RoadmapItem| OrgRoadmapItem {
        id: item.id.clone(),
        title: item.title.clone(),
        milestone: roadmap.milestones.iter().find(|milestone| milestone.id == item.milestone).map_or(&item.milestone, |milestone| &milestone.title).clone(),
        epic_id: item.epic_id.clone(),
        state: match (item.skipped, &item.epic_id) {
            (Some(skipped), _) => skipped.to_string(),
            (None, Some(epic)) => epics.get(epic).copied().unwrap_or(EpicState::Open).to_string(),
            (None, None) => "planned".into(),
        },
    };
    let view = OrgRoadmapView {
        items: roadmap.items.iter().map(item).collect(),
        id: roadmap.id.clone(),
        title: roadmap.title.clone(),
        goal: roadmap.goal.clone(),
        start: roadmap.period.start,
        end: roadmap.period.end,
        budget_tokens: roadmap.budget.as_ref().and_then(|budget| budget.tokens).map(whole),
        spent_tokens: whole(tokens),
    };
    Ok(OrgInsights { roadmap: Some(view), scorecards })
}

#[cfg(test)]
mod tests;
