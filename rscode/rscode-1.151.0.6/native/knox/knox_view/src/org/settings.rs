// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Settings, Department (`common/knoxGuiOrgSettings.ts`, `widget/org/settings.ts`, ORG-170): `knoxchat.org.*`, all of
//! org.yaml, the roles, the roadmap and the scorecards. The core checks each edit, and its reason shows at the field.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use knox_types::protocol::org::*;
use knox_types::protocol::turn::OrgSettingsSet;
use knox_util::js;
use serde_json::{Value, json};

use super::board::{Board, BoardStatus};
use super::chart::tier_label;
use super::{Look, OPEN_DEPARTMENT, format_time, format_tokens};
use crate::text::Text;

/// Warnings of org.yaml that show.
const WARNINGS: usize = 5;
const DAY: i64 = 24 * 60 * 60 * 1000;

const PRESETS: [(&str, &str); 5] = [
    ("auto", "orgSetPreset_auto"),
    ("solo", "orgSetPreset_solo"),
    ("standard", "orgSetPreset_standard"),
    ("systems", "orgSetPreset_systems"),
    ("rust", "orgSetPreset_rust"),
];
const TIERS: [(&str, &str); 3] = [("low", "orgSetTier_low"), ("mid", "orgSetTier_mid"), ("top", "orgSetTier_top")];
const AUDIT_RANGES: [(&str, &str); 3] = [("all", "orgSetAudit_all"), ("30", "orgSetAudit_30"), ("7", "orgSetAudit_7")];
const HOLDERS: [(&str, &str); 2] = [("agent", "orgSetHolder_agent"), ("human", "orgSetHolder_human")];
/// Each can have a model of its own.
const ROLES: [&str; 13] = [
    "head-of-engineering",
    "product-manager",
    "architect",
    "engineering-manager",
    "tech-lead",
    "engineer",
    "qa",
    "security",
    "release",
    "sre",
    "writer",
    "librarian",
    "scout",
];

/// The rows of org.yaml that can be added and removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rows {
    Teams,
    Seats,
}

impl Rows {
    fn key(self) -> &'static str {
        match self {
            Self::Teams => "teams",
            Self::Seats => "seats",
        }
    }

    /// Takes them out of org.yaml: those of the preset count again.
    pub(crate) fn reset(self) -> Edit {
        Edit::Config(vec![OrgConfigOp::Unset { path: Field::Rows(self).path() }])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TeamField {
    Id,
    Name,
    Lead,
    Owns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeatField {
    Id,
    Charter,
    Team,
    Tier,
    Model,
    Holder,
    SlaHours,
    Count,
    BudgetTokens,
    OnDemand,
    Background,
}

impl SeatField {
    /// Its key in org.yaml.
    fn key(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Charter => "charter",
            Self::Team => "team",
            Self::Tier => "tier",
            Self::Model => "model",
            Self::Holder => "holder",
            Self::SlaHours => "slaHours",
            Self::Count => "count",
            Self::BudgetTokens => "budgetTokens",
            Self::OnDemand => "onDemand",
            Self::Background => "background",
        }
    }
}

/// A control of the page. A refused edit shows its reason there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    // The settings of the editor.
    Enabled,
    Preset,
    VerifyCommand,
    GitHosted,
    RecipeReplay,
    /// How much of the event log is exported. It is not saved.
    AuditRange,
    // org.yaml.
    SeatsInFlight,
    Worktrees,
    BackgroundSeats,
    EpicTokens,
    Setup,
    Links,
    LinkDependencies,
    CheckpointTrees,
    RiskyPaths,
    AllowedLicenses,
    DeniedLicenses,
    AuditNpm,
    AuditCargo,
    /// The models of `low`, `mid` or `top`.
    TierModels(&'static str),
    RoleModel(&'static str),
    /// The rows as a whole: for adding, removing, and going back to the preset.
    Rows(Rows),
    Team(usize, TeamField),
    Seat(usize, SeatField),
    // What is entered for a new row, until it is added.
    NewTeam(TeamField),
    NewSeat(SeatField),
}

impl Field {
    /// Where its value is in org.yaml. Empty when it is not there.
    fn path(self) -> Vec<Value> {
        let path = match self {
            Self::SeatsInFlight => json!(["headcount", "seatsInFlight"]),
            Self::Worktrees => json!(["headcount", "worktrees"]),
            Self::BackgroundSeats => json!(["headcount", "background"]),
            Self::EpicTokens => json!(["budget", "epicTokens"]),
            Self::Setup => json!(["worktree", "setup"]),
            Self::Links => json!(["worktree", "link"]),
            Self::LinkDependencies => json!(["worktree", "linkDependencies"]),
            Self::CheckpointTrees => json!(["worktree", "trees"]),
            Self::RiskyPaths => json!(["riskyPaths"]),
            Self::AllowedLicenses => json!(["dependencies", "allowLicenses"]),
            Self::DeniedLicenses => json!(["dependencies", "denyLicenses"]),
            Self::AuditNpm => json!(["dependencies", "audit", "npm"]),
            Self::AuditCargo => json!(["dependencies", "audit", "cargo"]),
            Self::TierModels(tier) => json!(["models", tier]),
            Self::RoleModel(role) => json!(["models", "pins", role]),
            Self::Rows(rows) => json!([rows.key()]),
            Self::Team(index, TeamField::Id) => json!(["teams", index, "id"]),
            Self::Team(index, TeamField::Name) => json!(["teams", index, "name"]),
            Self::Team(index, TeamField::Lead) => json!(["teams", index, "lead"]),
            Self::Team(index, TeamField::Owns) => json!(["teams", index, "owns"]),
            Self::Seat(index, field) => json!(["seats", index, field.key()]),
            Self::Enabled | Self::Preset | Self::VerifyCommand | Self::GitHosted | Self::RecipeReplay | Self::AuditRange => Value::Null,
            Self::NewTeam(_) | Self::NewSeat(_) => Value::Null,
        };
        if let Value::Array(path) = path { path } else { Vec::new() }
    }

    /// Belongs to one of the rows, or is entered for a new one.
    fn is_of(self, rows: Rows) -> bool {
        match self {
            Self::Team(..) => rows == Rows::Teams,
            Self::Seat(..) => rows == Rows::Seats,
            _ => false,
        }
    }

    /// Its text is an entry to add.
    pub(crate) fn is_list(self) -> bool {
        matches!(self, Self::Links | Self::RiskyPaths | Self::AllowedLicenses | Self::DeniedLicenses | Self::Team(_, TeamField::Owns))
    }

    /// The list or the rows without one of them.
    pub(crate) fn without(self, index: usize) -> Edit {
        let mut path = self.path();
        path.push(json!(index));
        Edit::Config(vec![OrgConfigOp::Unset { path }])
    }

    fn is_numeric(self) -> bool {
        use SeatField::{BudgetTokens, Count, SlaHours};
        matches!(self, Self::SeatsInFlight | Self::Worktrees | Self::BackgroundSeats | Self::EpicTokens | Self::Seat(_, SlaHours | Count | BudgetTokens))
    }
}

/// A row that opens and closes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    BuiltinRiskyPaths,
    BuiltinAllowedLicenses,
    BuiltinDeniedLicenses,
    RoleModels,
    Team(usize),
    Seat(usize),
    Role(String),
}

/// Commands of the palette. They ask for what they need, and before they do harm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    OpenDepartment,
    SetGoal,
    BuildFromPrd,
    Continue,
    StandDown,
    ExportBundle,
    ImportBundle,
}

impl Command {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::OpenDepartment => OPEN_DEPARTMENT,
            Self::SetGoal => "knox.org.setGoal",
            Self::BuildFromPrd => "knox.org.buildFromPrd",
            Self::Continue => "knox.org.continue",
            Self::StandDown => "knox.org.standDown",
            Self::ExportBundle => "knox.team.export",
            Self::ImportBundle => "knox.team.import",
        }
    }

    fn texts(self) -> (&'static str, &'static str) {
        match self {
            Self::OpenDepartment => ("orgOpenDepartment", "orgSetOpenHint"),
            Self::SetGoal => ("orgSetGoal", "orgSetGoalHint"),
            Self::BuildFromPrd => ("orgSetPrd", "orgSetPrdHint"),
            Self::Continue => ("orgSetContinue", "orgSetContinueHint"),
            Self::StandDown => ("orgSetStandDown", "orgSetStandDownHint"),
            Self::ExportBundle => ("orgSetBundleExport", "orgSetBundleHint"),
            Self::ImportBundle => ("orgSetBundleImport", "orgSetBundleImportHint"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Run(Command),
    Pause,
    Resume,
    ExportAudit,
    /// Takes the preset out of org.yaml, so that the setting counts.
    UnpinPreset,
    /// Goes back to the rows of the preset. Like [`Self::Remove`], it takes a second click.
    Reset(Rows),
    Remove(Rows, usize),
    Add(Rows),
    OpenFile(String),
    CustomizeRole(String),
    CreateFile,
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub action: Action,
    pub label: Text,
    pub hint_key: Option<&'static str>,
    /// The name of its Lucide icon.
    pub icon: Option<&'static str>,
    pub look: Look,
    pub is_enabled: bool,
}

impl Button {
    fn new(action: Action, label_key: &'static str) -> Self {
        Self { action, label: Text::key(label_key), hint_key: None, icon: None, look: Look::Plain, is_enabled: true }
    }

    fn command(command: Command) -> Self {
        let (label_key, hint_key) = command.texts();
        Self { hint_key: Some(hint_key), ..Self::new(Action::Run(command), label_key) }
    }
}

/// What a list or a menu offers. An empty value is "none".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: Text,
}

impl Choice {
    fn new(value: &str, label: Text) -> Self {
        Self { value: value.into(), label }
    }

    fn plain(value: &str) -> Self {
        Self::new(value, value.into())
    }
}

fn choices(known: &[(&str, &'static str)]) -> Vec<Choice> {
    known.iter().map(|(value, key)| Choice::new(value, Text::key(key))).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Switch(bool),
    Select {
        choices: Vec<Choice>,
        value: String,
        is_enabled: bool,
    },
    /// Saves on Enter, and when it loses the keyboard.
    Input {
        text: String,
        placeholder: Option<Text>,
        is_numeric: bool,
    },
    /// Entries with a button to remove each, and a way to add one: [`Self::Input`] or [`Self::Select`].
    List {
        /// With what is wrong with it.
        entries: Vec<(String, Option<Text>)>,
        adder: Box<Control>,
    },
}

impl Control {
    fn select(mut choices: Vec<Choice>, value: &str) -> Self {
        // A team that was removed or a model that was renamed shows, and not the first choice in its place.
        if !choices.iter().any(|choice| choice.value == value) {
            choices.push(Choice::plain(value));
        }
        Self::Select { choices, value: value.into(), is_enabled: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldRow {
    pub field: Field,
    pub label: Text,
    pub hint: Option<Text>,
    pub control: Control,
    pub button: Option<Button>,
    /// Why the last edit was refused.
    pub error: Option<Text>,
}

impl FieldRow {
    fn hint(mut self, key: &'static str) -> Self {
        self.hint = Some(Text::key(key));
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRow {
    pub item: Item,
    pub title: Text,
    /// Beside the title.
    pub summary: Vec<Text>,
    /// After the summary, each in a box, with the key of its hint.
    pub chips: Vec<(Text, Option<&'static str>)>,
    pub is_open: bool,
    /// Empty while it is closed.
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Field(FieldRow),
    Item(ItemRow),
    /// A text, with a button when there is something to go back from, and why that was refused.
    Note {
        text: Text,
        button: Option<Button>,
        error: Option<Text>,
    },
    /// A name, and its value.
    Fact(&'static str, Text),
    Chips(Vec<Text>),
    Buttons(Vec<Button>),
    /// The fields of a new row, next to each other, and the button that adds it.
    Adder(Vec<FieldRow>, Button),
    /// A step of the roadmap: its title, its milestone and its state.
    Step([String; 3]),
    /// The values in the order of [`SCORE_COLUMNS`].
    Score([String; SCORE_COLUMNS.len()]),
}

pub const SCORE_COLUMNS: [&str; 8] =
    ["orgSeat", "orgSetTickets", "orgSetFirstPass", "orgRedOracles", "orgSetReopened", "orgSetBounces", "orgSetReverts", "orgTokens"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardId {
    General,
    Actions,
    Limits,
    Checkouts,
    Risk,
    Models,
    Teams,
    Seats,
    Roles,
    Roadmap,
    Scorecards,
    Files,
}

impl CardId {
    pub fn title_key(self) -> &'static str {
        match self {
            Self::General => "orgSetGeneral",
            Self::Actions => "orgSetActions",
            Self::Limits => "orgSetLimits",
            Self::Checkouts => "orgSetCheckouts",
            Self::Risk => "orgSetRisk",
            Self::Models => "orgSetModels",
            Self::Teams => "orgSetTeams",
            Self::Seats => "orgSetSeats",
            Self::Roles => "orgSetRoles",
            Self::Roadmap => "orgSetRoadmap",
            Self::Scorecards => "orgSetScorecards",
            Self::Files => "orgSetFiles",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: CardId,
    pub hint_key: Option<&'static str>,
    pub rows: Vec<Row>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerKind {
    Error,
    Warning,
    Notice,
}

/// What the page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// Nothing is known yet.
    Empty,
    Loading,
    /// The reason, and a button to try again.
    Failed(Text),
    Ready {
        banners: Vec<(BannerKind, Text)>,
        cards: Vec<Card>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfigError {
    /// Where it shows. At the top when that is nowhere on the page.
    pub field: Option<Field>,
    pub message: Text,
}

/// Where an edit goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Edit {
    Host(OrgSettingsSet),
    Config(Vec<OrgConfigOp>),
}

#[derive(Clone, Debug, Default)]
pub struct OrgSettings {
    pub(crate) is_loading: bool,
    pub(crate) host: Option<OrgHostSettings>,
    pub(crate) config: Option<Arc<OrgConfigSnapshot>>,
    pub(crate) insights: Option<Arc<OrgInsights>>,
    pub(crate) error: Option<ConfigError>,
    pub(crate) notice: Option<Text>,
    /// Text that is not saved. A refused edit keeps it.
    pub(crate) drafts: HashMap<Field, String>,
    /// Text on its way to the core.
    saving: HashMap<Field, String>,
    pub(crate) open: HashSet<Item>,
    /// Waits for its second click.
    pub(crate) armed: Option<Action>,
    audit_range: Option<&'static str>,
}

/// The value set, or the key removed when there is none.
fn set_or_unset(path: Vec<Value>, value: &str, is_numeric: bool) -> OrgConfigOp {
    if value.is_empty() {
        return OrgConfigOp::Unset { path };
    }
    // What is no number goes as it is, and the core says what it expects.
    let number = value.parse::<u64>().ok().filter(|_| is_numeric && value.bytes().all(|byte| byte.is_ascii_digit()));
    OrgConfigOp::Set { path, value: number.map_or_else(|| json!(value), |number| json!(number)) }
}

/// The seats that a row stands for: `engineer-1`, `engineer-2` for two copies.
fn seat_ids(seat: &OrgConfigSeat) -> Vec<String> {
    let base = seat.id.as_deref().filter(|id| !id.is_empty()).unwrap_or(&seat.charter);
    seat.count.map_or_else(|| vec![base.to_string()], |count| (1..=count).map(|copy| format!("{base}-{copy}")).collect())
}

fn seat_title(seat: &OrgConfigSeat) -> String {
    match seat_ids(seat).as_slice() {
        [first, .., last] => format!("{first} … {last}"),
        [only] => only.clone(),
        [] => seat.charter.clone(),
    }
}

/// The seats that can lead a team: they are on it, and have the role of a tech lead.
fn lead_candidates(config: &OrgConfigSnapshot, team: &str) -> Vec<String> {
    let leads: HashSet<&str> = config.charters.iter().filter(|charter| charter.role == "tech-lead").map(|charter| charter.name.as_str()).collect();
    config.seats.iter().filter(|seat| seat.team.as_deref() == Some(team) && leads.contains(seat.charter.as_str())).flat_map(seat_ids).collect()
}

/// `1/2 (50%)`
fn rate(rate: &OrgRate) -> String {
    if rate.n == 0 { "—".into() } else { format!("{}/{} ({}%)", rate.k, rate.n, js::round(100.0 * f64::from(rate.k) / f64::from(rate.n))) }
}

fn or_none(text: String) -> Text {
    if text.is_empty() { Text::key("orgNone") } else { text.into() }
}

fn set(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

impl OrgSettings {
    /// What is typed in a field, or else its value.
    pub fn text(&self, field: Field) -> String {
        self.drafts.get(&field).cloned().unwrap_or_else(|| self.value(field))
    }

    fn draft(&self, field: Field) -> &str {
        self.drafts.get(&field).map(|draft| js::trim(draft)).unwrap_or_default()
    }

    /// The saved value of a field with a text or a choice.
    fn value(&self, field: Field) -> String {
        let host = self.host.as_ref();
        let config = self.config.as_deref();
        let text = match field {
            Field::Preset => host.map(|host| PRESETS.iter().find(|(preset, _)| *preset == host.preset).unwrap_or(&PRESETS[0]).0.to_string()),
            Field::VerifyCommand => host.map(|host| host.verify_command.clone()),
            Field::AuditRange => Some(self.audit_range.unwrap_or(AUDIT_RANGES[0].0).into()),
            Field::SeatsInFlight => config.map(|config| config.headcount.seats_in_flight.to_string()),
            Field::Worktrees => config.map(|config| config.headcount.worktrees.to_string()),
            Field::BackgroundSeats => config.map(|config| config.headcount.background.to_string()),
            Field::EpicTokens => config.map(|config| config.epic_tokens.to_string()),
            Field::Setup => config.and_then(|config| config.worktree.setup.clone()),
            Field::RoleModel(role) => config.and_then(|config| config.models.pins.get(role).cloned()),
            Field::Team(index, field) => config.and_then(|config| config.teams.get(index)).and_then(|team| match field {
                TeamField::Id => Some(team.id.clone()),
                TeamField::Name => Some(team.name.clone()),
                TeamField::Lead => team.lead.clone(),
                TeamField::Owns => None,
            }),
            Field::Seat(index, field) => config.and_then(|config| config.seats.get(index)).and_then(|seat| match field {
                SeatField::Id => seat.id.clone(),
                SeatField::Charter => Some(seat.charter.clone()),
                SeatField::Team => seat.team.clone(),
                SeatField::Tier => seat.tier.clone(),
                SeatField::Model => seat.model.clone(),
                SeatField::Holder => Some(if seat.holder == OrgHolder::Human { "human" } else { "agent" }.into()),
                SeatField::SlaHours => seat.sla_hours.map(js::number_to_string),
                SeatField::Count => seat.count.map(|count| count.to_string()),
                SeatField::BudgetTokens => seat.budget_tokens.map(|tokens| tokens.to_string()),
                SeatField::OnDemand | SeatField::Background => None,
            }),
            _ => None,
        };
        text.unwrap_or_default()
    }

    pub fn is_on(&self, field: Field) -> bool {
        let of_host = |read: fn(&OrgHostSettings) -> bool| self.host.as_ref().is_some_and(read);
        let of_config = |read: fn(&OrgConfigSnapshot) -> bool| self.config.as_deref().is_some_and(read);
        match field {
            Field::Enabled => of_host(|host| host.enabled),
            Field::GitHosted => of_host(|host| host.git_hosted),
            Field::RecipeReplay => of_host(|host| host.recipe_replay),
            Field::LinkDependencies => of_config(|config| config.worktree.link_dependencies),
            Field::CheckpointTrees => of_config(|config| config.worktree.trees.as_deref() == Some("checkpoint")),
            Field::AuditNpm => of_config(|config| config.dependencies.audit_npm),
            Field::AuditCargo => of_config(|config| config.dependencies.audit_cargo),
            Field::Seat(index, SeatField::OnDemand) => self.config.as_deref().and_then(|config| config.seats.get(index)).is_some_and(|seat| seat.on_demand),
            Field::Seat(index, SeatField::Background) => self.config.as_deref().and_then(|config| config.seats.get(index)).is_some_and(|seat| seat.background),
            _ => false,
        }
    }

    fn entries(&self, field: Field) -> &[String] {
        let Some(config) = self.config.as_deref() else { return &[] };
        match field {
            Field::Links => &config.worktree.link,
            Field::RiskyPaths => &config.risky_paths,
            Field::AllowedLicenses => &config.dependencies.allow_licenses,
            Field::DeniedLicenses => &config.dependencies.deny_licenses,
            Field::TierModels("low") => &config.models.low,
            Field::TierModels("mid") => &config.models.mid,
            Field::TierModels(_) => &config.models.top,
            Field::Team(index, TeamField::Owns) => config.teams.get(index).map_or(&[], |team| &team.owns),
            _ => &[],
        }
    }

    /// The start of the export, `None` for all of the log.
    pub(crate) fn audit_from(&self, now: i64) -> Option<i64> {
        let days = self.audit_range?.parse::<i64>().ok()?;
        Some(now - days * DAY)
    }

    /// A text field is left, or Enter was pressed in it: what to save. A text that is the saved one is no draft any more.
    pub(crate) fn commit(&mut self, field: Field) -> Option<(String, Edit)> {
        let text = js::trim(self.drafts.get(&field)?).to_string();
        let is_saved_here = matches!(field, Field::VerifyCommand | Field::Setup | Field::Team(_, TeamField::Name) | Field::Seat(_, SeatField::Id));
        if !is_saved_here && !field.is_numeric() {
            return None;
        }
        if text == self.value(field) {
            self.drafts.remove(&field);
            return None;
        }
        // Enter saves, and the field that loses the keyboard after it asks once more.
        if self.saving.insert(field, text.clone()).as_ref() == Some(&text) {
            return None;
        }
        let edit = match field {
            Field::VerifyCommand => Edit::Host(OrgSettingsSet { verify_command: Some(text.clone()), ..OrgSettingsSet::default() }),
            // A team keeps a name: the core refuses an empty one.
            Field::Team(_, TeamField::Name) => Edit::Config(vec![OrgConfigOp::Set { path: field.path(), value: json!(text) }]),
            _ => Edit::Config(vec![set_or_unset(field.path(), &text, field.is_numeric())]),
        };
        Some((text, edit))
    }

    /// The edit was accepted or refused. A refused text stays, and so does one that was typed meanwhile.
    pub(crate) fn committed(&mut self, field: Field, text: &str, is_saved: bool) {
        self.saving.remove(&field);
        if is_saved && self.draft(field) == text {
            self.drafts.remove(&field);
        }
    }

    /// What the core answered to an edit. It can leave out the snapshot.
    pub(crate) fn show(&mut self, config: Option<OrgConfigSnapshot>, error: Option<ConfigError>) {
        self.config = config.map(Arc::new).or(self.config.take());
        self.error = error;
    }

    /// Another choice in a list. `None` when it is not saved, or not yet.
    pub(crate) fn choose(&mut self, field: Field, value: &str) -> Option<Edit> {
        match field {
            Field::Preset => Some(Edit::Host(OrgSettingsSet { preset: Some(value.into()), ..OrgSettingsSet::default() })),
            Field::AuditRange => {
                self.audit_range = AUDIT_RANGES.iter().map(|(range, _)| *range).find(|range| *range == value);
                None
            }
            Field::NewSeat(_) => {
                self.drafts.insert(field, value.into());
                None
            }
            Field::TierModels(_) => Self::add_entry(field, value),
            // The hours to review in are for a person only, so they go with the person.
            Field::Seat(index, SeatField::Holder) if value != "human" => {
                let unset = |field| OrgConfigOp::Unset { path: Field::Seat(index, field).path() };
                Some(Edit::Config(vec![unset(SeatField::Holder), unset(SeatField::SlaHours)]))
            }
            Field::RoleModel(_) | Field::Team(..) | Field::Seat(..) => Some(Edit::Config(vec![set_or_unset(field.path(), value, false)])),
            _ => None,
        }
    }

    pub(crate) fn toggle(&self, field: Field) -> Option<Edit> {
        let is_on = !self.is_on(field);
        let host = |patch| Some(Edit::Host(patch));
        let value = match field {
            Field::Enabled => return host(OrgSettingsSet { enabled: Some(is_on), ..OrgSettingsSet::default() }),
            Field::GitHosted => return host(OrgSettingsSet { git_hosted: Some(is_on), ..OrgSettingsSet::default() }),
            Field::RecipeReplay => return host(OrgSettingsSet { recipe_replay: Some(is_on), ..OrgSettingsSet::default() }),
            Field::CheckpointTrees => is_on.then(|| json!("checkpoint")),
            Field::Seat(_, SeatField::OnDemand | SeatField::Background) => is_on.then(|| json!(true)),
            Field::LinkDependencies | Field::AuditNpm | Field::AuditCargo => Some(json!(is_on)),
            _ => return None,
        };
        let path = field.path();
        Some(Edit::Config(vec![value.map_or(OrgConfigOp::Unset { path: path.clone() }, |value| OrgConfigOp::Set { path, value })]))
    }

    /// The entry that is typed.
    pub(crate) fn add_draft(&self, field: Field) -> Option<Edit> {
        Self::add_entry(field, self.draft(field))
    }

    fn add_entry(field: Field, value: &str) -> Option<Edit> {
        (!value.is_empty()).then(|| Edit::Config(vec![OrgConfigOp::Add { path: field.path(), value: json!(value) }]))
    }

    /// The new row that is entered.
    pub(crate) fn add_row(&self, rows: Rows) -> Option<Edit> {
        let value = match rows {
            Rows::Teams => {
                let id = Some(self.draft(Field::NewTeam(TeamField::Id))).filter(|id| !id.is_empty())?;
                let name = Some(self.draft(Field::NewTeam(TeamField::Name))).filter(|name| !name.is_empty()).unwrap_or(id);
                json!({ "id": id, "name": name, "owns": [] })
            }
            Rows::Seats => {
                let entered = |field: SeatField| Some((field.key(), self.draft(Field::NewSeat(field)))).filter(|(_, value)| !value.is_empty());
                entered(SeatField::Charter)?;
                [SeatField::Id, SeatField::Charter, SeatField::Team]
                    .into_iter()
                    .filter_map(entered)
                    .map(|(key, value)| (key.to_string(), json!(value)))
                    .collect()
            }
        };
        Some(Edit::Config(vec![OrgConfigOp::Add { path: Field::Rows(rows).path(), value }]))
    }

    pub(crate) fn added_row(&mut self, rows: Rows) {
        self.drafts.retain(|field, _| !matches!((rows, field), (Rows::Teams, Field::NewTeam(_)) | (Rows::Seats, Field::NewSeat(_))));
    }

    /// Rows are known by their place, so the next one must not get the drafts and the open state of the one that went.
    pub(crate) fn removed_row(&mut self, rows: Rows) {
        self.drafts.retain(|field, _| !field.is_of(rows));
        self.open.retain(|item| !matches!((rows, item), (Rows::Teams, Item::Team(_)) | (Rows::Seats, Item::Seat(_))));
    }

    /// Whether this is the second click on a button that asks for one.
    pub(crate) fn confirms(&mut self, action: &Action) -> bool {
        if self.armed.take_if(|armed| armed == action).is_some() {
            return true;
        }
        self.armed = Some(action.clone());
        false
    }

    /// `models` are the titles of the models that are set up.
    pub fn page(&self, board: Option<&Board>, models: &[String], is_busy: bool, action_error: Option<&str>) -> Page {
        let (Some(config), Some(host)) = (self.config.as_deref(), self.host.as_ref()) else {
            return match &self.error {
                _ if self.is_loading => Page::Loading,
                Some(error) => Page::Failed(error.message.clone()),
                None => Page::Empty,
            };
        };
        let builder = Builder { settings: self, config, models };
        let mut cards = vec![builder.general(), builder.actions(host, board, is_busy)];
        if set(&config.workspace).is_some() {
            cards.extend([builder.limits(), builder.checkouts(), builder.risk(), builder.models(), builder.teams(), builder.seats()]);
        }
        cards.extend([builder.roles(), builder.roadmap(), builder.scorecards(), builder.files()]);
        Page::Ready { banners: self.banners(config, &cards, action_error), cards }
    }

    fn banners(&self, config: &OrgConfigSnapshot, cards: &[Card], action_error: Option<&str>) -> Vec<(BannerKind, Text)> {
        let mut banners = Vec::new();
        let shows = |field: Field| cards.iter().any(|card| shows_field(&card.rows, field));
        if let Some(error) = self.error.as_ref().filter(|error| !error.field.is_some_and(shows)) {
            banners.push((BannerKind::Error, error.message.clone()));
        }
        banners.extend(action_error.map(|reason| (BannerKind::Error, Text::with("orgActionRefused", &[("reason", &reason)]))));
        banners.extend(self.notice.clone().map(|notice| (BannerKind::Notice, notice)));
        if set(&config.workspace).is_none() {
            banners.push((BannerKind::Warning, Text::key("orgSetNoFolder")));
        } else if let Some(problem) = set(&config.problem) {
            banners.push((BannerKind::Warning, problem.into()));
        }
        if !config.errors.is_empty() {
            let lines = std::iter::once(Text::key("orgSetInvalid")).chain(config.errors.iter().map(|error| error.as_str().into()));
            banners.push((BannerKind::Error, Text::Joined("\n", lines.collect())));
        }
        banners.extend(config.warnings.iter().take(WARNINGS).map(|warning| (BannerKind::Warning, warning.as_str().into())));
        banners
    }
}

fn shows_field(rows: &[Row], field: Field) -> bool {
    rows.iter().any(|row| match row {
        Row::Field(row) => row.field == field,
        Row::Item(item) => shows_field(&item.rows, field),
        Row::Note { error, .. } => matches!(field, Field::Rows(_)) && error.is_some(),
        _ => false,
    })
}

/// Makes the cards of the page.
struct Builder<'a> {
    settings: &'a OrgSettings,
    config: &'a OrgConfigSnapshot,
    models: &'a [String],
}

impl Builder<'_> {
    fn error(&self, field: Field) -> Option<Text> {
        self.settings.error.as_ref().filter(|error| error.field == Some(field)).map(|error| error.message.clone())
    }

    fn row(&self, field: Field, label_key: &'static str, control: Control) -> FieldRow {
        FieldRow { field, label: Text::key(label_key), hint: None, control, button: None, error: self.error(field) }
    }

    fn switch(&self, field: Field, label_key: &'static str, hint_key: &'static str) -> Row {
        Row::Field(self.row(field, label_key, Control::Switch(self.settings.is_on(field))).hint(hint_key))
    }

    fn input(&self, field: Field, label_key: &'static str, placeholder: Option<Text>) -> FieldRow {
        self.row(field, label_key, Control::Input { text: self.settings.text(field), placeholder, is_numeric: field.is_numeric() })
    }

    fn select(&self, field: Field, label_key: &'static str, choices: Vec<Choice>) -> FieldRow {
        self.row(field, label_key, Control::select(choices, &self.settings.text(field)))
    }

    fn list(&self, field: Field, label_key: &'static str, hint_key: &'static str, placeholder: &str) -> Row {
        let entries = self.settings.entries(field).iter().map(|entry| (entry.clone(), None)).collect();
        let adder = Control::Input { text: self.settings.text(field), placeholder: Some(placeholder.into()), is_numeric: false };
        Row::Field(self.row(field, label_key, Control::List { entries, adder: Box::new(adder) }).hint(hint_key))
    }

    fn item(&self, item: Item, title: Text, summary: Vec<Text>, chips: Vec<(Text, Option<&'static str>)>, rows: impl FnOnce() -> Vec<Row>) -> Row {
        let is_open = self.settings.open.contains(&item);
        Row::Item(ItemRow { item, title, summary, chips, is_open, rows: if is_open { rows() } else { Vec::new() } })
    }

    fn builtin(&self, item: Item, values: &[String]) -> Option<Row> {
        let title = Text::with("orgSetBuiltin", &[("count", &values.len())]);
        (!values.is_empty())
            .then(|| self.item(item, title, Vec::new(), Vec::new(), || vec![Row::Note { text: values.join(", ").into(), button: None, error: None }]))
    }

    /// A button that says after its first click what the second one does.
    fn twice(&self, action: Action, label_key: &'static str, confirm_key: &'static str) -> Button {
        if self.settings.armed.as_ref() == Some(&action) {
            Button { look: Look::Danger, ..Button::new(action, confirm_key) }
        } else {
            Button::new(action, label_key)
        }
    }

    fn general(&self) -> Card {
        let pinned = set(&self.config.file_preset).filter(|preset| *preset != "auto");
        let mut preset = self.select(Field::Preset, "orgSetPreset", choices(&PRESETS));
        preset.hint = Some(match pinned {
            Some(preset) => Text::with("orgSetPresetPinned", &[("preset", &preset)]),
            None => Text::with("orgSetPresetHint", &[("preset", &self.config.preset)]),
        });
        preset.button = pinned.map(|_| Button::new(Action::UnpinPreset, "orgSetPresetUnpin"));
        if let Control::Select { is_enabled, .. } = &mut preset.control {
            *is_enabled = pinned.is_none();
        }
        let rows = vec![
            self.switch(Field::Enabled, "orgSetEnabled", "orgSetEnabledHint"),
            Row::Field(preset),
            Row::Field(self.input(Field::VerifyCommand, "orgSetVerify", Some("npm test".into())).hint("orgSetVerifyHint")),
            self.switch(Field::GitHosted, "orgSetGitHosted", "orgSetGitHostedHint"),
            self.switch(Field::RecipeReplay, "orgSetRecipeReplay", "orgSetRecipeReplayHint"),
        ];
        Card { id: CardId::General, hint_key: None, rows }
    }

    fn actions(&self, host: &OrgHostSettings, board: Option<&Board>, is_busy: bool) -> Card {
        let ready = board.filter(|board| host.enabled && board.status == BoardStatus::Ready);
        let is_on = ready.is_some();
        let status = ready.map(|board| {
            Row::Chips(vec![
                Text::key(if board.is_paused { "orgSetPaused" } else { "orgSetRunning" }),
                board.chart.summary(),
                Text::with("orgSetOpenEpics", &[("count", &board.open_epics())]),
                Text::with("orgInboxCount", &[("count", &board.inbox.len())]),
            ])
        });
        let command = |command| Button { is_enabled: is_on, ..Button::command(command) };
        let pause = if board.is_some_and(|board| board.is_paused) { Button::new(Action::Resume, "orgResume") } else { Button::new(Action::Pause, "orgPause") };
        let buttons = vec![
            Button { look: Look::Primary, ..Button::command(Command::OpenDepartment) },
            command(Command::SetGoal),
            command(Command::BuildFromPrd),
            command(Command::Continue),
            Button { is_enabled: is_on && !is_busy, ..pause },
            Button { look: Look::Danger, ..command(Command::StandDown) },
        ];
        let mut range = self.select(Field::AuditRange, "orgSetAudit", choices(&AUDIT_RANGES));
        if let Control::Select { is_enabled, .. } = &mut range.control {
            *is_enabled = is_on;
        }
        range.button = Some(Button {
            hint_key: Some("orgSetAuditHint"),
            icon: Some("download"),
            is_enabled: is_on,
            ..Button::new(Action::ExportAudit, "orgSetAuditExport")
        });
        let share = Row::Buttons(vec![Button::command(Command::ExportBundle), Button::command(Command::ImportBundle)]);
        let rows = status.into_iter().chain([Row::Buttons(buttons), Row::Field(range), share]).collect();
        Card { id: CardId::Actions, hint_key: (!is_on).then_some("orgSetActionsOff"), rows }
    }

    fn limits(&self) -> Card {
        let caps = &self.config.headcount_caps;
        let number = |field, label_key, hint_key, max: Option<u32>| {
            let hint = max.map_or(Text::key(hint_key), |max| Text::with(hint_key, &[("max", &max)]));
            Row::Field(FieldRow { hint: Some(hint), ..self.input(field, label_key, None) })
        };
        let rows = vec![
            number(Field::SeatsInFlight, "orgSetSeatsInFlight", "orgSetSeatsInFlightHint", Some(caps.seats_in_flight)),
            number(Field::Worktrees, "orgSetWorktrees", "orgSetWorktreesHint", Some(caps.worktrees)),
            number(Field::BackgroundSeats, "orgSetBackground", "orgSetBackgroundHint", Some(caps.background)),
            number(Field::EpicTokens, "orgSetEpicTokens", "orgSetEpicTokensHint", None),
        ];
        Card { id: CardId::Limits, hint_key: None, rows }
    }

    fn checkouts(&self) -> Card {
        let rows = vec![
            Row::Field(self.input(Field::Setup, "orgSetSetup", Some("npm run codegen".into())).hint("orgSetSetupHint")),
            self.list(Field::Links, "orgSetLink", "orgSetLinkHint", ".venv"),
            self.switch(Field::LinkDependencies, "orgSetLinkDeps", "orgSetLinkDepsHint"),
            self.switch(Field::CheckpointTrees, "orgSetTrees", "orgSetTreesHint"),
        ];
        Card { id: CardId::Checkouts, hint_key: Some("orgSetCheckoutsHint"), rows }
    }

    fn risk(&self) -> Card {
        let dependencies = &self.config.dependencies;
        let rows = [
            Some(self.list(Field::RiskyPaths, "orgSetRisky", "orgSetRiskyHint", "src/billing/**")),
            self.builtin(Item::BuiltinRiskyPaths, &self.config.builtin_risky_paths),
            Some(self.list(Field::AllowedLicenses, "orgSetAllow", "orgSetAllowHint", "GPL-3.0-only")),
            self.builtin(Item::BuiltinAllowedLicenses, &dependencies.builtin_allow),
            Some(self.list(Field::DeniedLicenses, "orgSetDeny", "orgSetDenyHint", "LGPL-*")),
            self.builtin(Item::BuiltinDeniedLicenses, &dependencies.builtin_deny),
            Some(self.switch(Field::AuditNpm, "orgSetAuditNpm", "orgSetAuditNpmHint")),
            Some(self.switch(Field::AuditCargo, "orgSetAuditCargo", "orgSetAuditCargoHint")),
        ];
        Card { id: CardId::Risk, hint_key: None, rows: rows.into_iter().flatten().collect() }
    }

    /// The models that are set up, after "none".
    fn model_choices(&self, none_key: &'static str) -> Vec<Choice> {
        std::iter::once(Choice::new("", Text::key(none_key))).chain(self.models.iter().map(|title| Choice::plain(title))).collect()
    }

    fn models(&self) -> Card {
        let tier = |(tier, label_key): (&'static str, &'static str)| {
            let field = Field::TierModels(tier);
            let used = self.settings.entries(field);
            let is_unknown = |title: &String| !self.models.is_empty() && !self.models.contains(title);
            let entries = used.iter().map(|title| (title.clone(), is_unknown(title).then(|| Text::key("orgSetModelMissing")))).collect();
            let mut left: Vec<Choice> = self.models.iter().filter(|title| !used.contains(title)).map(|title| Choice::plain(title)).collect();
            let is_enabled = !left.is_empty();
            left.insert(0, Choice::new("", Text::key("orgSetAddModel")));
            let adder = Box::new(Control::Select { choices: left, value: String::new(), is_enabled });
            let row = self.row(field, label_key, Control::List { entries, adder }).hint("orgSetTierHint");
            Row::Field(FieldRow { label: tier_label(row.label.clone()), ..row })
        };
        let roles = || {
            let role = |role: &'static str| {
                let row = self.select(Field::RoleModel(role), "orgSetNoPin", self.model_choices("orgSetNoPin"));
                Row::Field(FieldRow { label: Text::of("orgRole_", role), ..row })
            };
            ROLES.map(role).to_vec()
        };
        let pinned = Text::with("orgSetPinsCount", &[("count", &self.config.models.pins.len())]);
        let pins = self.item(Item::RoleModels, Text::key("orgSetPins"), vec![pinned], Vec::new(), roles);
        Card { id: CardId::Models, hint_key: Some("orgSetModelsHint"), rows: TIERS.map(tier).into_iter().chain([pins]).collect() }
    }

    /// Where the rows come from.
    fn origin(&self, rows: Rows, is_from_file: bool) -> Row {
        let text = if is_from_file { Text::key("orgSetRowsFile") } else { Text::with("orgSetRowsPreset", &[("preset", &self.config.preset)]) };
        let button = is_from_file.then(|| self.twice(Action::Reset(rows), "orgSetReset", "orgSetResetConfirm"));
        Row::Note { text, button, error: self.error(Field::Rows(rows)) }
    }

    fn teams(&self) -> Card {
        let team = |(index, team): (usize, &OrgConfigTeam)| {
            let lead = set(&team.lead).map_or(Text::key("orgSetNoLead"), |lead| Text::with("orgSetLedBy", &[("seat", &lead)]));
            let rows = || {
                let leads = std::iter::once(Choice::new("", Text::key("orgNone")));
                let leads = leads.chain(lead_candidates(self.config, &team.id).iter().map(|seat| Choice::plain(seat))).collect();
                vec![
                    Row::Field(self.input(Field::Team(index, TeamField::Name), "orgSetTeamName", None)),
                    Row::Field(self.select(Field::Team(index, TeamField::Lead), "orgSetLead", leads).hint("orgSetLeadHint")),
                    self.list(Field::Team(index, TeamField::Owns), "orgSetOwns", "orgSetOwnsHint", "src/server/**"),
                    Row::Buttons(vec![self.twice(Action::Remove(Rows::Teams, index), "orgSetRemoveTeam", "orgSetRemoveConfirm")]),
                ]
            };
            self.item(Item::Team(index), team.id.as_str().into(), vec![team.name.as_str().into(), lead], Vec::new(), rows)
        };
        let new = |field, label_key| self.input(Field::NewTeam(field), label_key, Some(Text::key(label_key)));
        let adder = Row::Adder(
            vec![new(TeamField::Id, "orgSetTeamId"), new(TeamField::Name, "orgSetTeamName")],
            Button { icon: Some("plus"), ..Button::new(Action::Add(Rows::Teams), "orgSetAddTeam") },
        );
        let rows = std::iter::once(self.origin(Rows::Teams, self.config.teams_from_file)).chain(self.config.teams.iter().enumerate().map(team)).chain([adder]);
        Card { id: CardId::Teams, hint_key: Some("orgSetTeamsHint"), rows: rows.collect() }
    }

    fn seats(&self) -> Card {
        let roles: Vec<Choice> = self.config.charters.iter().map(|charter| Choice::plain(&charter.name)).collect();
        let teams: Vec<Choice> = std::iter::once(Choice::new("", Text::key("orgNoTeam")))
            .chain(self.config.teams.iter().map(|team| Choice::new(&team.id, team.name.as_str().into())))
            .collect();
        let by_name: HashMap<&str, &str> = self.config.charters.iter().map(|charter| (charter.name.as_str(), charter.role.as_str())).collect();
        let seat = |(index, seat): (usize, &OrgConfigSeat)| {
            let role =
                by_name.get(seat.charter.as_str()).filter(|role| !role.is_empty()).map_or(seat.charter.as_str().into(), |role| Text::of("orgRole_", role));
            let team = set(&seat.team).map(|id| self.config.teams.iter().find(|team| team.id == id).map_or(id, |team| team.name.as_str()).into());
            let marks = [(seat.holder == OrgHolder::Human, "orgHumanSeat"), (seat.on_demand, "orgOnDemand"), (seat.background, "orgBackground")];
            let chips = marks.into_iter().filter(|(is_set, _)| *is_set).map(|(_, key)| (Text::key(key), None)).collect();
            self.item(Item::Seat(index), seat_title(seat).into(), std::iter::once(role).chain(team).collect(), chips, || {
                self.seat_rows(index, seat, &roles, &teams)
            })
        };
        let mut role = self.select(Field::NewSeat(SeatField::Charter), "orgSetCharter", roles.clone());
        if let Control::Select { choices, value, .. } = &mut role.control {
            choices.retain(|choice| !choice.value.is_empty());
            choices.insert(0, Choice::new("", Text::key("orgSetCharter")));
            value.clone_from(&self.settings.text(Field::NewSeat(SeatField::Charter)));
        }
        let adder = Row::Adder(
            vec![
                self.input(Field::NewSeat(SeatField::Id), "orgSetSeatId", Some(Text::key("orgSetSeatId"))),
                role,
                self.select(Field::NewSeat(SeatField::Team), "orgSetTeam", teams.clone()),
            ],
            Button { icon: Some("plus"), ..Button::new(Action::Add(Rows::Seats), "orgSetAddSeat") },
        );
        let rows = std::iter::once(self.origin(Rows::Seats, self.config.seats_from_file)).chain(self.config.seats.iter().enumerate().map(seat)).chain([adder]);
        Card { id: CardId::Seats, hint_key: Some("orgSetSeatsHint"), rows: rows.collect() }
    }

    fn seat_rows(&self, index: usize, seat: &OrgConfigSeat, roles: &[Choice], teams: &[Choice]) -> Vec<Row> {
        let field = |field| Field::Seat(index, field);
        let text = |name, label_key, hint_key| Row::Field(self.input(field(name), label_key, None).hint(hint_key));
        let tiers = std::iter::once(Choice::new("", Text::key("orgSetFromRole"))).chain(choices(&TIERS)).collect();
        let rows = [
            Some(text(SeatField::Id, "orgSetSeatId", "orgSetSeatIdHint")),
            Some(Row::Field(self.select(field(SeatField::Charter), "orgSetCharter", roles.to_vec()).hint("orgSetCharterHint"))),
            Some(Row::Field(self.select(field(SeatField::Team), "orgSetTeam", teams.to_vec()))),
            Some(Row::Field(self.select(field(SeatField::Tier), "orgSetTier", tiers))),
            Some(Row::Field(self.select(field(SeatField::Model), "orgModel", self.model_choices("orgSetFromRole")).hint("orgSetSeatModelHint"))),
            Some(Row::Field(self.select(field(SeatField::Holder), "orgSetHolder", choices(&HOLDERS)).hint("orgSetHolderHint"))),
            (seat.holder == OrgHolder::Human).then(|| text(SeatField::SlaHours, "orgSetSla", "orgSetSlaHint")),
            Some(text(SeatField::Count, "orgSetCount", "orgSetCountHint")),
            Some(text(SeatField::BudgetTokens, "orgSetSeatBudget", "orgSetSeatBudgetHint")),
            Some(self.switch(field(SeatField::OnDemand), "orgOnDemand", "orgSetOnDemandHint")),
            Some(self.switch(field(SeatField::Background), "orgBackground", "orgSetSeatBackgroundHint")),
            Some(Row::Buttons(vec![self.twice(Action::Remove(Rows::Seats, index), "orgSetRemoveSeat", "orgSetRemoveConfirm")])),
        ];
        rows.into_iter().flatten().collect()
    }

    fn roles(&self) -> Card {
        let role = |charter: &OrgConfigCharter| {
            let chips = [
                Some((Text::of("orgSetOrigin_", &charter.origin), None)),
                charter.candidate.then(|| (Text::key("orgSetCandidate"), Some("orgSetCandidateHint"))),
            ];
            let chips = chips.into_iter().flatten().collect();
            let rows = || self.role_rows(charter);
            self.item(Item::Role(charter.name.clone()), charter.name.as_str().into(), vec![Text::of("orgRole_", &charter.role)], chips, rows)
        };
        Card { id: CardId::Roles, hint_key: Some("orgSetRolesHint"), rows: self.config.charters.iter().map(role).collect() }
    }

    fn role_rows(&self, charter: &OrgConfigCharter) -> Vec<Row> {
        let writes = match &charter.write_scope {
            _ if charter.readonly => Text::key("orgSetReadOnly"),
            Some(paths) if !paths.is_empty() => paths.join(", ").into(),
            _ => Text::key("orgSetTicketScope"),
        };
        // A role of this workspace is edited where it is. Any other is copied here first.
        let can_customize = matches!(charter.origin.as_str(), "builtin" | "global") && set(&self.config.workspace).is_some();
        let open = Button { icon: Some("external-link"), ..Button::new(Action::OpenFile(charter.uri.clone()), "orgSetOpenFile") };
        let customize = can_customize.then(|| Button {
            icon: Some("square-pen"),
            hint_key: Some("orgSetCustomizeHint"),
            ..Button::new(Action::CustomizeRole(charter.name.clone()), "orgSetCustomize")
        });
        let facts = [
            Some(Row::Note { text: charter.description.as_str().into(), button: None, error: None }),
            Some(Row::Fact("orgSetMay", or_none(charter.authority.join(", ")))),
            Some(Row::Fact("orgSetWrites", writes)),
            Some(Row::Fact("orgSetHeldBy", or_none(charter.seats.join(", ")))),
            set(&charter.model).map(|model| Row::Fact("orgModel", model.into())),
            Some(Row::Buttons(std::iter::once(open).chain(customize).collect())),
        ];
        facts.into_iter().flatten().collect()
    }

    fn roadmap(&self) -> Card {
        let Some(roadmap) = self.settings.insights.as_ref().and_then(|insights| insights.roadmap.as_ref()) else {
            return Card { id: CardId::Roadmap, hint_key: Some("orgSetRoadmapNone"), rows: Vec::new() };
        };
        let day = |time| js::truncate(&format_time(time), 10).to_string();
        let cap = roadmap.budget_tokens.filter(|tokens| *tokens > 0).map_or(Text::key("orgNone"), |tokens| format_tokens(tokens).into());
        let period =
            vec![("start", day(roadmap.start).into()), ("end", day(roadmap.end).into()), ("spent", format_tokens(roadmap.spent_tokens).into()), ("cap", cap)];
        let note = |text| Row::Note { text, button: None, error: None };
        let step = |step: &OrgRoadmapItem| {
            let state = if step.state.is_empty() { "planned".into() } else { step.state.replace('_', " ") };
            Row::Step([step.title.clone(), step.milestone.clone(), set(&step.epic_id).map_or(state.clone(), |epic| format!("{epic} · {state}"))])
        };
        let head = [note(roadmap.goal.as_str().into()), note(Text::Key("orgSetRoadmapPeriod", period))];
        Card { id: CardId::Roadmap, hint_key: None, rows: head.into_iter().chain(roadmap.items.iter().map(step)).collect() }
    }

    fn scorecards(&self) -> Card {
        let scores = self.settings.insights.as_ref().map(|insights| insights.scorecards.as_slice()).unwrap_or_default();
        let score = |score: &OrgScorecardView| {
            Row::Score([
                score.seat.clone(),
                score.tickets.to_string(),
                rate(&score.first_pass),
                rate(&score.red_oracle),
                rate(&score.reopen),
                score.bounces.to_string(),
                score.reverts.to_string(),
                format_tokens(score.tokens),
            ])
        };
        let hint_key = if scores.is_empty() { "orgLedgerEmpty" } else { "orgSetScorecardsHint" };
        Card { id: CardId::Scorecards, hint_key: Some(hint_key), rows: scores.iter().map(score).collect() }
    }

    fn files(&self) -> Card {
        let (file, paths) = (&self.config.file, &self.config.paths);
        let facts = [
            ("orgSetFileOrg", file.path.as_str()),
            ("orgSetFileRoles", &paths.roles_dir),
            ("orgSetFileGlobalRoles", &paths.global_roles_dir),
            ("orgSetFileAdr", &paths.adr_dir),
            ("orgSetFileState", paths.state_dir.as_deref().unwrap_or_default()),
        ];
        let open = set(&file.uri).map(|uri| {
            if file.exists {
                Button { icon: Some("external-link"), ..Button::new(Action::OpenFile(uri.into()), "orgSetOpenYaml") }
            } else {
                Button { icon: Some("plus"), ..Button::new(Action::CreateFile, "orgSetCreateYaml") }
            }
        });
        let refresh = Button { icon: Some("refresh-cw"), ..Button::new(Action::Refresh, "orgRefresh") };
        let facts = facts.into_iter().filter(|(_, path)| !path.is_empty()).map(|(key, path)| Row::Fact(key, path.into()));
        Card { id: CardId::Files, hint_key: None, rows: facts.chain([Row::Buttons(open.into_iter().chain([refresh]).collect())]).collect() }
    }
}
