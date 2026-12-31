// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One compaction owns a turn. When the agent loop has compacted, packing the prompt must not do it again, or it would strip
//! what the summary kept (`compactionRan` and `lastCompactionResult` in `core/context/turnScope.ts`).

use super::{Compaction, CompactionConfig, compact};
use knox_llm::messages::compile::{Budget, Compactor};
use knox_types::ChatMessage;
use knox_types::protocol::events::CompactionApplied;
use knox_util::log::Logger;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const LOG: Logger = Logger("Compaction");

tokio::task_local! {
    static TURN: TurnCompaction;
}

/// The compactions of one turn. Clones are the same turn.
#[derive(Clone, Default)]
pub struct TurnCompaction(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    is_owned: bool,
    last: Option<CompactionApplied>,
}

impl TurnCompaction {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `turn` so that [`HistoryCompactor`] knows it. A turn inside another one, such as a subagent's, has its own.
    pub async fn scope<T>(&self, turn: impl Future<Output = T>) -> T {
        TURN.scope(self.clone(), turn).await
    }

    /// Notes a compaction by the owner of the turn. After it, [`HistoryCompactor`] leaves the history alone.
    pub fn record(&self, compaction: &Compaction) {
        self.own(compaction.event());
    }

    pub(crate) fn own(&self, last: Option<CompactionApplied>) {
        *self.state() = State { is_owned: true, last };
    }

    pub fn is_owned(&self) -> bool {
        self.state().is_owned
    }

    /// The last compaction that made the chat shorter, once.
    pub fn take_last(&self) -> Option<CompactionApplied> {
        self.state().last.take()
    }
}

/// Compacts without a model while a prompt is packed. Give it to the models as their `compactor`.
#[derive(Clone, Copy, Default)]
pub struct HistoryCompactor;

impl Compactor for HistoryCompactor {
    fn compact(&self, messages: &[ChatMessage], budget: Budget) -> Option<Vec<ChatMessage>> {
        let turn = TURN.try_with(TurnCompaction::clone).ok();
        if turn.as_ref().is_some_and(TurnCompaction::is_owned) {
            return None;
        }
        let compaction = compact(messages.to_vec(), budget, CompactionConfig::default());
        if let Some(turn) = turn {
            turn.state().last = compaction.event();
        }
        if compaction.tokens_saved == 0 {
            return None;
        }
        LOG.info(format_args!(
            "The history has {} tokens less ({} of {} messages, deduplicated: {}, summarized: {})",
            compaction.tokens_saved,
            compaction.messages.len(),
            compaction.original_message_count,
            compaction.deduplicated,
            compaction.summary.is_some()
        ));
        Some(compaction.messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: Budget = Budget { context_length: 1_000, max_tokens: 100, tool_tokens: 0, safety_buffer: 50 };

    fn long_history() -> Vec<ChatMessage> {
        (0..12).map(|i| ChatMessage::user(format!("Task {i}: {}", "change the parser. ".repeat(20)))).collect()
    }

    #[tokio::test]
    async fn compacts_once_per_turn() {
        let turn = TurnCompaction::default();
        turn.scope(async {
            let shorter = HistoryCompactor.compact(&long_history(), BUDGET).unwrap();
            assert!(shorter.len() < 12);
            assert_eq!(turn.take_last().unwrap().compacted_message_count as usize, shorter.len());
            assert_eq!(turn.take_last(), None);

            turn.record(&compact(long_history(), BUDGET, CompactionConfig::default()));
            assert_eq!(HistoryCompactor.compact(&long_history(), BUDGET), None);
            assert!(turn.take_last().is_some());

            // A subagent has a turn of its own.
            let inner = TurnCompaction::default();
            inner.scope(async { assert!(HistoryCompactor.compact(&long_history(), BUDGET).is_some()) }).await;
        })
        .await;
        assert!(HistoryCompactor.compact(&long_history(), BUDGET).is_some());
    }

    #[test]
    fn leaves_a_short_history() {
        assert_eq!(HistoryCompactor.compact(&long_history()[..1], BUDGET), None);
        assert_eq!(HistoryCompactor.compact(&[], BUDGET), None);
    }
}
