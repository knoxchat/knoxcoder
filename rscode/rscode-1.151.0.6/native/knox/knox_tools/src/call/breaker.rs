// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Pauses a tool that fails again and again. Mistakes in the call never count: a wrong path does not mean that the tool is broken.

use knox_types::{ToolCallError, ToolCallErrorCode};
use knox_util::log::Logger;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

const LOG: Logger = Logger("ToolCall");
const FAILURES: u32 = 5;
const PAUSE: Duration = Duration::from_secs(60);
/// Successes after the pause until failures are counted from zero again.
const SUCCESSES: u32 = 2;

#[derive(Default)]
enum State {
    #[default]
    Closed,
    Open(Instant),
    /// After the pause: one failure opens it again.
    HalfOpen(u32),
}

#[derive(Default)]
struct Breaker {
    state: State,
    failures: u32,
}

/// The breakers by tool name.
#[derive(Default)]
pub struct Breakers(Mutex<HashMap<String, Breaker>>);

impl Breakers {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Breaker>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An error while the tool is paused.
    pub(super) fn check(&self, tool_name: &str) -> Result<(), ToolCallError> {
        let mut all = self.all();
        let Some(breaker) = all.get_mut(tool_name) else { return Ok(()) };
        let State::Open(since) = breaker.state else { return Ok(()) };
        let passed = since.elapsed();
        let Some(left) = PAUSE.checked_sub(passed).filter(|left| !left.is_zero()) else {
            breaker.state = State::HalfOpen(0);
            return Ok(());
        };
        let message = format!("Circuit breaker is open for tool \"{tool_name}\". Will retry in {}s", left.as_secs_f64().round());
        let ms = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        Err(ToolCallError::new(ToolCallErrorCode::CircuitOpen, tool_name, message)
            .with("consecutiveFailures", breaker.failures)
            .with("timeSinceLastFailure", ms(passed))
            .with("resetTimeoutMs", ms(PAUSE)))
    }

    pub(super) fn succeeded(&self, tool_name: &str) {
        let mut all = self.all();
        let Some(breaker) = all.get_mut(tool_name) else { return };
        breaker.failures = 0;
        if let State::HalfOpen(successes) = &mut breaker.state {
            *successes += 1;
            if *successes >= SUCCESSES {
                breaker.state = State::Closed;
            }
        }
    }

    pub(super) fn failed(&self, tool_name: &str) {
        let mut all = self.all();
        let breaker = all.entry(tool_name.into()).or_default();
        breaker.failures += 1;
        if matches!(breaker.state, State::HalfOpen(_)) || breaker.failures >= FAILURES {
            LOG.warn(format_args!("{tool_name}: paused after {} failures", breaker.failures));
            breaker.state = State::Open(Instant::now());
        }
    }

    /// Ends the pause of a tool, or of all.
    pub fn reset(&self, tool_name: Option<&str>) {
        match tool_name {
            Some(name) => drop(self.all().remove(name)),
            None => self.all().clear(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn five_failures_pause_a_tool_for_a_minute() {
        let breakers = Breakers::default();
        for _ in 0..4 {
            breakers.failed("t");
        }
        breakers.succeeded("t");
        for _ in 0..5 {
            assert!(breakers.check("t").is_ok());
            breakers.failed("t");
        }
        tokio::time::advance(Duration::from_secs(20)).await;
        let error = breakers.check("t").unwrap_err();
        assert_eq!((error.message.as_str(), error.code), ("Circuit breaker is open for tool \"t\". Will retry in 40s", ToolCallErrorCode::CircuitOpen));
        assert!(breakers.check("other").is_ok());

        tokio::time::advance(Duration::from_secs(40)).await;
        assert!(breakers.check("t").is_ok(), "one try after the pause");
        breakers.failed("t");
        assert!(breakers.check("t").is_err(), "which failed");

        tokio::time::advance(PAUSE).await;
        assert!(breakers.check("t").is_ok());
        breakers.succeeded("t");
        breakers.succeeded("t");
        breakers.failed("t");
        assert!(breakers.check("t").is_ok(), "two successes close it");
    }
}
