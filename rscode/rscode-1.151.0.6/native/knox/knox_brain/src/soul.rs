// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Soul events: what the agent did to the workspace, with what a build or a test said about it, and the pointers between
//! memories and file checkpoints.

pub mod access;
pub mod journal;
pub mod oracle;
pub mod outcome;
pub mod pointer;
pub mod text;
pub mod turn;

use crate::types::text_enum;
use knox_types::PolicyAction;
use oracle::Verdict;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

text_enum! {
    EventKind {
        ToolSuccess = "tool_success", ToolDenied = "tool_denied", ToolError = "tool_error", Restore = "restore", Checkpoint = "checkpoint",
        Compaction = "compaction", BuildFail = "build:fail", BuildPass = "build:pass", QemuPanic = "qemu:panic", BisectStep = "bisect:step",
        UserCorrection = "user_correction",
    } else ToolSuccess
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event {
    pub session_id: String,
    pub kind: EventKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_checkpoint_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_checkpoint_id: Option<i64>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<PolicyAction>,
    pub summary: String,
    /// What a check said (MC-13). Absent is "not verified", never "passed".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle: Option<Verdict>,
    /// `command`, `recipeId`, `correction`, and what else the caller wants to keep.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub metadata: Map<String, Value>,
}

/// An event with the id of its episodic memory, which grows from one event to the next. 0 while memory is off.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recorded {
    #[serde(flatten)]
    pub event: Event,
    pub episodic_id: i64,
}

impl std::ops::Deref for Recorded {
    type Target = Event;

    fn deref(&self) -> &Event {
        &self.event
    }
}

#[cfg(test)]
mod tests;
