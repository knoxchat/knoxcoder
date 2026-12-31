// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The turns around a recalled turn (NEW-08).
//!
//! A recalled turn is one side of an exchange: "why does the importer skip blank rows?" is found by its words, and the
//! answer is the next turn, which may share none of them. The turn before and the one after come along, shortened, as its
//! context: they are not cited and not scored.

use crate::store::Db;
use crate::store::compression::decompress;
use crate::text::flat;
use crate::types::EpisodicMemory;
use anyhow::Result;
use knox_util::js;
use std::collections::{HashMap, HashSet};

/// Only the best recalled turns get neighbours.
const HITS: usize = 3;
const SNIPPET_CHARS: usize = 240;
/// Tool events sit between two turns.
const ID_SPAN: i64 = 40;

/// The lines to add under each of `turns` (best first) that has neighbours (`turnNeighbours`, `neighbourLines`).
pub fn lines(db: &Db, turns: &[&EpisodicMemory]) -> Result<HashMap<i64, String>> {
    let recalled: HashSet<i64> = turns.iter().map(|turn| turn.id).collect();
    let mut used = HashSet::new();
    let mut lines = HashMap::new();
    for turn in turns.iter().take(HITS) {
        let mut text = String::new();
        for (place, range, order) in [("before", "id < ? AND id >= ?", "DESC"), ("after", "id > ? AND id <= ?", "ASC")] {
            let sql = format!(
                "SELECT id, role, content FROM brain_episodic
                  WHERE session_id = ? AND tombstoned_at IS NULL AND role IN ('user', 'assistant') AND {range} ORDER BY id {order} LIMIT 1"
            );
            let end = if place == "before" { turn.id - ID_SPAN } else { turn.id + ID_SPAN };
            let found: Option<(i64, String, String)> = db.row(&sql, (&turn.session_id, turn.id, end))?;
            if let Some((id, role, content)) = found.map(|(id, role, content)| (id, role, decompress(content)))
                && !recalled.contains(&id)
                && !js::trim(&content).is_empty()
                && used.insert(id)
            {
                text.push_str(&format!("\n  (turn {place}, {role}) {}", flat(&content, SNIPPET_CHARS)));
            }
        }
        if !text.is_empty() {
            lines.insert(turn.id, text);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::episodic;
    use crate::testing::{TestBrain, session, turn};

    fn around(db: &Db, ids: &[i64]) -> HashMap<i64, String> {
        let turns: Vec<EpisodicMemory> = ids.iter().map(|id| episodic::get(db, *id).unwrap().unwrap()).collect();
        lines(db, &turns.iter().collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn the_turns_on_each_side_come_along() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "old");
        session(&db, "now");
        turn(&db, "old", "assistant", "Earlier I listed the three importers.");
        let hit = turn(&db, "old", "user", "Why does the zebrafish importer skip blank rows?");
        turn(&db, "old", "tool", "read_file importer.ts");
        turn(&db, "now", "user", "A turn of another conversation in between.");
        turn(&db, "old", "assistant", &format!("Because the header detector treats an empty line as the end. {}", "x ".repeat(500)));
        let found = around(&db, &[hit]);
        let lines: Vec<&str> = found[&hit].lines().skip(1).collect();
        assert_eq!(lines[0], "  (turn before, assistant) Earlier I listed the three importers.");
        assert!(lines[1].starts_with("  (turn after, assistant) Because the header detector"));
        assert!(js::len(lines[1]) <= "  (turn after, assistant) ".len() + SNIPPET_CHARS);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn a_turn_stands_once_and_only_beside_the_best() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "old");
        let question = turn(&db, "old", "user", "What is the pangolin cache lifetime?");
        let answer = turn(&db, "old", "assistant", "Ninety seconds, set in cache.toml.");
        assert!(around(&db, &[question, answer]).is_empty(), "both are recalled");
        db.run("UPDATE brain_episodic SET tombstoned_at = datetime('now') WHERE id = ?", [answer]).unwrap();
        assert!(around(&db, &[question]).is_empty(), "it was forgotten");
        let many: Vec<i64> = (0..HITS + 2)
            .map(|i| {
                let question = turn(&db, "old", "user", &format!("Question {i} about the okapi queue."));
                turn(&db, "old", "assistant", &format!("Answer {i} about the okapi queue."));
                question
            })
            .collect();
        let found = around(&db, &many);
        assert!(!found.is_empty() && found.keys().all(|id| many[..HITS].contains(id)));
        assert_eq!(found.values().map(|lines| lines.matches("Answer 0").count()).sum::<usize>(), 1);
    }
}
