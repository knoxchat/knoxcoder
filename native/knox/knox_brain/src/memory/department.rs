// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department does to facts beyond storing and finding them (ORG-184, ORG-185). It works in a session of its own, which is never
//! the one that the user looks at.

use super::Memory;
use crate::credit;
use crate::store::{Db, audit};
use crate::types::MemoryRef;
use anyhow::Result;
use serde_json::json;

impl Memory {
    /// [`credit::settle_landing`].
    pub fn credit_landing(&self, turn_id: &str, session_id: &str, shown: &[i64], cited: &[i64]) -> Result<()> {
        let active = self.inner.active();
        self.inner.telling(|news| {
            news.changed();
            credit::settle_landing(&*self.inner.db()?, turn_id, session_id, shown, cited, &active)
        })
    }

    /// [`credit::blame`].
    pub fn blame(&self, turn_id: &str, session_id: &str, facts: &[i64]) -> Result<()> {
        let active = self.inner.active();
        self.inner.telling(|news| {
            news.changed();
            credit::blame(&*self.inner.db()?, turn_id, session_id, facts, &active)
        })
    }

    /// Opens or closes facts: `work` does it and says which. The audit log gets them as `org_<action>`, and a chat that has one in mind
    /// looks it up again.
    pub fn correct<T>(&self, action: &str, reason: &str, work: impl FnOnce(&Db) -> Result<(T, Vec<i64>)>) -> Result<T> {
        self.inner.telling(|news| {
            let (result, facts) = {
                let db = self.inner.db()?;
                let (result, facts) = work(&db)?;
                facts.iter().for_each(|id| audit::record(&db, &format!("org_{action}"), "semantic", id, &json!({ "reason": reason })));
                (result, facts)
            };
            if !facts.is_empty() {
                news.changed();
                self.inner.drop_from_sessions(&facts.into_iter().map(MemoryRef::semantic).collect::<Vec<_>>());
            }
            Ok(result)
        })
    }
}
