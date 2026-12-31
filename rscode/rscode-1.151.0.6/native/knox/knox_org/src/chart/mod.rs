// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The organisation of a workspace (ORG-007): teams, seats, owned and risky paths, and how many seats work at once.
//!
//! ```yaml
//! # .knoxcoder/org/org.yaml; without it the preset of `knoxchat.org.preset` applies
//! version: 1
//! preset: standard            # the base: solo, standard, systems, rust or auto
//! headcount: { seatsInFlight: 3, worktrees: 6, background: 2 }
//! riskyPaths: ["src/auth/**", ".github/**"]
//! teams:                      # instead of the teams of the preset
//!   - { id: backend, name: Backend, lead: backend-lead, owns: ["src/server/**"] }
//! seats:                      # instead of the seats of the preset
//!   - { id: backend-lead, charter: tech-lead, team: backend }
//!   - { charter: engineer, team: backend, count: 2 }   # engineer-1, engineer-2
//! ```
//!
//! Any problem means no chart, because the Department does not run on an organisation that it could not check. It never edits
//! this file either (contract I-5); it proposes a change to the CEO.

mod edit;
mod file;
mod presets;
#[cfg(test)]
mod tests;

pub(crate) use edit::{Key, OrgYaml};
pub use file::TreeSetup;
pub(crate) use file::{OrgFile, SeatSpec, TeamSpec};
pub use presets::DEFAULT_RISKY_PATHS;

use crate::charter::{Charter, CharterSet};
use crate::dependencies::DependencyPolicy;
use crate::ownership::OwnershipMap;
use crate::security::change_security_triggers;
use crate::store::OrgStore;
use crate::types::*;
use crate::workflow::WorkflowEnv;
use anyhow::{Result, anyhow};
use indexmap::IndexMap;
use knox_config::agent_profile::{self, WorkspaceHints, WorkspaceKind};
use knox_config::yaml;
use knox_types::ide::Ide;
use knox_types::{AgentProfile, ConfigValidationError};
use knox_util::log::Logger;
use knox_util::{js, uri};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const LOG: Logger = Logger("org");

/// Below a workspace folder.
pub const WORKSPACE_ORG_YAML: &str = ".knoxcoder/org/org.yaml";
/// The tokens that a new epic may use; 0 is without a limit (ORG-152).
pub const DEFAULT_EPIC_TOKENS: i64 = 2_000_000;
pub const MAX_SEATS_IN_FLIGHT: i64 = 8;
const MAX_WORKTREES: i64 = 32;
const MAX_BACKGROUND: i64 = 2;
/// What applies when a file says nothing.
pub(crate) const HEADCOUNT: Headcount = Headcount { seats_in_flight: 3, worktrees: 6, background: 2 };
/// The most that a file can say.
pub(crate) const HEADCOUNT_CAPS: Headcount =
    Headcount { seats_in_flight: MAX_SEATS_IN_FLIGHT as usize, worktrees: MAX_WORKTREES as usize, background: MAX_BACKGROUND as usize };

crate::types::texts! {
    OrgPreset { Solo = "solo", Standard = "standard", Systems = "systems", Rust = "rust" }
}

/// The setting `knoxchat.org.preset`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresetSetting {
    /// By the kind of the workspace.
    #[default]
    Auto,
    Preset(OrgPreset),
}

const PRESET_SETTINGS: &[&str] = &["solo", "standard", "systems", "rust", "auto"];

impl PresetSetting {
    pub fn parse(text: &str) -> Option<Self> {
        if text == "auto" { Some(Self::Auto) } else { OrgPreset::parse(text).map(Self::Preset) }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Preset(preset) => preset.as_str(),
        }
    }

    /// `auto` is `systems` in a kernel or QEMU tree, `rust` with a `Cargo.toml`, and `standard` otherwise.
    pub fn resolve(self, hints: WorkspaceHints) -> OrgPreset {
        match (self, agent_profile::resolve(Some(AgentProfile::Auto), hints)) {
            (Self::Preset(preset), _) => preset,
            (Self::Auto, AgentProfile::Systems) => OrgPreset::Systems,
            (Self::Auto, AgentProfile::Rust) => OrgPreset::Rust,
            (Self::Auto, _) => OrgPreset::Standard,
        }
    }

    pub async fn resolve_for(self, ide: &dyn Ide) -> OrgPreset {
        let hints = if self == Self::Auto { WorkspaceKind::of_workspace(ide).await.into() } else { WorkspaceHints::default() };
        self.resolve(hints)
    }
}

// The chart

#[derive(Clone, Debug, PartialEq)]
pub struct StaffedSeat {
    pub seat: Seat,
    pub charter: Charter,
    pub on_demand: bool,
    pub background: bool,
    pub sla_hours: Option<i64>,
}

impl StaffedSeat {
    pub fn id(&self) -> &str {
        &self.seat.id
    }

    pub fn role(&self) -> OrgRole {
        self.charter.role
    }

    /// An agent holds it, and its charter is proven.
    pub fn is_staffed_agent(&self) -> bool {
        self.seat.holder == Holder::Agent && !self.charter.candidate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Headcount {
    pub seats_in_flight: usize,
    pub worktrees: usize,
    pub background: usize,
}

/// The titles of the models that seats may use (ORG-085); without any, every seat uses the model of the chat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Models {
    /// The cheapest first.
    pub low: Vec<String>,
    pub mid: Vec<String>,
    pub top: Vec<String>,
    pub pins: IndexMap<OrgRole, String>,
}

impl Models {
    pub fn of_tier(&self, tier: SeatTier) -> &[String] {
        match tier {
            SeatTier::Low => &self.low,
            SeatTier::Mid => &self.mid,
            SeatTier::Top => &self.top,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrgChart {
    pub preset: OrgPreset,
    /// `org.yaml` was read.
    pub from_file: bool,
    pub teams: Vec<Team>,
    pub seats: Vec<StaffedSeat>,
    pub risky_paths: Vec<String>,
    pub headcount: Headcount,
    pub models: Models,
    pub dependencies: DependencyPolicy,
    pub worktree: TreeSetup,
    /// 0 is without a limit.
    pub epic_tokens: i64,
}

/// A chart with its warnings, or every problem.
pub type ChartResult = Result<(OrgChart, Vec<ConfigValidationError>), Vec<ConfigValidationError>>;

fn fatal(message: String) -> ConfigValidationError {
    ConfigValidationError { fatal: true, message }
}

#[derive(Default)]
pub struct BuildOptions<'a> {
    /// The base when the file names none.
    pub preset: Option<OrgPreset>,
    /// What the messages call the file.
    pub source: Option<&'a str>,
}

struct Builder<'a> {
    source: &'a str,
    errors: Vec<ConfigValidationError>,
    warnings: Vec<ConfigValidationError>,
}

impl Builder<'_> {
    fn fail(&mut self, message: impl std::fmt::Display) {
        self.errors.push(fatal(format!("{}: {message}", self.source)));
    }

    fn warn(&mut self, message: impl std::fmt::Display) {
        self.warnings.push(ConfigValidationError { fatal: false, message: format!("{}: {message}", self.source) });
    }

    fn seat(&mut self, id: String, spec: &SeatSpec, charters: &CharterSet) -> Option<StaffedSeat> {
        let mut memory_scope;
        let charter = match charters.charters.get(&spec.charter) {
            Some(charter) => {
                memory_scope = charter.memory_scope.clone();
                charter
            }
            None => {
                self.fail(format_args!("seats.{id}: unknown charter \"{}\"", spec.charter));
                return None;
            }
        };
        if let Some(scope) = spec.team.as_ref().map(|team| format!("team:{team}")).filter(|scope| !memory_scope.contains(scope)) {
            memory_scope.push(scope);
        }
        memory_scope.truncate(20);
        let seat = Seat {
            schema_version: SCHEMA_VERSION,
            role: charter.role,
            team: spec.team.clone(),
            tier: spec.tier.unwrap_or(charter.tier),
            model: spec.model.clone().or_else(|| charter.model.clone()),
            holder: spec.holder,
            budget_tokens: spec.budget_tokens.or(charter.budget.tokens),
            memory_scope,
            status: SeatStatus::Idle,
            id,
        };
        if let Err(error) = checked(&seat) {
            self.fail(format_args!("seats.{}: {error}", seat.id));
            return None;
        }
        if spec.sla_hours.is_some() && spec.holder != Holder::Human {
            self.fail(format_args!("seats.{}: slaHours is for seats a person holds (holder: human)", seat.id));
            return None;
        }
        Some(StaffedSeat { seat, charter: charter.clone(), on_demand: spec.on_demand, background: spec.background, sla_hours: spec.sla_hours })
    }

    fn seats(&mut self, specs: &[SeatSpec], teams: &HashSet<&str>, charters: &CharterSet) -> Vec<StaffedSeat> {
        let mut known = HashSet::new();
        let mut seats = Vec::new();
        for spec in specs {
            let base = spec.id.as_ref().unwrap_or(&spec.charter);
            let ids = match spec.count {
                Some(count) => (1..=count).map(|n| format!("{base}-{n}")).collect(),
                None => vec![base.clone()],
            };
            for id in ids {
                if id == CEO_SEAT_ID {
                    self.fail(format_args!("seats: \"{CEO_SEAT_ID}\" is reserved for the human"));
                } else if !known.insert(id.clone()) {
                    self.fail(format_args!("seats: duplicate seat id \"{id}\""));
                } else if let Some(team) = spec.team.as_deref().filter(|team| charters.charters.contains_key(&spec.charter) && !teams.contains(team)) {
                    self.fail(format_args!("seats.{id}: unknown team \"{team}\""));
                } else {
                    seats.extend(self.seat(id, spec, charters));
                }
            }
        }
        seats
    }

    fn team(&mut self, spec: &TeamSpec, seats: &[StaffedSeat]) -> Option<Team> {
        let TeamSpec { id, name, lead, owns } = spec;
        let mut lead = lead.clone();
        if let Some(name) = &lead {
            let problem = match seats.iter().find(|seat| seat.id() == name) {
                None => Some("is not a seat"),
                Some(seat) if seat.seat.team.as_ref() != Some(id) => Some("is not on the team"),
                Some(seat) if seat.role() != OrgRole::TechLead => Some("must hold a tech-lead charter"),
                Some(seat) => {
                    // Not a reviewer before it is promoted (ORG-142, ORG-144); until then the team has no lead.
                    if seat.charter.candidate {
                        self.warn(format_args!(
                            "teams.{id}: lead \"{name}\" holds the candidate charter \"{}\"; it does not review until promoted, so a second engineer reviews the team's paths",
                            seat.charter.name
                        ));
                        lead = None;
                    }
                    None
                }
            };
            if let (Some(problem), Some(name)) = (problem, &lead) {
                self.fail(format_args!("teams.{id}: lead \"{name}\" {problem}"));
                return None;
            }
        } else if !owns.is_empty() {
            self.warn(format_args!("teams.{id}: owns paths but has no lead; a second engineer reviews them"));
        }
        let members = seats.iter().filter(|seat| seat.seat.team.as_ref() == Some(id)).take(50).map(|seat| seat.id().to_string()).collect();
        let team = Team { schema_version: SCHEMA_VERSION, id: id.clone(), name: name.clone(), lead, owned_paths: owns.clone(), seats: members };
        match checked(&team) {
            Ok(()) => Some(team),
            Err(error) => {
                self.fail(format_args!("teams.{id}: {error}"));
                None
            }
        }
    }

    fn check_staff(&mut self, seats: &[StaffedSeat]) {
        let count = |role: OrgRole| seats.iter().filter(|seat| seat.role() == role).count();
        let heads = count(OrgRole::HeadOfEngineering);
        if heads != 1 {
            self.fail(format_args!("seats: exactly one head-of-engineering seat is required (found {heads})"));
        }
        if count(OrgRole::Release) == 0 {
            self.fail("seats: at least one release seat is required (only Release lands)");
        }
        if count(OrgRole::Engineer) == 0 {
            self.fail("seats: at least one engineer seat is required");
        }
        if seats.iter().filter(|seat| matches!(seat.role(), OrgRole::TechLead | OrgRole::Engineer) && !seat.charter.candidate).count() < 2 {
            self.fail("seats: a reviewer other than the author is required (a tech-lead or a second engineer)");
        }
        for seat in seats.iter().filter(|seat| !seat.charter.dropped_authority.is_empty()) {
            let dropped: Vec<&str> = seat.charter.dropped_authority.iter().map(|action| action.as_str()).collect();
            self.warn(format_args!("seats.{}: role {} cannot claim {}", seat.id(), seat.role(), dropped.join(", ")));
        }
    }
}

/// Whether the row fits its shape.
fn checked<T: Row>(row: &T) -> Result<(), String> {
    let row = serde_json::to_value(row).map_err(|error| error.to_string())?;
    parse_row(T::KIND, &row).map(drop)
}

impl OrgChart {
    /// Checks what `org.yaml` says, or takes the preset when `file` is `None`. Every rule about the whole is here.
    pub fn build(file: Option<&Value>, charters: &CharterSet, options: &BuildOptions) -> ChartResult {
        let source = options.source.unwrap_or(WORKSPACE_ORG_YAML);
        let from_file = file.is_some();
        let file = file.map(|file| OrgFile::parse(file, source)).transpose()?.unwrap_or_default();
        let preset = file.preset.as_deref().and_then(OrgPreset::parse).or(options.preset).unwrap_or(OrgPreset::Standard);
        let base = preset.spec();
        let mut builder = Builder { source, errors: Vec::new(), warnings: Vec::new() };

        let team_specs = file.teams.unwrap_or(base.teams);
        let mut team_ids = HashSet::new();
        for team in &team_specs {
            if !team_ids.insert(team.id.as_str()) {
                builder.fail(format_args!("teams: duplicate team id \"{}\"", team.id));
            }
        }
        let seats = builder.seats(&file.seats.unwrap_or(base.seats), &team_ids, charters);
        let teams = team_specs.iter().filter_map(|team| builder.team(team, &seats)).collect();
        builder.check_staff(&seats);

        let headcount = file.headcount.resolve();
        if headcount.worktrees < headcount.seats_in_flight {
            let Headcount { worktrees, seats_in_flight, .. } = headcount;
            builder.fail(format_args!("headcount: worktrees ({worktrees}) must be ≥ seatsInFlight ({seats_in_flight})"));
        }
        let background = seats.iter().filter(|seat| seat.background).count();
        if background > 0 && headcount.background == 0 {
            builder.warn(format_args!("headcount.background is 0; {background} background seat(s) will not run"));
        }
        if !builder.errors.is_empty() {
            return Err(builder.errors);
        }
        let mut dependencies = DependencyPolicy::default();
        dependencies.allow_licenses.extend(file.dependencies.allow_licenses);
        dependencies.deny_licenses.extend(file.dependencies.deny_licenses);
        dependencies.audit_npm = file.dependencies.audit.npm.unwrap_or(dependencies.audit_npm);
        dependencies.audit_cargo = file.dependencies.audit.cargo.unwrap_or(dependencies.audit_cargo);
        let chart = Self {
            preset,
            from_file,
            teams,
            seats,
            risky_paths: distinct(base.risky_paths.into_iter().map(str::to_string).chain(file.risky_paths)),
            headcount,
            models: file.models,
            dependencies: DependencyPolicy {
                allow_licenses: distinct(dependencies.allow_licenses),
                deny_licenses: distinct(dependencies.deny_licenses),
                ..dependencies
            },
            worktree: file.worktree,
            epic_tokens: file.budget.epic_tokens.unwrap_or(DEFAULT_EPIC_TOKENS),
        };
        Ok((chart, builder.warnings))
    }

    /// Checks the text of an `org.yaml`. `preset` is the base when the text names none.
    pub fn of_yaml(text: &str, source: &str, charters: &CharterSet, preset: OrgPreset) -> ChartResult {
        let file = parse_org_yaml(text, source)?;
        let charters = charters.staffed_from(effective_preset(&file, preset));
        Self::build(Some(&file), &charters, &BuildOptions { preset: Some(preset), source: Some(source) })
    }

    /// The organisation of the workspace: `org.yaml` of its first folder, or the preset.
    pub async fn load(ide: &dyn Ide, charters: &CharterSet, setting: PresetSetting) -> ChartResult {
        let preset = setting.resolve_for(ide).await;
        match read_org_yaml(ide).await {
            Some((source, text)) => Self::of_yaml(&text, &source, charters, preset),
            None => Self::build(None, &charters.staffed_from(preset), &BuildOptions { preset: Some(preset), source: None }),
        }
    }

    pub fn seat(&self, id: &str) -> Option<&StaffedSeat> {
        self.seats.iter().find(|seat| seat.id() == id)
    }

    /// [`Self::seat`], or an error that names it (`staffedSeat`).
    pub fn staffed_seat(&self, id: &str) -> Result<&StaffedSeat> {
        self.seat(id).ok_or_else(|| anyhow!("no seat {id} in the org chart"))
    }

    /// The agents of a role that may be staffed: no person, and no candidate (ORG-142, ORG-144).
    pub fn seats_with_role(&self, role: OrgRole) -> impl Iterator<Item = &StaffedSeat> {
        self.seats.iter().filter(move |seat| seat.role() == role && seat.is_staffed_agent())
    }

    /// The seat of a role that has the least open work, then the first by name; one of `prefer` when it may. Never one of
    /// `exclude`, because an author does not review their own change. No model picks a seat.
    pub fn pick_seat(&self, store: &OrgStore, role: OrgRole, exclude: &[&str], prefer: &[&str]) -> Result<Option<&StaffedSeat>> {
        let mut candidates: Vec<&StaffedSeat> = self.seats_with_role(role).filter(|seat| !exclude.contains(&seat.id())).collect();
        if let Some(preferred) = prefer.iter().find_map(|id| candidates.iter().find(|seat| seat.id() == *id)) {
            return Ok(Some(preferred));
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        use TicketState::{Approved, ChangesRequested, InProgress, InReview, Qa, Queued, Ready};
        let states = [Ready, InProgress, InReview, ChangesRequested, Approved, Qa, Queued].map(TicketState::as_str);
        let mut load: HashMap<String, usize> = HashMap::new();
        for seat in store.in_states::<Ticket>(&states)?.into_iter().filter_map(|ticket| ticket.assignee) {
            *load.entry(seat).or_default() += 1;
        }
        let load_of = |seat: &StaffedSeat| load.get(seat.id()).copied().unwrap_or_default();
        candidates.sort_by(|a, b| load_of(a).cmp(&load_of(b)).then_with(|| js::locale_compare(a.id(), b.id())));
        Ok(candidates.first().copied())
    }
}

fn distinct(texts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    texts.into_iter().filter(|text| seen.insert(text.clone())).collect()
}

/// The URI and the text of `org.yaml` in the first workspace folder.
async fn read_org_yaml(ide: &dyn Ide) -> Option<(String, String)> {
    let root = ide.workspace_dirs().await.unwrap_or_default().into_iter().next()?;
    let file = uri::from_path(&uri::to_path(&root).join(WORKSPACE_ORG_YAML));
    if !ide.file_exists(&file).await.unwrap_or(false) {
        return None;
    }
    match ide.read_file(&file).await {
        Ok(text) => Some((file, text)),
        Err(error) => {
            LOG.warn(format!("{file} cannot be read, so the preset applies: {error}"));
            None
        }
    }
}

/// The preset that a file names, or `preset`.
pub(crate) fn effective_preset(file: &Value, preset: OrgPreset) -> OrgPreset {
    file["preset"].as_str().and_then(OrgPreset::parse).unwrap_or(preset)
}

/// The value of an `org.yaml`; an empty file is an empty object.
pub fn parse_org_yaml(text: &str, source: &str) -> Result<Value, Vec<ConfigValidationError>> {
    let document = yaml::Document::parse(text);
    if !document.errors.is_empty() {
        return Err(document.errors.iter().take(5).map(|error| fatal(format!("{source}: {error}"))).collect());
    }
    match document.to_value(50) {
        Ok(Value::Null) => Ok(json!({})),
        Ok(value) => Ok(value),
        Err(error) => Err(vec![fatal(format!("{source}: {error}"))]),
    }
}

/// What the guards of the workflow ask, answered by a chart and the owners of its paths (`workflowEnvFor`).
#[derive(Clone)]
pub struct ChartEnv {
    roles: HashMap<String, OrgRole>,
    ownership: OwnershipMap,
    risky_paths: Vec<String>,
}

impl ChartEnv {
    pub fn new(chart: &OrgChart, ownership: OwnershipMap) -> Self {
        let roles = chart.seats.iter().map(|seat| (seat.seat.id.clone(), seat.role())).collect();
        Self { roles, ownership, risky_paths: chart.risky_paths.clone() }
    }

    pub fn ownership(&self) -> &OwnershipMap {
        &self.ownership
    }
}

impl WorkflowEnv for ChartEnv {
    fn role_of(&self, seat: &str) -> Option<OrgRole> {
        self.roles.get(seat).copied()
    }

    fn owners_of(&self, paths: &[&str]) -> Vec<String> {
        let owners = self.ownership.owners_of(paths).owners;
        owners.into_iter().map(|owner| owner.seat).filter(|seat| self.role_of(seat) == Some(OrgRole::TechLead)).collect()
    }

    /// L3 by the rules of the risk, or any trigger in the paths and the added lines (ORG-100).
    fn security_required(&self, ticket: &Ticket, change: Option<&ChangeRequest>) -> bool {
        let of_paths = change.map(|change| {
            let paths: Vec<&str> = change.diffstat.keys().map(String::as_str).collect();
            crate::risk::assess(&crate::risk::RiskInput { paths: &paths, risky_paths: &self.risky_paths, ..Default::default() }).level
        });
        Some(ticket.risk).max(of_paths) == Some(RiskLevel::L3) || !change_security_triggers(ticket, change, &self.risky_paths).is_empty()
    }
}
