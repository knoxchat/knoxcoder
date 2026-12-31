// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a round of the agent asks the model again after a failure, and how long it waits (K-011, `core/agent/streamRetry.ts`).

use anyhow::Error;
use knox_llm::{LlmError, LlmErrorKind};
use knox_util::{clock, js};
use std::time::Duration;

/// A round whose stream broke for a passing reason starts again from nothing, so half a tool call never runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// With the first one.
    pub max_attempts: u32,
    /// The wait before the second attempt. It doubles each time.
    pub base_delay: Duration,
    /// The longest wait, also when the server asks for a longer one.
    pub max_delay: Duration,
    /// So many attempts fail before the fallback model takes over.
    pub fallback_after: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self { max_attempts: 4, base_delay: Duration::from_secs(1), max_delay: Duration::from_secs(30), fallback_after: 2 }
    }
}

impl RetryPolicy {
    /// One attempt.
    pub const OFF: Self = Self { max_attempts: 1, base_delay: Duration::ZERO, max_delay: Duration::ZERO, fallback_after: 1 };

    pub(super) fn uses_fallback(&self, attempt: u32) -> bool {
        attempt > self.fallback_after.max(1)
    }

    /// The wait after so many failures: what the server asks for, or else longer each time. `random` is from 0 to 1, so that many
    /// windows do not come back at the same moment.
    pub fn delay(&self, failures: u32, error: &Error, random: f64) -> Duration {
        let wait = retry_after(error).unwrap_or_else(|| {
            let factor = 2f64.powi(failures.saturating_sub(1).min(30) as i32);
            Duration::from_millis((self.base_delay.as_millis() as f64 * factor * (0.5 + random)).round() as u64)
        });
        wait.min(self.max_delay)
    }
}

/// Whether the same request may work later. A cancelled one and one that the server refuses do not.
pub fn is_transient(error: &Error) -> bool {
    match error.chain().find_map(|error| error.downcast_ref::<LlmError>()) {
        Some(error) => match (error.kind, error.status) {
            (LlmErrorKind::Cancelled, _) => false,
            (_, Some(status)) => is_transient_status(status),
            (LlmErrorKind::Connection | LlmErrorKind::Timeout, None) => true,
            (LlmErrorKind::Status | LlmErrorKind::Response, None) => error.cause.as_deref().is_some_and(is_transient_text) || is_transient_text(&error.message),
        },
        None => error.chain().any(|error| is_transient_text(&error.to_string())),
    }
}

fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500..)
}

fn is_transient_text(message: &str) -> bool {
    // Only the start: a number deep in a page of HTML says nothing about the status.
    let head = js::truncate(message, 200);
    if let Some(status) = re!(r"^HTTP (\d{3})").captures(head).and_then(|found| found[1].parse().ok()) {
        return is_transient_status(status);
    }
    let is_permanent = re!(
        r"(?i)\b(?:400|401|402|403|404|413|422)\b|invalid api key|unauthorized|forbidden|insufficient (?:quota|credit)|context length|maximum context|model.{0,20}not found|content policy"
    );
    let is_transient = re!(
        r"(?i)\b(?:429|500|502|503|504|520|521|522|523|524|529)\b|rate.?limit|too many requests|overloaded|temporarily unavailable|service unavailable|bad gateway|gateway time-?out|socket hang up|network error|fetch failed|terminated|stream (?:ended|closed|interrupted)|unexpected end|premature close|connection (?:reset|closed|lost)|ECONNRESET|ETIMEDOUT"
    );
    !is_permanent.is_match(head) && is_transient.is_match(js::truncate(message, 400))
}

/// The wait that the server asks for, in its `Retry-After` header or in its message.
fn retry_after(error: &Error) -> Option<Duration> {
    let header = error.chain().find_map(|error| error.downcast_ref::<LlmError>()).and_then(|error| error.retry_after.as_deref());
    header.and_then(|value| parse_retry_after(js::trim(value), clock::now_ms())).or_else(|| {
        let message = error.to_string();
        let found = re!(r#"(?i)retry[- ]after[":=\s]+(\d+(?:\.\d+)?)\s*(ms|s|sec|seconds)?"#).captures(&message)?;
        let number: f64 = found[1].parse().ok()?;
        let is_ms = found.get(2).is_some_and(|unit| unit.as_str().eq_ignore_ascii_case("ms"));
        Some(milliseconds(if is_ms { number } else { number * 1000.0 }))
    })
}

fn milliseconds(ms: f64) -> Duration {
    Duration::from_millis(ms.round() as u64)
}

/// Seconds, or a date as HTTP writes it. A date in the past is no wait.
fn parse_retry_after(value: &str, now_ms: i64) -> Option<Duration> {
    if re!(r"^\d+(\.\d+)?$").is_match(value) {
        return Some(milliseconds(value.parse::<f64>().ok()? * 1000.0));
    }
    Some(Duration::from_millis((parse_http_date(value)? - now_ms).max(0) as u64))
}

/// `Wed, 21 Oct 2026 07:28:00 GMT`.
fn parse_http_date(value: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let found = re!(r"^\w{3}, (\d{2}) (\w{3}) (\d{4}) (\d{2}:\d{2}:\d{2}) GMT$").captures(value)?;
    let month = MONTHS.iter().position(|month| *month == &found[2])? + 1;
    js::parse_date(&format!("{}-{month:02}-{}T{}Z", &found[3], &found[1], &found[4]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    fn failure(kind: LlmErrorKind, status: Option<u16>, message: &str) -> Error {
        LlmError { status, ..LlmError::new(kind, message) }.into()
    }

    fn asks_for(retry_after: &str) -> Error {
        LlmError { retry_after: Some(retry_after.into()), ..LlmError::new(LlmErrorKind::Status, "busy") }.into()
    }

    fn delay(failures: u32, error: &Error, random: f64) -> u64 {
        RetryPolicy::default().delay(failures, error, random).as_millis() as u64
    }

    #[test]
    fn waits_longer_each_time() {
        let error = anyhow!("boom");
        assert_eq!(delay(1, &error, 0.0), 500);
        assert_eq!(delay(1, &error, 1.0), 1500);
        assert_eq!(delay(2, &error, 0.5), 2000);
        assert_eq!(delay(1000, &error, 1.0), 30_000);
        let policy = RetryPolicy { max_delay: Duration::from_secs(4), ..Default::default() };
        assert_eq!(policy.delay(8, &error, 1.0), Duration::from_secs(4));
    }

    #[test]
    fn waits_as_long_as_the_server_asks() {
        assert_eq!(delay(1, &asks_for("3"), 1.0), 3000);
        assert_eq!(delay(1, &asks_for(" 0.25 "), 1.0), 250);
        assert_eq!(delay(1, &asks_for("86400"), 1.0), 30_000);
        assert_eq!(delay(1, &asks_for("soon"), 1.0), 1500, "not a time");
        assert_eq!(delay(1, &anyhow!("429: retry after 7 seconds"), 1.0), 7000);
        assert_eq!(delay(1, &anyhow!("{{\"Retry-After\": 250ms}}"), 1.0), 250);
        assert_eq!(delay(1, &anyhow!("retry-after: 250ms"), 1.0), 250);
        let now = js::parse_date("2026-10-21T07:28:00Z").unwrap();
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:28:09 GMT", now), Some(Duration::from_secs(9)));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2026 07:27:00 GMT", now), Some(Duration::ZERO));
    }

    #[test]
    fn tries_again_only_what_may_work_later() {
        use LlmErrorKind::*;
        for (kind, status, message, transient) in [
            (Cancelled, None, "Request was aborted.", false),
            (Connection, None, "No connection", true),
            (Timeout, None, "Too slow", true),
            (Status, Some(401), "rate limit", false),
            (Status, Some(408), "", true),
            (Status, Some(429), "Insufficient quota", true),
            (Status, Some(529), "", true),
            (Response, None, "Overloaded", true),
            (Response, None, "The model does not exist", false),
        ] {
            assert_eq!(is_transient(&failure(kind, status, message)), transient, "{kind:?} {status:?} {message}");
            assert_eq!(is_transient(&failure(kind, status, message).context("The model failed")), transient, "with a context");
        }
    }

    #[test]
    fn reads_messages_like_2x() {
        let cases = crate::testing::fixture::<serde_json::Value>("turn.json")["stream_errors"].take();
        let cases: Vec<(String, bool)> = serde_json::from_value(cases).unwrap();
        assert!(cases.len() > 30);
        for (message, transient) in cases {
            assert_eq!(is_transient(&anyhow!("{message}")), transient, "{message}");
        }
    }
}
