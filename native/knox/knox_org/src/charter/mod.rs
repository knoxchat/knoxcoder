// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The charters of the roles (ORG-005): Markdown files with a YAML head, a superset of [`CustomAgent`].
//!
//! ```yaml
//! name: tech-lead                  # what a seat names; the name of the file without it
//! description: Owns a component    # one line
//! role: tech-lead                  # a role; a file without one is a custom agent
//! tier: top                        # low, mid or top
//! tools: [builtin_read_file]       # optional: only these tools
//! readonly: true                   # optional; always true for a role that never writes
//! model: my-model                  # optional title of a model
//! authority: [pr.approve]          # the actions that it claims
//! forbids: [code.write]            # the actions that it gives up; stronger than `authority`
//! writeScope: ["docs/**"]          # optional: writes only here
//! memoryScope: [project, role:tech-lead]
//! outputSchema: review             # what the seat returns
//! budgetDefault: { tokens: 60000, maxSteps: 16 }
//! escalatesTo: engineering-manager # a role or `ceo`
//! status: candidate                # optional: not staffed yet (ORG-142)
//! ```
//!
//! What a role may do is decided here, in [`ceiling`], and nowhere else. A charter can only narrow it, so no file makes an
//! engineer land or a reviewer write code (contract I-4, I-5). There is no action for changing `org.yaml` or a charter: only the
//! CEO does that.

pub(crate) mod custom_agent;
#[cfg(test)]
mod tests;

pub use custom_agent::{CustomAgent, split_front_matter};

use crate::chart::OrgPreset;
use crate::shape::{self, Shape, defaulted, integer, list, object, optional, required, text};
use crate::types::{CEO_SEAT_ID, OrgRole, SeatTier, scope_path};
use crate::workflow::ActorRole;
use anyhow::Context;
use custom_agent::{file_stem, is_name, split_commas};
use indexmap::IndexMap;
use knox_types::ide::Ide;
use knox_util::{js, paths, uri};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::LazyLock;

crate::types::texts! {
    /// What the separation of duties is about.
    OrgAction {
        EpicOpen = "epic.open",
        TicketCreate = "ticket.create",
        TicketEdit = "ticket.edit",
        TicketAssign = "ticket.assign",
        TicketPriorityHigh = "ticket.priority.high",
        ScopeRequest = "scope.request",
        ScopeApprove = "scope.approve",
        RfcWrite = "rfc.write",
        RfcApprove = "rfc.approve",
        DesignVeto = "design.veto",
        SpikeWrite = "spike.write",
        /// Interface stubs, only on a contract ticket (ORG-064).
        ContractWrite = "contract.write",
        CodeWrite = "code.write",
        TestsWrite = "tests.write",
        DocsWrite = "docs.write",
        PrApprove = "pr.approve",
        PrRequestChanges = "pr.request_changes",
        SecuritySignoff = "security.signoff",
        MergeBlock = "merge.block",
        Land = "land",
        Revert = "revert",
        IncidentOpen = "incident.open",
        ReleasePropose = "release.propose",
        MemoryWrite = "memory.write",
        FeatureAccept = "feature.accept",
        DecisionOpen = "decision.open",
        DepartmentPause = "department.pause",
    }

    /// What a seat may be asked to return.
    CharterOutput {
        Summary = "summary",
        StatusReport = "status_report",
        Plan = "plan",
        Rfc = "rfc",
        ChangeRequest = "change_request",
        Review = "review",
        TestReport = "test_report",
        SecurityReview = "security_review",
        LandReport = "land_report",
        Incident = "incident",
        DocsChange = "docs_change",
        MemoryEntries = "memory_entries",
        Findings = "findings",
    }

    /// Where a charter comes from; an earlier one hides a later one of the same name.
    CharterOrigin { Workspace = "workspace", Global = "global", Builtin = "builtin", Legacy = "legacy" }

    /// Of a file that is written into the workspace.
    CharterStatus { Active = "active", Candidate = "candidate" }
}

/// The most that a role may ever do (`ROLE_AUTHORITY_CEILING`).
pub fn ceiling(role: OrgRole) -> &'static [OrgAction] {
    use OrgAction::*;
    match role {
        OrgRole::HeadOfEngineering => &[EpicOpen, TicketCreate, TicketEdit, TicketPriorityHigh, RfcApprove, DecisionOpen, DepartmentPause],
        OrgRole::ProductManager => &[TicketCreate, TicketEdit, FeatureAccept, DecisionOpen],
        OrgRole::Architect => &[RfcWrite, RfcApprove, DesignVeto, SpikeWrite, ContractWrite, DecisionOpen],
        OrgRole::EngineeringManager => &[TicketCreate, TicketEdit, TicketAssign, ScopeApprove, DecisionOpen],
        OrgRole::TechLead => &[TicketCreate, TicketEdit, ScopeApprove, PrApprove, PrRequestChanges],
        // A second engineer reviews paths that nobody owns.
        OrgRole::Engineer => &[CodeWrite, TestsWrite, ScopeRequest, PrApprove, PrRequestChanges],
        OrgRole::Qa => &[TicketCreate, TestsWrite, PrRequestChanges],
        OrgRole::Security => &[TicketCreate, SecuritySignoff, MergeBlock],
        OrgRole::Release => &[Land, Revert, ReleasePropose],
        OrgRole::Sre => &[TicketCreate, IncidentOpen, Revert, CodeWrite],
        OrgRole::Writer => &[DocsWrite],
        OrgRole::Librarian => &[MemoryWrite],
        // Only at L0; the workflow looks at the risk.
        OrgRole::Scout => &[PrApprove],
    }
}

/// Whether a role may write files at all. The Architect only on a spike or a contract ticket, which the policy checks.
pub fn role_writes(role: OrgRole) -> bool {
    use OrgRole::{Architect, Engineer, Qa, Release, Sre, Writer};
    matches!(role, Architect | Engineer | Qa | Release | Sre | Writer)
}

pub const TEST_GLOBS: &[&str] = &["**/*.test.*", "**/*.spec.*", "**/test/**", "**/tests/**", "**/__tests__/**", "**/testdata/**"];
pub const DOC_GLOBS: &[&str] = &["docs/**", "**/*.md", "**/*.mdx", "**/*.rst", "**/*.txt"];

/// The files that a role can never go beyond; `None` leaves it to the scope of the ticket.
fn write_ceiling(role: OrgRole) -> Option<&'static [&'static str]> {
    match role {
        OrgRole::Qa => Some(TEST_GLOBS),
        OrgRole::Writer => Some(DOC_GLOBS),
        _ => None,
    }
}

/// Whom a role asks when it cannot go on (`DEFAULT_ESCALATION`).
pub fn default_escalation(role: OrgRole) -> ActorRole {
    match role {
        OrgRole::HeadOfEngineering => ActorRole::Ceo,
        OrgRole::TechLead | OrgRole::Writer | OrgRole::Scout => ActorRole::Seat(OrgRole::EngineeringManager),
        OrgRole::Engineer => ActorRole::Seat(OrgRole::TechLead),
        _ => ActorRole::Seat(OrgRole::HeadOfEngineering),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharterBudget {
    pub tokens: Option<i64>,
    pub max_steps: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Charter {
    /// The shipped ones have the name of their role.
    pub name: String,
    pub description: String,
    /// The body: the system prompt.
    pub prompt: String,
    pub role: OrgRole,
    pub tier: SeatTier,
    /// Only these tools; `None` is all that the role allows.
    pub tools: Option<Vec<String>>,
    /// Always true for a role that never writes.
    pub readonly: bool,
    pub model: Option<String>,
    /// What it claims, within the ceiling and without what it forbids, in the order of [`OrgAction`].
    pub authority: Vec<OrgAction>,
    pub forbids: Vec<OrgAction>,
    /// Where it may write: nowhere when empty, the scope of the ticket when `None`.
    pub write_scope: Option<Vec<String>>,
    pub memory_scope: Vec<String>,
    pub output: CharterOutput,
    pub budget: CharterBudget,
    pub escalates_to: ActorRole,
    pub origin: CharterOrigin,
    pub source: String,
    /// What it claimed beyond the ceiling.
    pub dropped_authority: Vec<OrgAction>,
    /// Hired or imported, and not proven on the bench: never staffed (ORG-142, ORG-144).
    pub candidate: bool,
}

fn sorted(mut actions: Vec<OrgAction>) -> Vec<OrgAction> {
    actions.sort_unstable();
    actions.dedup();
    actions
}

/// What a role that claims and forbids these actions may do, and what the ceiling took away.
pub fn effective_authority(role: OrgRole, claimed: Option<&[OrgAction]>, forbids: &[OrgAction]) -> (Vec<OrgAction>, Vec<OrgAction>) {
    let ceiling = ceiling(role);
    let (within, beyond): (Vec<OrgAction>, Vec<OrgAction>) = claimed.unwrap_or(ceiling).iter().partition(|action| ceiling.contains(action));
    (sorted(within.into_iter().filter(|action| !forbids.contains(action)).collect()), sorted(beyond))
}

/// A glob that the ceiling does not have word for word is dropped: whether one glob is inside another is not worth a guess.
fn effective_write_scope(role: OrgRole, readonly: bool, claimed: Option<Vec<String>>) -> Option<Vec<String>> {
    if readonly {
        return Some(Vec::new());
    }
    match (write_ceiling(role), claimed) {
        (None, claimed) => claimed,
        (Some(ceiling), None) => Some(ceiling.iter().map(ToString::to_string).collect()),
        (Some(ceiling), Some(claimed)) => Some(claimed.into_iter().filter(|glob| ceiling.contains(&glob.as_str())).collect()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    name: Option<String>,
    description: Option<String>,
    role: OrgRole,
    tier: SeatTier,
    tools: Option<Value>,
    readonly: Option<bool>,
    model: Option<String>,
    authority: Option<Vec<OrgAction>>,
    forbids: Vec<OrgAction>,
    write_scope: Option<Vec<String>>,
    memory_scope: Option<Vec<String>>,
    output_schema: CharterOutput,
    budget_default: CharterBudget,
    escalates_to: Option<String>,
    status: CharterStatus,
}

fn head_shape() -> &'static Shape {
    static SHAPE: LazyLock<Shape> = LazyLock::new(|| {
        let actions = || list(Shape::OneOf(OrgAction::TEXTS)).max(OrgAction::ALL.len());
        let role = || Shape::OneOf(OrgRole::TEXTS);
        let memory =
            text().pattern_or(r"^(project|(team|role|file|ticket):[^\s]{1,200})$", "expected project | team:<id> | role:<id> | file:<path> | ticket:<id>");
        let budget = object(vec![optional("tokens", integer().positive().max(10_000_000)), optional("maxSteps", integer().positive().max(200))]);
        object(vec![
            optional("name", text().trimmed().rule(is_name, "expected a charter name")),
            optional("description", text().trimmed().max(500)),
            required("role", role()),
            defaulted("tier", Shape::OneOf(SeatTier::TEXTS), "mid"),
            optional("tools", Shape::Union(vec![list(text()).into(), text().into()])),
            optional("readonly", Shape::Boolean),
            optional("model", shape::line(256)),
            optional("authority", actions()),
            defaulted("forbids", actions(), json!([])),
            optional("writeScope", list(scope_path()).max(100)),
            optional("memoryScope", list(memory).max(20)),
            defaulted("outputSchema", Shape::OneOf(CharterOutput::TEXTS), "summary"),
            defaulted("budgetDefault", budget.strict(), json!({})),
            optional("escalatesTo", Shape::Union(vec![role(), Shape::OneOf(&[CEO_SEAT_ID])])),
            defaulted("status", Shape::OneOf(CharterStatus::TEXTS), "active"),
        ])
        .strict()
        .into()
    });
    &SHAPE
}

impl Charter {
    /// The text of its file as it is now.
    pub fn text(&self) -> anyhow::Result<String> {
        match shipped_text(&self.source) {
            Some(text) => Ok(text.into()),
            None => std::fs::read_to_string(uri::to_path(&self.source)).with_context(|| format!("cannot read {}", self.source)),
        }
    }

    /// Reads one file. A file without a role is a custom agent.
    pub fn parse(source_text: &str, source: &str, origin: CharterOrigin) -> Result<Self, String> {
        let Some((meta, body)) = split_front_matter(source_text) else { return Err("frontmatter is not valid YAML".into()) };
        if !meta.contains_key("role") {
            let agent = CustomAgent::parse(source_text, source).ok_or("not a charter or custom agent (missing name or body)")?;
            return Ok(agent.into());
        }
        let head = head_shape().parse(&Value::Object(meta)).map_err(|issues| shape::describe(&issues, 5))?;
        let head: Head = serde_json::from_value(head).map_err(|error| error.to_string())?;
        let name = head.name.unwrap_or_else(|| file_stem(source).to_string());
        if !is_name(&name) {
            return Err(format!("name: invalid charter name \"{name}\""));
        }
        let prompt = js::trim(body).to_string();
        if prompt.is_empty() {
            return Err("charter body is empty".into());
        }
        let role = head.role;
        let readonly = head.readonly == Some(true) || !role_writes(role);
        let (authority, dropped_authority) = effective_authority(role, head.authority.as_deref(), &head.forbids);
        let tools = match head.tools {
            Some(Value::String(tools)) => split_commas(&tools),
            Some(Value::Array(tools)) => tools.iter().filter_map(Value::as_str).map(js::trim).filter(|name| !name.is_empty()).map(str::to_string).collect(),
            _ => Vec::new(),
        };
        let escalates_to = head.escalates_to.map(|to| OrgRole::parse(&to).map_or(ActorRole::Ceo, ActorRole::Seat));
        Ok(Self {
            name,
            description: head.description.unwrap_or_default(),
            prompt,
            role,
            tier: head.tier,
            tools: Some(tools).filter(|tools| !tools.is_empty()),
            readonly,
            model: head.model,
            authority,
            forbids: sorted(head.forbids),
            write_scope: effective_write_scope(role, readonly, head.write_scope),
            memory_scope: head.memory_scope.unwrap_or_else(|| vec!["project".into(), format!("role:{role}")]),
            output: head.output_schema,
            budget: head.budget_default,
            escalates_to: escalates_to.unwrap_or_else(|| default_escalation(role)),
            origin,
            source: source.into(),
            dropped_authority,
            candidate: head.status == CharterStatus::Candidate,
        })
    }

    /// Whether it may do this.
    pub fn can(&self, action: OrgAction) -> bool {
        self.authority.contains(&action)
    }
}

/// A custom agent works as an engineer that cannot review.
impl From<CustomAgent> for Charter {
    fn from(agent: CustomAgent) -> Self {
        let CustomAgent { name, description, prompt, tools, readonly, model, source } = agent;
        let authority = if readonly { Vec::new() } else { sorted(vec![OrgAction::CodeWrite, OrgAction::TestsWrite, OrgAction::ScopeRequest]) };
        Self {
            name,
            description,
            prompt,
            role: OrgRole::Engineer,
            tier: SeatTier::Mid,
            tools,
            readonly,
            model,
            authority,
            forbids: Vec::new(),
            write_scope: readonly.then(Vec::new),
            memory_scope: vec!["project".into()],
            output: CharterOutput::Summary,
            budget: CharterBudget::default(),
            escalates_to: default_escalation(OrgRole::Engineer),
            origin: CharterOrigin::Legacy,
            source,
            dropped_authority: Vec::new(),
            candidate: false,
        }
    }
}

// Loading

/// Below a workspace folder.
pub const WORKSPACE_ROLES_DIR: &str = ".knoxcoder/org/roles";

/// A problem or a note about one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharterNote {
    pub source: String,
    pub message: String,
}

/// The charters that a workspace sees, by name.
#[derive(Clone, Debug, Default)]
pub struct CharterSet {
    pub charters: IndexMap<String, Charter>,
    /// Files that cannot be used; people see them like the errors of `config.yaml`.
    pub errors: Vec<CharterNote>,
    /// Actions that a ceiling took away.
    pub warnings: Vec<CharterNote>,
}

macro_rules! shipped {
    ($($name:literal),*) => { &[$((concat!($name, ".md"), include_str!(concat!("../../charters/", $name, ".md")))),*] };
}

type Shipped = &'static [(&'static str, &'static str)];

const BUILTIN: Shipped = shipped!(
    "architect",
    "engineer",
    "engineering-manager",
    "head-of-engineering",
    "librarian",
    "product-manager",
    "qa",
    "release",
    "scout",
    "security",
    "sre",
    "tech-lead",
    "writer"
);

fn preset_files(preset: OrgPreset) -> Shipped {
    match preset {
        OrgPreset::Rust => shipped!("presets/rust/api-steward", "presets/rust/borrowck-specialist", "presets/rust/rust-reviewer"),
        OrgPreset::Systems => shipped!("presets/systems/bisect-specialist", "presets/systems/bring-up-engineer"),
        _ => &[],
    }
}

/// The text of a charter that ships with Knox, by its [`Charter::source`].
pub fn shipped_text(source: &str) -> Option<&'static str> {
    let name = source.strip_prefix("builtin/")?;
    let files = OrgPreset::ALL.iter().flat_map(|preset| preset_files(*preset)).chain(BUILTIN);
    files.into_iter().find(|(file, _)| *file == name).map(|(_, text)| *text)
}

impl CharterSet {
    /// The first charter of a name stays.
    fn add(&mut self, text: &str, source: &str, origin: CharterOrigin) {
        match Charter::parse(text, source, origin) {
            Ok(charter) => {
                if !charter.dropped_authority.is_empty() {
                    let dropped: Vec<&str> = charter.dropped_authority.iter().map(|action| action.as_str()).collect();
                    let message = format!("role {} cannot claim: {}", charter.role, dropped.join(", "));
                    self.warnings.push(CharterNote { source: source.into(), message });
                }
                self.insert(charter);
            }
            Err(message) => self.errors.push(CharterNote { source: source.into(), message }),
        }
    }

    fn insert(&mut self, charter: Charter) {
        self.charters.entry(charter.name.clone()).or_insert(charter);
    }

    fn shipped(files: Shipped) -> Self {
        let mut set = Self::default();
        files.iter().for_each(|(name, text)| set.add(text, &format!("builtin/{name}"), CharterOrigin::Builtin));
        set
    }

    /// The charters that ship with Knox, one per role.
    pub fn builtin() -> Self {
        Self::shipped(BUILTIN)
    }

    /// What a preset ships in addition; nothing for most.
    pub fn of_preset(preset: OrgPreset) -> Self {
        Self::shipped(preset_files(preset))
    }

    /// Adds the charters that are not there yet, and all notes.
    pub fn extend(&mut self, other: Self) {
        other.charters.into_values().for_each(|charter| self.insert(charter));
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
    }

    /// With what the preset ships in addition (`withPresetCharters`).
    pub fn staffed_from(&self, preset: OrgPreset) -> Self {
        let mut charters = self.clone();
        charters.extend(Self::of_preset(preset));
        charters
    }

    /// Those of the workspace, then of `~/.knoxcoder/org/roles`, then the shipped ones, then custom agents.
    pub async fn load(ide: &dyn Ide, agents: Vec<CustomAgent>) -> Self {
        let mut set = Self::default();
        // Without a readable workspace there are still the others.
        for dir in ide.workspace_dirs().await.unwrap_or_default() {
            set.load_dir(ide, &uri::to_path(&dir).join(WORKSPACE_ROLES_DIR), CharterOrigin::Workspace).await;
        }
        set.load_dir(ide, &paths::global().join("org/roles"), CharterOrigin::Global).await;
        set.extend(Self::builtin());
        agents.into_iter().for_each(|agent| set.insert(agent.into()));
        set
    }

    async fn load_dir(&mut self, ide: &dyn Ide, dir: &Path, origin: CharterOrigin) {
        let dir = uri::from_path(dir);
        // Mostly the folder does not exist.
        let Ok(mut entries) = ide.list_dir(&dir).await else { return };
        entries.sort_by(|a, b| js::locale_compare(&a.0, &b.0));
        for (name, _) in entries.iter().filter(|(name, _)| name.to_lowercase().ends_with(".md")) {
            let source = format!("{dir}/{name}");
            match ide.read_file(&source).await {
                Ok(text) => self.add(&text, &source, origin),
                Err(error) => self.errors.push(CharterNote { source, message: error.to_string() }),
            }
        }
    }
}
