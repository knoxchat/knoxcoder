// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The model of memory with what keeps a bad connection harmless: another attempt after a passing error, a breaker that
//! stops asking a provider that is down, and the answers of the last hour.

use super::NoAnswer;
use anyhow::anyhow;
use indexmap::IndexMap;
use knox_types::{CancellationToken, CompletionOptions, Llm};
use knox_util::{clock, js};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde::Serialize;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const FAILURES_TO_OPEN: u32 = 5;
const OPEN_MS: i64 = 60_000;
const PROBES_TO_CLOSE: u32 = 2;

const RETRIES: u32 = 2;
const RETRY_BASE_MS: f64 = 500.0;
const RETRY_MAX_MS: f64 = 10_000.0;
const RETRY_JITTER: f64 = 0.3;

const KEPT_ANSWERS: usize = 200;
const ANSWER_MS: i64 = 60 * 60 * 1000;

// ── Circuit breaker ───────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    #[default]
    Closed,
    Open,
    /// The time is over: the next calls find out whether the provider is back.
    HalfOpen,
}

#[derive(Clone, Copy, Debug, Default)]
struct Breaker {
    state: BreakerState,
    failures: u32,
    successes: u32,
    last_failure_ms: i64,
}

impl Breaker {
    fn allows(&mut self) -> bool {
        if self.state == BreakerState::Open {
            if clock::now_ms() - self.last_failure_ms < OPEN_MS {
                return false;
            }
            self.state = BreakerState::HalfOpen;
            self.successes = 0;
        }
        true
    }

    fn succeeded(&mut self) {
        match self.state {
            BreakerState::HalfOpen => {
                self.successes += 1;
                if self.successes >= PROBES_TO_CLOSE {
                    self.state = BreakerState::Closed;
                    self.failures = 0;
                }
            }
            BreakerState::Closed => self.failures = 0,
            // Another call opened it meanwhile.
            BreakerState::Open => {}
        }
    }

    fn failed(&mut self) {
        self.failures += 1;
        self.last_failure_ms = clock::now_ms();
        if self.state == BreakerState::HalfOpen || self.failures >= FAILURES_TO_OPEN {
            self.state = BreakerState::Open;
        }
    }
}

// ── Another attempt ───────────────────────────────────────────────────────

/// Worth another attempt: the network, the load of the server, a timeout.
fn is_transient(error: &anyhow::Error) -> bool {
    /// How `knox_llm` starts the message of a refused request: `429 slow down`, `HTTP 503 Service Unavailable from …`.
    static STATUS: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^(?:http )?(?:429|502|503|504)\b"));
    const PASSING: [&str; 21] = [
        "econnrefused",
        "econnreset",
        "etimedout",
        "epipe",
        "network",
        "socket hang up",
        "fetch failed",
        // The same as Rust says it.
        "connection refused",
        "connection reset",
        "premature close",
        "rate limit",
        "too many requests",
        "throttl",
        "timeout",
        "timed out",
        "deadline exceeded",
        "temporarily unavailable",
        "service unavailable",
        "internal server error",
        "overloaded",
        "broken pipe",
    ];
    let message = format!("{error:#}").to_lowercase();
    STATUS.is_match(&message) || PASSING.iter().any(|part| message.contains(part))
}

/// A little longer than twice the last wait; no two windows ask again at the same moment.
fn wait_before(retry: u32, random: f64) -> Duration {
    let wait = (RETRY_BASE_MS * f64::from(1 << retry)).min(RETRY_MAX_MS);
    Duration::from_secs_f64((wait + wait * RETRY_JITTER * random) / 1000.0)
}

// ── Answers of the last hour ──────────────────────────────────────────────

/// The key is the prompt with single spaces. (2.x kept 32 bits of a hash, so one prompt could get the answer of another.)
#[derive(Default)]
struct Answers {
    kept: IndexMap<String, (String, i64)>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl Answers {
    fn key(prompt: &str) -> String {
        prompt.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
    }

    fn get(&mut self, prompt: &str) -> Option<String> {
        let key = Self::key(prompt);
        let kept = self.kept.shift_remove(&key).filter(|(_, at)| clock::now_ms() - at <= ANSWER_MS);
        let Some((answer, at)) = kept else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        // The last one used is the last to go.
        self.kept.insert(key, (answer.clone(), at));
        Some(answer)
    }

    fn put(&mut self, prompt: &str, answer: String) {
        let key = Self::key(prompt);
        if self.kept.len() >= KEPT_ANSWERS && !self.kept.contains_key(&key) {
            self.kept.shift_remove_index(0);
            self.evictions += 1;
        }
        self.kept.insert(key, (answer, clock::now_ms()));
    }

    fn evict_expired(&mut self) -> usize {
        let before = self.kept.len();
        let now = clock::now_ms();
        self.kept.retain(|_, (_, at)| now - *at <= ANSWER_MS);
        let evicted = before - self.kept.len();
        self.evictions += evicted as u64;
        evicted
    }
}

// ── The model ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Diagnostics {
    pub breaker: BreakerState,
    pub failures: u32,
    /// Milliseconds since 1970; 0 without one.
    pub last_failure_ms: i64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_evictions: u64,
    pub cache_size: usize,
}

/// The model that memory asks (`ResilientLlm`, `brainRuntime.llm`). One for each brain; the app sets it when the user picks
/// another one.
#[derive(Default)]
pub struct MemoryModel {
    llm: RwLock<Option<Arc<dyn Llm>>>,
    breaker: Mutex<Breaker>,
    answers: Mutex<Answers>,
}

impl MemoryModel {
    pub fn new(llm: Option<Arc<dyn Llm>>) -> Self {
        Self { llm: RwLock::new(llm), ..Self::default() }
    }

    pub fn set(&self, llm: Option<Arc<dyn Llm>>) {
        *self.llm.write() = llm;
    }

    pub fn is_set(&self) -> bool {
        self.llm.read().is_some()
    }

    /// The answer without spaces around it. A call that the caller ends says nothing about the provider, so the breaker does
    /// not count it.
    pub(super) async fn complete(&self, prompt: &str, max_tokens: u64, cancel: &CancellationToken) -> Result<String, NoAnswer> {
        if self.is_set()
            && self.breaker.lock().allows()
            && !cancel.is_cancelled()
            && let Some(answer) = self.answers.lock().get(prompt).filter(|answer| !answer.is_empty())
        {
            return Ok(answer);
        }
        let answer = self.ask_again(prompt, max_tokens, cancel).await?;
        self.answers.lock().put(prompt, answer.clone());
        Ok(answer)
    }

    /// [`Self::complete`] without the answers that are kept, neither to look one up nor to keep this one.
    pub(crate) async fn ask_again(&self, prompt: &str, max_tokens: u64, cancel: &CancellationToken) -> Result<String, NoAnswer> {
        let llm = self.llm.read().clone().ok_or(NoAnswer::NoModel)?;
        if !self.breaker.lock().allows() {
            return Err(anyhow!("Circuit breaker is open — LLM provider appears unavailable").into());
        }
        if cancel.is_cancelled() {
            return Err(NoAnswer::Cancelled);
        }
        let ask = async {
            let mut retry = 0;
            loop {
                let options = CompletionOptions { max_tokens: Some(max_tokens), ..CompletionOptions::default() };
                match llm.complete(prompt.to_owned(), cancel.clone(), options).await {
                    Err(error) if retry < RETRIES && is_transient(&error) => {
                        tokio::time::sleep(wait_before(retry, crate::thompson::Rng::next(&mut crate::thompson::Seeded::random()))).await;
                        retry += 1;
                    }
                    answer => return answer,
                }
            }
        };
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(NoAnswer::Cancelled),
            answer = ask => answer,
        };
        match answer {
            Ok(answer) => {
                self.breaker.lock().succeeded();
                Ok(js::trim(&answer).to_owned())
            }
            Err(_) if cancel.is_cancelled() => Err(NoAnswer::Cancelled),
            Err(error) => {
                self.breaker.lock().failed();
                Err(error.into())
            }
        }
    }

    pub fn diagnostics(&self) -> Diagnostics {
        let (breaker, answers) = (*self.breaker.lock(), self.answers.lock());
        Diagnostics {
            breaker: breaker.state,
            failures: breaker.failures,
            last_failure_ms: breaker.last_failure_ms,
            cache_hits: answers.hits,
            cache_misses: answers.misses,
            cache_evictions: answers.evictions,
            cache_size: answers.kept.len(),
        }
    }

    /// Closes the breaker and forgets the answers.
    pub fn reset(&self) {
        *self.breaker.lock() = Breaker::default();
        *self.answers.lock() = Answers::default();
    }

    /// Drops the answers older than an hour; how many.
    pub fn evict_expired(&self) -> usize {
        self.answers.lock().evict_expired()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::Script;

    fn failing(message: &str) -> anyhow::Error {
        anyhow!("{message}")
    }

    #[test]
    fn the_breaker_opens_and_probes() {
        clock::set_for_test(Some(1_000_000));
        let mut breaker = Breaker::default();
        for _ in 0..4 {
            breaker.failed();
        }
        breaker.succeeded();
        for _ in 0..4 {
            breaker.failed();
        }
        assert!(breaker.allows(), "a success starts the count again");
        breaker.failed();
        assert!(!breaker.allows());
        clock::set_for_test(Some(1_000_000 + OPEN_MS));
        assert!(breaker.allows());
        assert_eq!(breaker.state, BreakerState::HalfOpen);
        breaker.failed();
        assert!(!breaker.allows(), "a failed probe opens it again");
        clock::set_for_test(Some(1_000_000 + 2 * OPEN_MS));
        assert!(breaker.allows());
        breaker.succeeded();
        assert_eq!(breaker.state, BreakerState::HalfOpen);
        breaker.succeeded();
        assert_eq!((breaker.state, breaker.failures), (BreakerState::Closed, 0));
        clock::set_for_test(None);
    }

    #[test]
    fn errors_that_pass() {
        for message in [
            "fetch failed",
            "429 slow down",
            "HTTP 503 Service Unavailable from https://x",
            "Request timed out.",
            "Overloaded",
            "Premature close",
            "ThrottlingException",
        ] {
            assert!(is_transient(&failing(message)), "{message}");
        }
        for message in ["401 no key", "HTTP 400 Bad Request from https://x/429", "Invalid API key", "Request was aborted.", "4290 things"] {
            assert!(!is_transient(&failing(message)), "{message}");
        }
        assert!(is_transient(&failing("connection reset by peer").context("asking")));
    }

    #[test]
    fn waits() {
        let ms = |retry, random| wait_before(retry, random).as_secs_f64() * 1000.0;
        assert_eq!([ms(0, 0.0), ms(1, 0.0), ms(4, 0.0), ms(6, 0.0)], [500.0, 1000.0, 8000.0, 10_000.0]);
        assert!((ms(1, 1.0) - 1300.0).abs() < 1e-6);
    }

    #[test]
    fn answers_live_for_an_hour_and_the_oldest_goes_first() {
        clock::set_for_test(Some(0));
        let mut answers = Answers::default();
        answers.put(" a\n b ", "1".into());
        assert_eq!(answers.get("a b").as_deref(), Some("1"));
        clock::set_for_test(Some(ANSWER_MS + 1));
        assert_eq!(answers.get("a b"), None);
        for number in 0..KEPT_ANSWERS {
            answers.put(&number.to_string(), "x".into());
        }
        assert!(answers.get("0").is_some());
        answers.put("one more", "x".into());
        assert!(answers.get("1").is_none() && answers.get("0").is_some());
        assert_eq!((answers.kept.len(), answers.evictions), (KEPT_ANSWERS, 1));
        clock::set_for_test(Some(3 * ANSWER_MS));
        assert_eq!(answers.evict_expired(), KEPT_ANSWERS);
        clock::set_for_test(None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_passing_error_is_tried_again_and_others_are_not() {
        let cancel = CancellationToken::new();
        let script = Script::new([("flaky", Err("fetch failed")), ("bad", Err("Invalid API key"))]);
        script.then("flaky", " good ");
        let model = MemoryModel::new(Some(script.clone()));
        assert_eq!(model.complete("flaky", 10, &cancel).await.unwrap(), "good");
        assert_eq!(script.asked(), 2);
        assert_eq!(model.complete("flaky", 10, &cancel).await.unwrap(), "good");
        assert_eq!(script.asked(), 2, "the answer is kept");
        assert!(model.complete("bad", 10, &cancel).await.is_err());
        assert_eq!((script.asked(), model.diagnostics().failures), (3, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_provider_that_is_down_is_left_alone() {
        let cancel = CancellationToken::new();
        let script = Script::new([("", Err("Invalid API key"))]);
        let model = MemoryModel::new(Some(script.clone()));
        for number in 0..7 {
            assert!(matches!(model.complete(&number.to_string(), 10, &cancel).await, Err(NoAnswer::Failed(_))));
        }
        assert_eq!((script.asked(), model.diagnostics().breaker), (5, BreakerState::Open));
        model.reset();
        assert!(model.complete("again", 10, &cancel).await.is_err());
        assert_eq!(script.asked(), 6);
    }

    #[tokio::test(start_paused = true)]
    async fn ending_a_call_is_no_failure_of_the_provider() {
        let cancel = CancellationToken::new();
        let model = MemoryModel::new(Some(Script::new([("", Err("fetch failed"))])));
        let asked = model.complete("x", 10, &cancel);
        let ended = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        };
        let (answer, ()) = tokio::join!(asked, ended);
        assert!(matches!(answer, Err(NoAnswer::Cancelled)));
        assert_eq!(model.diagnostics().failures, 0);
    }
}
