// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tool calls that wait for the user's answer (`core/agent/autonomousApproval.ts`). The UI answers with
//! `brain/resolveAutonomousTool`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use tokio::sync::oneshot;

/// The default is a denial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApprovalDecision {
    pub allow: bool,
    /// Allow this tool for the rest of the session.
    pub always: bool,
}

type Key = (String, String);

struct Waiter {
    ticket: u64,
    answer: oneshot::Sender<ApprovalDecision>,
}

static PENDING: LazyLock<Mutex<HashMap<Key, Waiter>>> = LazyLock::new(Mutex::default);

fn pending() -> MutexGuard<'static, HashMap<Key, Waiter>> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes the wait when nobody waits any more.
struct Registration {
    key: Key,
    ticket: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut pending = pending();
        if pending.get(&self.key).is_some_and(|waiter| waiter.ticket == self.ticket) {
            pending.remove(&self.key);
        }
    }
}

/// The user's answer to a call. The wait is registered at once, and dropping the future ends it.
pub fn wait_for(session_id: &str, call_id: &str) -> impl Future<Output = ApprovalDecision> + Send + 'static {
    static TICKETS: AtomicU64 = AtomicU64::new(0);
    let ticket = TICKETS.fetch_add(1, Ordering::Relaxed);
    let key = (session_id.to_string(), call_id.to_string());
    let (answer, answered) = oneshot::channel();
    pending().insert(key.clone(), Waiter { ticket, answer });
    let registration = Registration { key, ticket };
    async move {
        let _registration = registration;
        // The sender is gone when another wait took the same id: no answer is a denial.
        answered.await.unwrap_or_default()
    }
}

/// Answers a waiting call; `false` when none waits.
pub fn resolve(session_id: &str, call_id: &str, decision: ApprovalDecision) -> bool {
    let waiter = pending().remove(&(session_id.to_string(), call_id.to_string()));
    waiter.is_some_and(|waiter| waiter.answer.send(decision).is_ok())
}

/// Denies every waiting call of a cancelled session.
pub fn reject_session(session_id: &str) {
    let rejected: Vec<Waiter> = pending().extract_if(|(session, _), _| session == session_id).map(|(_, waiter)| waiter).collect();
    for waiter in rejected {
        // Nobody waits any more: there is nothing to deny.
        let _ = waiter.answer.send(ApprovalDecision::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_reaches_the_wait() {
        let answer = wait_for("s1", "c1");
        let decision = ApprovalDecision { allow: true, always: true };
        assert!(resolve("s1", "c1", decision));
        assert_eq!(answer.await, decision);
        assert!(!resolve("s1", "c1", decision));
    }

    #[tokio::test]
    async fn a_cancelled_session_is_denied() {
        let answer = wait_for("s2", "c2");
        let other = wait_for("s2b", "c2");
        reject_session("s2");
        assert_eq!(answer.await, ApprovalDecision::default());
        drop(other);
        assert!(!resolve("s2b", "c2", ApprovalDecision::default()));
    }

    #[tokio::test]
    async fn a_new_wait_with_the_same_id_ends_the_old_one() {
        let old = wait_for("s3", "c3");
        let new = wait_for("s3", "c3");
        assert_eq!(old.await, ApprovalDecision::default());
        assert!(resolve("s3", "c3", ApprovalDecision { allow: true, always: false }));
        assert!(new.await.allow);
    }
}
