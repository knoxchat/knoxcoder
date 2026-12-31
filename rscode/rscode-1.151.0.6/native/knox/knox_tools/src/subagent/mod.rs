// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Child agents: what `builtin_task` starts.
//!
//! [`run::run_child`] gives a child its prompt, its tools and its job, and says what became of it; the loop itself comes in through
//! [`ChildAgents`](crate::child::ChildAgents). A child has the rights of its parent or fewer: the policy, the narrowing of a seat and the
//! hooks go along in its context, [`ParentRights`](crate::context::ParentRights) decides about its calls, and its [`profile`] or its
//! [file](agents) only takes tools away.

pub mod agents;
pub mod isolation;
pub mod jobs;
pub mod pool;
pub mod profile;
pub mod run;
pub mod touched;

use isolation::Worktrees;
use jobs::ChildJobs;
use pool::PriorityGate;
use std::sync::Arc;

/// What the child agents of one window share.
pub struct Subagents {
    /// For the panel of background jobs.
    pub jobs: ChildJobs,
    /// The permits of all agents, those of the Department too (ORG-060).
    pub pool: PriorityGate,
    /// Without it, children cannot be isolated.
    pub worktrees: Option<Arc<dyn Worktrees>>,
    /// Patches go into the workspace one after the other.
    pub merges: PriorityGate,
}

impl Default for Subagents {
    fn default() -> Self {
        Self { jobs: ChildJobs::default(), pool: PriorityGate::default(), worktrees: None, merges: PriorityGate::new(1) }
    }
}
