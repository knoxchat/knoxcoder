// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much memory there is (`MemoryHierarchy.ts`, MEM-07, MEM-11).
//!
//! What can be addressed is what is stored: conversations with their summary trees (M₃), facts and turns (M₄) and recipes (M₅), in
//! tokens as they are. The buffers M₁ and M₂ are shown beside it and are no part of it. Graph, index and trees are ways to the same
//! rows and add nothing.

use crate::recipes::surface;
use crate::store::{Db, list};
use anyhow::Result;
use knox_types::protocol::brain::{LevelLifetime, LevelRole, MemoryLevel};

/// `calculateAddressableMemory`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stored {
    pub sessions: u64,
    pub knowledge: u64,
    pub recipes: u64,
}

impl Stored {
    pub fn measure(db: &Db) -> Result<Self> {
        let recipes = surface::footprint(db)?;
        let sum = |sql: &str| db.count(sql, []).map(|tokens| tokens.max(0) as u64);
        let sessions = sum(
            "SELECT (SELECT COALESCE(SUM((LENGTH(COALESCE(title, '')) + CASE WHEN summary_node_id IS NULL THEN LENGTH(COALESCE(summary, '')) ELSE 0 END) / 4), 0)
                       FROM brain_sessions)
                  + (SELECT COALESCE(SUM(CASE WHEN token_count > 0 THEN token_count ELSE LENGTH(COALESCE(text, '')) / 4 END), 0)
                       FROM brain_summary_tree WHERE kind = 'node')",
        )?;
        let turns = sum("SELECT COALESCE(SUM(CASE WHEN token_count > 0 THEN token_count ELSE LENGTH(COALESCE(content, '')) / 4 END), 0)
               FROM brain_episodic WHERE COALESCE(tombstoned_at, '') = ''")?;
        // The fact of a recipe counts there.
        let facts = db.count(
            "SELECT COALESCE(SUM((LENGTH(COALESCE(title, '')) + LENGTH(COALESCE(content, '')) + LENGTH(COALESCE(keywords, ''))) / 4), 0)
               FROM brain_semantic WHERE COALESCE(tombstoned_at, '') = '' AND id NOT IN (SELECT value FROM json_each(?))",
            [list(&recipes.memory_ids)],
        )?;
        Ok(Self { sessions, knowledge: turns + facts.max(0) as u64, recipes: recipes.tokens as u64 })
    }

    pub fn addressable(&self) -> u64 {
        self.sessions + self.knowledge + self.recipes
    }

    /// The five levels for the Memory page. `ratios` are those of the warm, cold and frozen tier; they are shown and divide nothing.
    pub fn levels(&self, buffered: usize, working: usize, ratios: [f64; 3]) -> Vec<MemoryLevel> {
        use LevelLifetime::{Call, Session, Stored, Turn};
        use LevelRole::{Buffer, Store};
        let [warm, cold, frozen] = ratios;
        [
            ("M1", "Sensory Buffer", buffered as u64, 1.0, Buffer, Turn),
            ("M2", "Working Memory", working as u64, 0.5, Buffer, Call),
            ("M3", "Session + tree", self.sessions, warm, Store, Session),
            ("M4", "Semantic / episodic", self.knowledge, cold, Store, Stored),
            ("M5", "Recipes", self.recipes, frozen, Store, Stored),
        ]
        .into_iter()
        .map(|(id, name, tokens, ratio, role, lifetime)| MemoryLevel {
            id: id.into(),
            name: name.into(),
            tokens: tokens as f64,
            ratio: Some(ratio),
            effective_tokens: Some(tokens as f64),
            in_c_addr: Some(role == Store),
            role: Some(role),
            lifetime: Some(lifetime),
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, fact, session, turn};

    #[test]
    fn what_is_stored_counts_and_the_buffers_do_not() {
        let brain = TestBrain::new();
        let db = brain.db();
        assert_eq!(Stored::measure(&db).unwrap(), Stored::default());
        session(&db, "s");
        let of_session = Stored::measure(&db).unwrap();
        turn(&db, "s", "user", &"word ".repeat(40));
        let id = fact(&db, "Exports", "Reports are written as parquet files by day.");
        let stored = Stored::measure(&db).unwrap();
        let of_fact = db.count("SELECT (LENGTH(title) + LENGTH(content) + LENGTH(keywords)) / 4 FROM brain_semantic WHERE id = ?", [id]).unwrap() as u64;
        let of_turn = db.count("SELECT CASE WHEN token_count > 0 THEN token_count ELSE LENGTH(content) / 4 END FROM brain_episodic", []).unwrap() as u64;
        assert!(of_turn > 0 && of_fact > 0);
        assert_eq!(stored, Stored { knowledge: of_fact + of_turn, ..of_session });
        let levels = stored.levels(900, 700, [2.0, 4.0, 8.0]);
        let in_sum: f64 = levels.iter().filter(|level| level.in_c_addr == Some(true)).map(|level| level.tokens).sum();
        assert_eq!((in_sum, levels.len(), levels[0].tokens), (stored.addressable() as f64, 5, 900.0));
        assert_eq!(levels[3].effective_tokens, Some(stored.knowledge as f64), "never divided by the ratio");
    }
}
