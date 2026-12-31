// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes: verified ways to do a task again (`core/context/memory/recipes`).
//!
//! A turn that changed files and whose check passed is kept as a [`Recipe`]: the request, and per file the hash of a
//! checkpoint blob, never the bytes. A second success or the user's approval makes it `verified`, and only a verified one
//! is ever offered or replayed. Finding one is lexical and local (AGENTS.md). Everything that touches files, runs a
//! command or asks a model goes through a trait that the app implements with its normal tools.

pub mod adapt;
pub mod agent_view;
pub mod budget;
pub mod bundle;
pub mod capture;
pub mod compose;
pub mod family;
pub mod feedback;
pub mod hint;
pub mod inspector;
pub mod intent;
pub mod matcher;
pub mod memory_link;
pub mod merge3;
pub mod metrics;
pub mod paths;
pub mod ports;
pub mod preconditions;
pub mod preview;
pub mod promotion;
pub mod replay;
pub mod self_review;
pub mod skill;
pub mod slots;
pub mod store;
pub mod surface;
#[cfg(test)]
pub(crate) mod tests;

use crate::types::text_enum;
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

text_enum! {
    /// Where a recipe is in its life. Only a verified one is offered; a retired one never comes back.
    Status { Candidate = "candidate", Verified = "verified", Quarantined = "quarantined", Retired = "retired" } else Candidate
}

text_enum! {
    /// Where a recipe applies. Global takes the user's explicit consent (MC-53).
    Scope { Project = "project", Global = "global" } else Project
}

text_enum! {
    /// What proved the work.
    OracleKind { Build = "build", Test = "test", Lsp = "lsp", User = "user" } else User
}

text_enum! {
    StepKind { WriteFile = "write_file", DeleteFile = "delete_file", Command = "command" } else Command
}

text_enum! {
    /// What a part that varies stands for. A kind that this version does not know takes any safe word.
    SlotKind { Identifier = "identifier", Path = "path", Package = "package", Text = "text" } else Text
}

/// A part of a recipe that varies between its runs: the name of a component, a package, a path.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slot {
    pub name: String,
    pub kind: SlotKind,
    /// Values that earlier runs had.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    /// What another version of Knox wrote beside them.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// What has to hold in the workspace before a replay (`preconditions`). The kind stays a string: one that this version does
/// not know has to be seen, because it refuses the replay.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Precondition {
    pub kind: String,
    pub value: String,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

impl Precondition {
    pub fn new(kind: &str, value: &str) -> Self {
        Self { kind: kind.into(), value: value.into(), more: Map::new() }
    }
}

/// One step. A file step points at the blob of a checkpoint by its SHA-256.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Step {
    pub kind: StepKind,
    /// Relative to the workspace, with `/`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob_hash: Option<String>,
    /// The file before the recipe ran; without it the recipe created the file. A replay compares it with the disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_blob_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl Step {
    pub fn command(command: &str) -> Self {
        Self { kind: StepKind::Command, command: Some(command.into()), ..Self::default() }
    }

    pub fn is_file(&self) -> bool {
        self.kind != StepKind::Command
    }

    /// The path of a file step.
    pub fn file(&self) -> Option<&str> {
        self.path.as_deref().filter(|path| self.is_file() && !path.is_empty())
    }

    /// The path, or the command of a step without one.
    pub fn subject(&self) -> &str {
        self.path.as_deref().or(self.command.as_deref()).unwrap_or_default()
    }
}

/// The check that passed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Oracle {
    pub kind: OracleKind,
    pub passed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// What the replays of a recipe did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stats {
    pub replays: i64,
    pub ok: i64,
    pub reverted: i64,
    pub failed_verify: i64,
}

impl std::ops::AddAssign for Stats {
    fn add_assign(&mut self, other: Self) {
        self.replays += other.replays;
        self.ok += other.ok;
        self.reverted += other.reverted;
        self.failed_verify += other.failed_verify;
    }
}

/// A stored recipe, in the shape that the pages read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Recipe {
    /// SHA-256 of what the recipe does ([`store::canonical_id`]).
    pub id: String,
    pub project_id: String,
    pub scope: Scope,
    pub status: Status,
    pub title: String,
    pub intent_text: String,
    pub intent_fingerprint: String,
    /// The procedure that this recipe is a variant of ([`family`]). Rows from before there were families have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family_id: Option<String>,
    pub slots: Vec<Slot>,
    /// What this variant had in its slots.
    pub slot_values: IndexMap<String, String>,
    pub preconditions: Vec<Precondition>,
    pub steps: Vec<Step>,
    pub source_checkpoint_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle: Option<Oracle>,
    pub stats: Stats,
    /// How often exactly this work was captured after a check that passed.
    pub capture_count: i64,
    /// When the user accepted the diff that the recipe came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_accepted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    /// The fact that describes the recipe ([`memory_link`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<i64>,
    pub pinned: bool,
    pub notes: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_replayed_at: Option<String>,
    /// MEM-39: how the turns ended that had the recipe as a hint. Its replays are counted in `stats`; Value adds both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub helpful_count: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unhelpful_count: Option<f64>,
}

impl Recipe {
    /// Whether the recipe still takes part: captures count for it, and its blobs are of use.
    pub fn is_live(&self) -> bool {
        matches!(self.status, Status::Candidate | Status::Verified)
    }

    /// The start of the id, for people.
    pub fn short_id(&self) -> &str {
        knox_util::js::truncate(&self.id, 8)
    }

    /// The title, else the id.
    pub fn name(&self) -> &str {
        if self.title.is_empty() { self.short_id() } else { &self.title }
    }

    /// The title, else the request, else the id.
    pub fn label(&self) -> &str {
        [self.title.as_str(), &self.intent_text].into_iter().find(|text| !text.is_empty()).unwrap_or_else(|| self.short_id())
    }

    /// The paths of all steps, in order.
    pub fn step_paths(&self) -> impl Iterator<Item = &str> {
        self.steps.iter().filter_map(|step| step.path.as_deref()).filter(|path| !path.is_empty())
    }

    /// Distinct hashes of the blobs that the recipe needs.
    pub fn blob_hashes(&self) -> IndexSet<&str> {
        self.steps.iter().flat_map(|step| [&step.blob_hash, &step.base_blob_hash]).filter_map(|hash| hash.as_deref()).filter(|hash| !hash.is_empty()).collect()
    }

    /// When the recipe was last of use.
    pub fn last_used_at(&self) -> &str {
        self.last_replayed_at.as_deref().unwrap_or(&self.updated_at)
    }
}

/// What makes a recipe. It always starts as a candidate.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewRecipe {
    pub project_id: String,
    pub scope: Scope,
    pub title: String,
    pub intent_text: String,
    pub intent_fingerprint: String,
    pub family_id: String,
    pub slots: Vec<Slot>,
    pub slot_values: IndexMap<String, String>,
    pub preconditions: Vec<Precondition>,
    pub steps: Vec<Step>,
    pub oracle: Option<Oracle>,
    pub source_session_id: Option<String>,
    pub memory_id: Option<i64>,
}

/// The bytes of a file or a blob as text. What is not UTF-8 is marked with U+FFFD.
pub(crate) fn text_of(bytes: Vec<u8>) -> String {
    let text = String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    // `TextDecoder` drops a byte order mark.
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text,
    }
}
