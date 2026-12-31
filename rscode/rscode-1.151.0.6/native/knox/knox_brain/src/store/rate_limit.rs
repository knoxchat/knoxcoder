// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How many model calls and tokens memory may use per hour, for all windows together.

use super::Db;
use anyhow::Result;
use knox_util::clock;
use serde::Serialize;

const HOUR_MS: i64 = 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RateLimitState {
    pub calls_this_hour: i64,
    pub tokens_this_hour: i64,
    /// Milliseconds since 1970.
    pub hour_start: i64,
    pub denied_count: i64,
}

pub fn state(db: &Db) -> Result<RateLimitState> {
    let row: Option<(i64, i64, i64, i64)> =
        db.row("SELECT calls_this_hour, tokens_this_hour, hour_start, denied_count FROM brain_rate_limits WHERE id = 1", [])?;
    Ok(match row {
        Some((calls_this_hour, tokens_this_hour, hour_start, denied_count)) => RateLimitState { calls_this_hour, tokens_this_hour, hour_start, denied_count },
        None => RateLimitState { hour_start: clock::now_ms(), ..RateLimitState::default() },
    })
}

/// May memory make a call that needs this many tokens? A refusal is counted.
pub fn allows(db: &Db, tokens: i64) -> Result<bool> {
    let (state, now) = (state(db)?, clock::now_ms());
    if now - state.hour_start > HOUR_MS {
        db.run("UPDATE brain_rate_limits SET calls_this_hour = 0, tokens_this_hour = 0, hour_start = ? WHERE id = 1", [now])?;
        return Ok(true);
    }
    let config = db.config();
    let allowed =
        (state.calls_this_hour as f64) < config.llm_calls_per_hour_limit && (state.tokens_this_hour + tokens) as f64 <= config.llm_tokens_per_hour_limit;
    if !allowed {
        db.run("UPDATE brain_rate_limits SET denied_count = denied_count + 1 WHERE id = 1", [])?;
    }
    Ok(allowed)
}

/// Counts a call that was made.
pub fn record_call(db: &Db, tokens: i64) -> Result<()> {
    let now = clock::now_ms();
    db.run(
        "UPDATE brain_rate_limits SET
           calls_this_hour = CASE WHEN ?1 - hour_start > ?2 THEN 1 ELSE calls_this_hour + 1 END,
           tokens_this_hour = CASE WHEN ?1 - hour_start > ?2 THEN ?3 ELSE tokens_this_hour + ?3 END,
           hour_start = CASE WHEN ?1 - hour_start > ?2 THEN ?1 ELSE hour_start END
         WHERE id = 1",
        (now, HOUR_MS, tokens),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestBrain;

    #[test]
    fn calls_and_tokens_of_an_hour() {
        let test = TestBrain::new();
        let db = test.db();
        test.brain.shared_config().update(|config| {
            config.llm_calls_per_hour_limit = 2.0;
            config.llm_tokens_per_hour_limit = 100.0;
        });
        clock::set_for_test(Some(10 * HOUR_MS));
        assert!(allows(&db, 1000).unwrap(), "the first question of an hour starts it");
        record_call(&db, 60).unwrap();
        assert!(allows(&db, 40).unwrap() && !allows(&db, 41).unwrap());
        record_call(&db, 10).unwrap();
        assert!(!allows(&db, 0).unwrap());
        assert_eq!(state(&db).unwrap(), RateLimitState { calls_this_hour: 2, tokens_this_hour: 70, hour_start: 10 * HOUR_MS, denied_count: 2 });
        clock::set_for_test(Some(11 * HOUR_MS + 1));
        record_call(&db, 5).unwrap();
        assert_eq!(state(&db).unwrap(), RateLimitState { calls_this_hour: 1, tokens_this_hour: 5, hour_start: 11 * HOUR_MS + 1, denied_count: 2 });
        clock::set_for_test(None);
    }
}
