// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-51: how the turns that used a fact ended, verified or reverted, as counts per fact.

use super::attribution::{self, NewAttribution};
use super::{Db, list, tiers};
use crate::fsrs;
use crate::types::{CiteKind, MemoryKind};
use anyhow::Result;
use knox_util::clock;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcomes {
    pub verified: i64,
    pub reverted: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Origin<'a> {
    /// Made up from the time when empty.
    pub turn_id: &'a str,
    pub session_id: Option<&'a str>,
    pub channel: Option<&'a str>,
    pub score: Option<f64>,
}

/// Counts the outcome of a turn for the facts it recalled, in the counts, in utility, in FSRS and in the log.
pub fn record(db: &Db, facts: &[i64], verified: bool, origin: Origin<'_>) -> Result<()> {
    db.atomic(|| {
        let mut done: Vec<i64> = Vec::new();
        for id in facts.iter().copied().filter(|id| *id > 0) {
            if done.contains(&id) {
                continue;
            }
            done.push(id);
            let column = if verified { "verified_count" } else { "revert_count" };
            db.run(
                &format!(
                    "INSERT INTO brain_memory_outcomes (memory_id, {column}, updated_at) VALUES (?, 1, datetime('now'))
                     ON CONFLICT(memory_id) DO UPDATE SET {column} = {column} + 1, updated_at = datetime('now')"
                ),
                [id],
            )?;
            settle(db, id, verified, origin)?;
        }
        Ok(())
    })
}

fn settle(db: &Db, id: i64, helpful: bool, origin: Origin<'_>) -> Result<()> {
    attribution::count_use(db, MemoryKind::Semantic, id, f64::from(u8::from(helpful)), f64::from(u8::from(!helpful)))?;
    tiers::strengthen(db, MemoryKind::Semantic, id, if helpful { fsrs::Outcome::Helpful } else { fsrs::Outcome::Harmful })?;
    let made_up = format!("outcome:{id}:{}:{}", if helpful { "verified" } else { "reverted" }, clock::now_ms());
    let turn_id = if origin.turn_id.trim().is_empty() { &made_up } else { origin.turn_id };
    attribution::upsert(
        db,
        &NewAttribution {
            turn_id,
            session_id: origin.session_id,
            mem_type: CiteKind::Semantic,
            mem_id: &id.to_string(),
            injected: true,
            cited: true,
            helpful: Some(helpful),
            channel: origin.channel,
            score: origin.score,
            ..NewAttribution::default()
        },
    )?;
    Ok(())
}

pub fn of(db: &Db, facts: &[i64]) -> Result<HashMap<i64, Outcomes>> {
    let rows: Vec<(i64, i64, i64)> = db
        .rows("SELECT memory_id, verified_count, revert_count FROM brain_memory_outcomes WHERE memory_id IN (SELECT value FROM json_each(?))", [list(facts)])?;
    Ok(rows.into_iter().map(|(id, verified, reverted)| (id, Outcomes { verified, reverted })).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    Ok,
    Reverted,
    FailedVerify,
}

/// A recipe that was replayed, with how often it ended this way.
#[derive(Clone, Copy, Debug)]
pub struct Replay<'a> {
    pub recipe_id: &'a str,
    /// The fact that describes the recipe.
    pub memory_id: Option<i64>,
    pub session_id: Option<&'a str>,
    pub outcome: ReplayOutcome,
    pub count: i64,
}

/// Writes a replay into the same log as the turns, for the recipe and the fact that describes it.
pub fn record_replay(db: &Db, replay: &Replay<'_>) -> Result<()> {
    let Replay { recipe_id, session_id, outcome, count, .. } = *replay;
    let word = match outcome {
        ReplayOutcome::Ok => "ok",
        ReplayOutcome::Reverted => "reverted",
        ReplayOutcome::FailedVerify => "failedVerify",
    };
    let turn_id = format!("recipe-{word}:{recipe_id}:{count}");
    let helpful = outcome == ReplayOutcome::Ok;
    db.atomic(|| {
        attribution::upsert(
            db,
            &NewAttribution {
                turn_id: &turn_id,
                session_id,
                mem_type: CiteKind::Recipe,
                mem_id: recipe_id,
                injected: true,
                cited: true,
                helpful: Some(helpful),
                ..NewAttribution::default()
            },
        )?;
        let Some(id) = replay.memory_id.filter(|id| *id > 0) else { return Ok(()) };
        let origin = Origin { turn_id: &turn_id, session_id, ..Origin::default() };
        match outcome {
            ReplayOutcome::Ok | ReplayOutcome::Reverted => record(db, &[id], helpful, origin),
            // The recipe failed its own check; the turn itself was neither verified nor reverted.
            ReplayOutcome::FailedVerify => settle(db, id, false, origin),
        }
    })
}
