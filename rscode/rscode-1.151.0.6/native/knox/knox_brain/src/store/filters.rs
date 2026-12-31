// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! SQL conditions that say which memories a query may see (MEM-26, MEM-50, MEM-72).
//!
//! By default those are the memories that are live, valid now and not superseded. A lookup by id uses none of them: an old
//! memory stays queryable. `alias` is the name of the table in the query, or nothing.

use super::Filter;
use crate::types::MemoryKind;

fn prefix(alias: &str) -> String {
    if alias.is_empty() { String::new() } else { format!("{alias}.") }
}

/// Not erased and not archived. The Frozen tier is no reason to leave a memory out (FIX-31): tiers change cost, never
/// reachability.
pub fn live(alias: &str) -> String {
    let p = prefix(alias);
    format!("({p}tombstoned_at IS NULL AND {p}archived_at IS NULL)")
}

/// The interval is open where a bound is NULL. `valid_to` is exclusive, so a fact closed just now is out.
pub fn valid_now(alias: &str) -> String {
    let p = prefix(alias);
    format!("({p}valid_from IS NULL OR datetime({p}valid_from) <= datetime('now')) AND ({p}valid_to IS NULL OR datetime({p}valid_to) > datetime('now'))")
}

pub fn not_superseded(alias: &str) -> String {
    format!("{}id NOT IN (SELECT old_id FROM brain_memory_supersessions)", prefix(alias))
}

/// `expires_at` is ISO text. (2.x compared it to SQLite's own form as text, where `T` is after a space: a memory lived on to
/// the end of its last day.)
pub fn not_expired(alias: &str) -> String {
    format!("COALESCE(datetime({}expires_at) > datetime('now'), 1)", prefix(alias))
}

/// Its time is over; never so without one.
pub const EXPIRED: &str = "datetime(expires_at) <= datetime('now')";

/// Semantic rows that the user did not pin. Forget and TTL leave pinned ones alone; a wipe does not.
pub const NOT_PINNED: &str = "id NOT IN (SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = 'pinned')";

/// What retrieval sees by default (`queryScopeSql`).
pub fn current(kind: MemoryKind, alias: &str) -> String {
    let mut sql = format!("{} AND {}", live(alias), valid_now(alias));
    if kind == MemoryKind::Semantic {
        sql.push_str(" AND ");
        sql.push_str(&not_superseded(alias));
    }
    sql
}

/// The instant a question is about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AsOf {
    #[default]
    Now,
    At(String),
    /// FIX-30: the past, with no time named ("what did we use before?"): every fact that was ever valid up to now. A fixed
    /// point such as a year ago finds nothing in a brain that is younger.
    History,
}

/// MEM-50: when a fact was true, and when the brain knew it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitemporal {
    pub as_of: AsOf,
    /// Transaction time: only what was learned by then, and a closure only once it was known. `None`: everything.
    pub known_at: Option<String>,
}

impl Bitemporal {
    /// Superseded rows stay in range for a past instant, which is the point of asking (MEM-65).
    pub fn filter(&self, alias: &str) -> Filter {
        let p = prefix(alias);
        if self.as_of == AsOf::History {
            return Filter::new(format!("({p}valid_from IS NULL OR datetime({p}valid_from) <= datetime('now'))"));
        }
        let at = match &self.as_of {
            AsOf::At(at) => Some(at),
            AsOf::Now | AsOf::History => None,
        };
        let instant = if at.is_some() { "datetime(?)" } else { "datetime('now')" };
        let mut filter = Filter::new(format!("({p}valid_from IS NULL OR datetime({p}valid_from) <= {instant})"));
        filter.params.extend(at.map(|at| at.clone().into()));
        filter.params.extend(at.map(|at| at.clone().into()));
        if let Some(known) = &self.known_at {
            filter.and_with(
                format!("({p}valid_to IS NULL OR datetime({p}valid_to) > {instant} OR ({p}closed_at IS NOT NULL AND datetime({p}closed_at) > datetime(?)))"),
                known.clone(),
            );
            filter.and_with(format!("({p}recorded_at IS NULL OR datetime({p}recorded_at) <= datetime(?))"), known.clone());
        } else {
            filter.and(format!("({p}valid_to IS NULL OR datetime({p}valid_to) > {instant})"));
        }
        filter
    }
}

/// What retrieval sees at `as_of`.
pub fn in_scope(kind: MemoryKind, alias: &str, time: &Bitemporal) -> Filter {
    if time.as_of == AsOf::Now {
        return Filter::new(current(kind, alias));
    }
    let mut filter = time.filter(alias);
    filter.conditions.insert(0, live(alias));
    filter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_name_the_table() {
        assert_eq!(live("s"), "(s.tombstoned_at IS NULL AND s.archived_at IS NULL)");
        assert!(current(MemoryKind::Semantic, "").contains("supersessions") && !current(MemoryKind::Episodic, "").contains("supersessions"));
        assert!(!live("").contains("frozen"), "the Frozen tier stays findable");
        let past = in_scope(MemoryKind::Semantic, "s", &Bitemporal { as_of: AsOf::At("2026-01-01".into()), known_at: None });
        assert_eq!(past.sql().matches('?').count(), past.params.len());
        assert!(!past.sql().contains("supersessions"));
        let known = Bitemporal { as_of: AsOf::At("2026-01-01".into()), known_at: Some("2026-02-01".into()) }.filter("");
        assert_eq!((known.sql().matches('?').count(), known.params.len()), (4, 4));
        let history = Bitemporal { as_of: AsOf::History, known_at: None }.filter("");
        assert!(history.params.is_empty() && !history.sql().contains("valid_to"));
    }
}
