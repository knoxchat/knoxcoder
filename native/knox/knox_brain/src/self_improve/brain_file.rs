// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads the numbers of the reports from a brain on disk (`attributionLoad.ts`, `recipeHealthLoad.ts`). The file is opened to
//! read only: it may belong to a running editor, also to one of another version, and a report changes nothing.

use super::health::{Audit, RecipeHealth, Tally};
use crate::channel_refit::{Channel, Current, DEFAULT_WEIGHTS, THETA_DEFAULT};
use crate::recipes::metrics::{self, Logged};
use crate::store::LOG;
use crate::types::AttributionRow;
use indexmap::IndexMap;
use knox_util::js;
use rusqlite::{Connection, OpenFlags, Result, Row};
use serde_json::{Map, Value};
use std::path::Path;

/// The attribution log, and θ and the weights as they are now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attribution {
    pub rows: Vec<AttributionRow>,
    pub current: Current,
}

/// `None` without the file, and when it is not a brain: a report says "not collected" then, not zero.
fn read<T>(path: &Path, read: impl FnOnce(&Connection) -> Result<T>) -> Option<T> {
    if !path.exists() {
        return None;
    }
    let found = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).and_then(|file| read(&file));
    found.inspect_err(|error| LOG.warn(format_args!("{} could not be read for the report: {error}", path.display()))).ok()
}

/// The rows of a query. Numbers and texts are read as they come, because SQLite and older versions mix them.
fn rows<T>(file: &Connection, sql: &str, of: impl Fn(&Row<'_>) -> Result<T>) -> Result<Vec<T>> {
    let mut statement = file.prepare(sql)?;
    statement.query_map([], |row| of(row))?.collect()
}

pub fn attribution(path: &Path) -> Option<Attribution> {
    read(path, |file| {
        let sql = "SELECT COALESCE(injected, 0) = 1, COALESCE(cited, 0) = 1, helpful = 1, NULLIF(channel, '') FROM brain_attribution ORDER BY id ASC";
        let rows_found = rows(file, sql, |row| {
            Ok(AttributionRow { injected: row.get(0)?, cited: row.get(1)?, helpful: row.get(2)?, channel: row.get(3)?, ..AttributionRow::default() })
        })?;
        // An old brain has no such table, and the defaults hold.
        let settings = if file.table_exists(None, "brain_config")? {
            rows(file, "SELECT key, CAST(value AS TEXT) FROM brain_config WHERE value IS NOT NULL", |row| Ok((row.get(0)?, row.get(1)?)))?
        } else {
            Vec::new()
        };
        let settings: IndexMap<String, String> = settings.into_iter().collect();
        let setting = |key: &str, default: f64| {
            settings.get(key).and_then(|value| js::trim(value).parse().ok()).filter(|value: &f64| value.is_finite()).unwrap_or(default)
        };
        let mut current = Current { theta: setting("retrieval_threshold", THETA_DEFAULT), weights: DEFAULT_WEIGHTS };
        if settings.contains_key("calibrated_theta") {
            current.theta = setting("calibrated_theta", THETA_DEFAULT);
        }
        for channel in Channel::ALL {
            *current.weights.get_mut(*channel) = setting(&format!("w_{channel}"), *DEFAULT_WEIGHTS.get(*channel));
        }
        Ok(Attribution { rows: rows_found, current })
    })
}

/// The recipes that are not retired. `audit` is the log of the checkpoints (`events.jsonl`), if there is one.
pub fn recipes(path: &Path, audit: Option<&Path>) -> Option<RecipeHealth> {
    let audit = audit.filter(|path| path.exists()).and_then(|path| {
        let log = std::fs::read(path).inspect_err(|error| LOG.warn(format_args!("{} could not be read for the report: {error}", path.display()))).ok()?;
        Some(audit_of(&String::from_utf8_lossy(&log)))
    });
    let sql = "SELECT status, memory_id IS NOT NULL, COALESCE(replay_count, 0), COALESCE(reverted_count, 0) + COALESCE(failed_verify_count, 0)
        FROM brain_recipes WHERE status != 'retired'";
    let tallies =
        read(path, |file| rows(file, sql, |row| Ok(Tally { status: row.get(0)?, is_linked: row.get(1)?, replays: row.get(2)?, wrong: row.get(3)? })))?;
    Some(RecipeHealth::of(tallies, audit.unwrap_or_default()))
}

/// What the log of the checkpoints says about recipes. A broken line is left out.
pub fn audit_of(jsonl: &str) -> Audit {
    let lines: Vec<Map<String, Value>> = jsonl.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let none = Map::new();
    let events = lines.iter().filter_map(|line| {
        let part = |name: &str| line.get(name).and_then(Value::as_object).unwrap_or(&none);
        Some(Logged { action: line.get("action")?.as_str()?, counts: part("counts"), details: part("details") })
    });
    let found = metrics::summarize(events);
    Audit {
        skips: found.skips.unwrap_or(0),
        skip_reasons: found.skip_reasons.unwrap_or_default(),
        near_misses: found.near_misses.unwrap_or(0),
        wrong_apply_rate: (found.attempts > 0).then_some(found.wrong_apply_rate),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::write;
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Status, store};
    use crate::store::outcomes::ReplayOutcome;
    use crate::testing::TestBrain;
    use knox_util::testing::TempDir;

    #[test]
    fn a_file_that_is_no_brain() {
        let folder = TempDir::new("report");
        let path = folder.path().join("brain.sqlite");
        assert_eq!((attribution(&path), recipes(&path, None)), (None, None));
        assert!(!path.exists());
        std::fs::write(&path, "text").unwrap();
        assert_eq!((attribution(&path), recipes(&path, None)), (None, None));
    }

    #[test]
    fn the_log_and_the_weights() {
        let brain = TestBrain::new();
        for sql in [
            "INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, channel, score)
                VALUES ('t1', 's', 'semantic', '1', 1, 1, 1, 'lexical', 0.4)",
            "INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, channel) VALUES ('t2', 's', 'semantic', '2', 1, 0, NULL, 'graph')",
            "INSERT OR REPLACE INTO brain_config (key, value) VALUES ('calibrated_theta', '0.4'), ('w_lexical', '1.2'), ('w_tree', 'high')",
            "DELETE FROM brain_config WHERE key = 'w_graph'",
        ] {
            brain.db().run(sql, []).unwrap();
        }
        let found = attribution(brain.db().path()).unwrap();
        let row = |cited, helpful, channel: &str| AttributionRow { injected: true, cited, helpful, channel: Some(channel.into()), ..AttributionRow::default() };
        assert_eq!(found.rows, [row(true, Some(true), "lexical"), row(false, None, "graph")]);
        // FIX-29: what is not saved is what ships.
        assert_eq!((found.current.theta, found.current.weights.lexical, found.current.weights.graph, found.current.weights.tree), (0.4, 1.2, 0.3, 0.3));
    }

    #[test]
    fn recipes_and_the_audit_log() {
        let brain = TestBrain::new();
        let create = |path: &str| {
            let oracle = Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None });
            let new = NewRecipe { project_id: "p".into(), intent_fingerprint: path.into(), steps: vec![write(path, "aaa")], oracle, ..NewRecipe::default() };
            store::create(&brain.db(), &new).unwrap().0.id
        };
        let id = create("package.json");
        store::transition(&brain.db(), &id, Status::Verified).unwrap();
        store::record_replay(&brain.db(), &id, ReplayOutcome::Ok).unwrap();
        create("src/a.ts");
        let audit = brain.db().dir().join("events.jsonl");
        let log = [
            r#"{"action":"recipe_capture","details":{"captured":false,"reason":"no_oracle"}}"#,
            r#"{"action":"recipe_capture","details":{"captured":false,"reason":"no_oracle"}}"#,
            r#"{"action":"recipe_match","details":{"replayable":false,"nearMiss":true,"title":"close"}}"#,
        ];
        std::fs::write(&audit, log.join("\n")).unwrap();
        let expected = RecipeHealth {
            verified: 1,
            candidate: 1,
            quarantined: 0,
            unlinked_verified: 1,
            wrong_reuse: 0,
            replays: 1,
            wrong_apply_rate: 0.0,
            audit: Audit { skips: 2, skip_reasons: [("no_oracle".to_owned(), 2)].into(), near_misses: 1, wrong_apply_rate: None },
        };
        assert_eq!(recipes(brain.db().path(), Some(&audit)), Some(expected));
    }

    #[test]
    fn a_broken_line_is_left_out() {
        let log = [
            r#"{"action":"recipe_capture","details":{"captured":false,"reason":"secret_detected"}}"#,
            "not-json",
            "",
            r#"{"action":"recipe_capture","details":{"captured":true}}"#,
            r#"{"action":"recipe_match","details":{"replayable":false,"nearMiss":true}}"#,
            r#"{"action":7}"#,
        ];
        let expected = Audit { skips: 1, skip_reasons: [("secret_detected".to_owned(), 1)].into(), near_misses: 1, wrong_apply_rate: None };
        assert_eq!(audit_of(&log.join("\n")), expected);
        assert_eq!(audit_of(r#"{"action":"recipe_replay","details":{"status":"failed_verify"}}"#).wrong_apply_rate, Some(1.0));
    }
}
