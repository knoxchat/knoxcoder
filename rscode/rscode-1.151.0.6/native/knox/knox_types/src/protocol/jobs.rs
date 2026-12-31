// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Background agent jobs (`protocol/agentJobs.ts`).

use crate::checkpoint::data;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    #[default]
    Shell,
    Task,
    Bg,
    /// A Department seat session (ORG-046).
    Seat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    #[default]
    Running,
    Exited,
    Killed,
    Failed,
    Done,
    Merged,
    Discarded,
}

impl JobStatus {
    /// As in JSON.
    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Killed => "killed",
            Self::Failed => "failed",
            Self::Done => "done",
            Self::Merged => "merged",
            Self::Discarded => "discarded",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobAction {
    #[default]
    List,
    Kill,
    KillAll,
    Dismiss,
    Clear,
    Merge,
    Discard,
    Start,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobEvent {
    #[default]
    Started,
    Updated,
    Completed,
}

data! {
    pub struct BackgroundJob {
        pub id: String,
        pub kind: JobKind,
        pub title: String,
        pub status: JobStatus,
        pub started_at: Option<i64>,
        pub ended_at: Option<i64>,
        pub exit_code: Option<i32>,
        pub detail: Option<String>,
        /// The last 4 KB or so of output.
        pub output: Option<String>,
        pub truncated: Option<bool>,
        /// The whole log of a make, ninja, gcc or qemu job (HL-09).
        pub log_path: Option<String>,
    }

    pub struct JobsResponse { pub ok: bool, pub error: Option<String>, pub jobs: Vec<BackgroundJob> }

    pub struct JobUpdate { pub event: JobEvent, pub job: BackgroundJob, pub jobs: Vec<BackgroundJob> }
}
