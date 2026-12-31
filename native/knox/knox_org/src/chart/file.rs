// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What an `org.yaml` may say, before the rules about the whole.

use super::{ConfigValidationError, HEADCOUNT, Headcount, MAX_BACKGROUND, MAX_SEATS_IN_FLIGHT, MAX_WORKTREES, Models, PRESET_SETTINGS, fatal};
use crate::shape::{Shape, defaulted, integer, line, list, object, optional, record, required, text};
use crate::types::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SeatSpec {
    pub id: Option<String>,
    pub charter: String,
    pub team: Option<String>,
    pub tier: Option<SeatTier>,
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Holder::is_agent")]
    pub holder: Holder,
    /// How long a person has before a reminder (ORG-145).
    pub sla_hours: Option<i64>,
    pub budget_tokens: Option<i64>,
    /// Staffed only when a rule asks for the role.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub on_demand: bool,
    /// Works between turns and counts against `headcount.background`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// That many seats: `<id>-1`, `<id>-2`, …
    pub count: Option<u32>,
}

impl Holder {
    fn is_agent(&self) -> bool {
        *self == Self::Agent
    }
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TeamSpec {
    pub id: String,
    pub name: String,
    pub lead: Option<String>,
    pub owns: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeadcountSpec {
    pub seats_in_flight: Option<i64>,
    pub worktrees: Option<i64>,
    pub background: Option<i64>,
}

#[derive(Default, Deserialize)]
pub(crate) struct AuditSpec {
    pub npm: Option<bool>,
    pub cargo: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct DependenciesSpec {
    pub allow_licenses: Vec<String>,
    pub deny_licenses: Vec<String>,
    pub audit: AuditSpec,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BudgetSpec {
    pub epic_tokens: Option<i64>,
}

/// How the checkout of a ticket is made runnable (ORG-151).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TreeSetup {
    /// What the trees of tickets and of the queue are made from (ORG-190).
    pub trees: Option<TreeSource>,
    /// Runs in each new checkout, for example an install.
    pub setup: Option<String>,
    /// Paths that git does not track and that are linked from the workspace (`.venv`, test data).
    pub link: Vec<String>,
    /// Links `node_modules` beside each `package.json`; `None` is yes.
    pub link_dependencies: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct OrgFile {
    pub dependencies: DependenciesSpec,
    pub preset: Option<String>,
    pub headcount: HeadcountSpec,
    pub worktree: TreeSetup,
    pub budget: BudgetSpec,
    pub models: Models,
    pub risky_paths: Vec<String>,
    pub teams: Option<Vec<TeamSpec>>,
    pub seats: Option<Vec<SeatSpec>>,
}

fn is_plain_path(path: &str) -> bool {
    let has_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && path.as_bytes().get(1) == Some(&b':');
    let is_plain = |part: &str| !matches!(part, ".." | "." | "" | ".git" | ".knoxcoder");
    !path.starts_with(['/', '\\']) && !has_drive && path.split(['/', '\\']).all(is_plain)
}

fn org_shape() -> &'static Shape {
    static SHAPE: LazyLock<Shape> = LazyLock::new(|| {
        let seat = object(vec![
            optional("id", seat_id()),
            required("charter", line(48)),
            optional("team", team_id()),
            optional("tier", Shape::OneOf(SeatTier::TEXTS)),
            optional("model", line(256)),
            defaulted("holder", Shape::OneOf(Holder::TEXTS), "agent"),
            optional("slaHours", integer().min(1).max(24 * 14)),
            optional("budgetTokens", integer().positive().max(100_000_000)),
            defaulted("onDemand", Shape::Boolean, false),
            defaulted("background", Shape::Boolean, false),
            optional("count", integer().min(1).max(16)),
        ]);
        let team = object(vec![
            required("id", team_id()),
            required("name", line(200)),
            optional("lead", seat_id()),
            defaulted("owns", list(scope_path()).max(200), json!([])),
        ]);
        let headcount = object(vec![
            optional("seatsInFlight", integer().min(1).max(MAX_SEATS_IN_FLIGHT)),
            optional("worktrees", integer().min(1).max(MAX_WORKTREES)),
            optional("background", integer().min(0).max(MAX_BACKGROUND)),
        ]);
        let titles = || list(line(256)).max(8);
        let models = object(vec![
            optional("low", titles()),
            optional("mid", titles()),
            optional("top", titles()),
            optional("pins", record(Shape::OneOf(OrgRole::TEXTS), line(256))),
        ]);
        let licenses = || list(line(64)).max(100);
        let audit = object(vec![optional("npm", Shape::Boolean), optional("cargo", Shape::Boolean)]);
        let dependencies = object(vec![optional("allowLicenses", licenses()), optional("denyLicenses", licenses()), optional("audit", audit.strict())]);
        let link = text().trimmed().min(1).max(500).rule(is_plain_path, "must be a plain path inside the workspace");
        let worktree = object(vec![
            optional("setup", line(1_000)),
            optional("link", list(link).max(50)),
            optional("linkDependencies", Shape::Boolean),
            optional("trees", Shape::OneOf(TreeSource::TEXTS)),
        ]);
        object(vec![
            required("version", Shape::OneNumberOf(&[1])),
            optional("dependencies", dependencies.strict()),
            optional("preset", Shape::OneOf(PRESET_SETTINGS)),
            optional("headcount", headcount.strict()),
            optional("worktree", worktree.strict()),
            optional("budget", object(vec![optional("epicTokens", integer().min(0).max(1_000_000_000))]).strict()),
            optional("models", models.strict()),
            optional("riskyPaths", list(scope_path()).max(200)),
            optional("teams", list(team.strict()).max(50)),
            optional("seats", list(seat.strict()).max(100)),
        ])
        .strict()
        .into()
    });
    &SHAPE
}

impl HeadcountSpec {
    pub fn resolve(&self) -> Headcount {
        let or = |number: Option<i64>, default: usize| number.and_then(|number| usize::try_from(number).ok()).unwrap_or(default);
        Headcount {
            seats_in_flight: or(self.seats_in_flight, HEADCOUNT.seats_in_flight),
            worktrees: or(self.worktrees, HEADCOUNT.worktrees),
            background: or(self.background, HEADCOUNT.background),
        }
    }
}

impl OrgFile {
    /// Checks each part of a file; `source` is its name in the messages.
    pub fn parse(file: &Value, source: &str) -> Result<Self, Vec<ConfigValidationError>> {
        let named = |issue: &dyn std::fmt::Display| fatal(format!("{source}: {issue}"));
        let file = org_shape().parse(file).map_err(|issues| issues.iter().take(10).map(|issue| named(issue)).collect::<Vec<_>>())?;
        serde_json::from_value(file).map_err(|error| vec![named(&error)])
    }
}
