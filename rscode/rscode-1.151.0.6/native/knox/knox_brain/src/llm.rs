// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory asks a model for: entities, the summary of a session, how important something is, and what to remember of an
//! exchange. Each has an answer without a model too, which is used when there is none, when the calls of the hour are used
//! up, or when the call fails. A model never ranks memories.
//!
//! A question is asked without holding the database. What is written afterwards is written in one transaction that first
//! checks that the memories the question quoted are still there: an answer about something that was forgotten meanwhile is
//! thrown away.

mod entities;
mod importance;
mod post_action;
pub(crate) mod reply;
mod resilience;
mod summary;
#[cfg(test)]
pub(crate) mod tests;

pub use entities::{ExtractedEntities, extract_entities};
pub use importance::{Importance, estimate_importance, evaluate_importance};
pub use post_action::{Exchange, Remembered, remember};
pub use resilience::{Diagnostics, MemoryModel};
pub use summary::{NO_HISTORY, SessionSummary, summarize, summarize_session};

use crate::brain::Brain;
use crate::config::MemoryConfig;
use crate::store::{Db, list, rate_limit};
use crate::types::{MemoryKind, MemoryRef};
use anyhow::{Result, anyhow};
use knox_types::CancellationToken;
use knox_util::js;
use knox_util::log::Logger;
use std::fmt;
use std::sync::Arc;

const LOG: Logger = Logger("brain-llm");

/// Why there is no answer.
#[derive(Debug)]
pub enum NoAnswer {
    NoModel,
    /// The calls or tokens of this hour are used up.
    Limited,
    Cancelled,
    Failed(anyhow::Error),
}

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModel => f.write_str("there is no model"),
            Self::Limited => f.write_str("the calls of this hour are used up"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Failed(error) => write!(f, "{error:#}"),
        }
    }
}

impl From<anyhow::Error> for NoAnswer {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

impl NoAnswer {
    /// The ways of doing without a model are all fine; that a call failed is worth a line in the log.
    pub(crate) fn note(&self, what: &str) {
        if let Self::Failed(error) = self {
            LOG.warn(format_args!("{what}: {error:#}"));
        }
    }
}

/// A brain and the model that it may ask.
#[derive(Clone, Copy)]
pub struct Ask<'a> {
    pub brain: &'a Brain,
    pub model: &'a MemoryModel,
    /// Ends a call that is under way.
    pub cancel: &'a CancellationToken,
}

impl Ask<'_> {
    /// The settings in the brain, which is opened for them: until then `Brain::config` has the defaults.
    pub(crate) fn config(&self) -> Arc<MemoryConfig> {
        if let Err(error) = self.brain.db() {
            LOG.warn(format_args!("the settings of the brain cannot be read: {error:#}"));
        }
        self.brain.config()
    }

    /// Asks the model, within the limit of the hour. `needs` is what the call is expected to cost in tokens; what it cost is
    /// counted after it.
    pub async fn complete(&self, prompt: &str, needs: usize, max_tokens: u64) -> Result<String, NoAnswer> {
        if !self.model.is_set() {
            return Err(NoAnswer::NoModel);
        }
        if !rate_limit::allows(&*self.brain.db()?, needs as i64)? {
            return Err(NoAnswer::Limited);
        }
        let answer = self.model.complete(prompt, max_tokens, self.cancel).await?;
        rate_limit::record_call(&*self.brain.db()?, (js::len(prompt) + js::len(&answer)).div_ceil(4) as i64)?;
        Ok(answer)
    }
}

/// Fails unless all of `sources` are still there. Call it in the transaction that writes what was made of them.
pub(crate) fn require_live(db: &Db, sources: &[MemoryRef]) -> Result<()> {
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let ids: Vec<i64> = sources.iter().filter(|source| source.kind == kind).map(|source| source.id).collect();
        let gone = db.count(
            &format!("SELECT COUNT(*) FROM json_each(?) WHERE value NOT IN (SELECT id FROM {} WHERE tombstoned_at IS NULL)", kind.table()),
            [list(&ids)],
        )?;
        if gone > 0 {
            return Err(anyhow!("{gone} of the memories in the question were forgotten while the model answered"));
        }
    }
    Ok(())
}
