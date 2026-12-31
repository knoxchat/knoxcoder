// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The queue of the ablation probes (`ablation.ts`, MEM-59). [`crate::retrieval::ablation`] chooses and judges them.

use super::{Inner, LOG};
use crate::credit::{self, Outcome, Settled};
use crate::llm::NoAnswer;
use crate::post_turn::Turn;
use crate::retrieval::ablation::{self, ANSWER_TOKENS_MAX, Job, QUEUE_MAX, Run, TOKENS_EXPECTED};
use crate::store::rate_limit;
use crate::thompson::Seeded;
use anyhow::Result;
use knox_types::CancellationToken;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Probes {
    waiting: Mutex<VecDeque<Job>>,
    /// Held by the one who works on the queue.
    at_work: tokio::sync::Mutex<()>,
}

impl Probes {
    pub fn len(&self) -> usize {
        self.waiting.lock().len()
    }

    #[cfg(test)]
    pub fn is_at_work(&self) -> bool {
        self.at_work.try_lock().is_err()
    }

    /// A conversation that is closed or deleted asks nothing more.
    pub fn close(&self, session_id: &str) {
        self.waiting.lock().retain(|job| job.session_id.as_deref() != Some(session_id));
    }

    fn add(&self, job: Job) {
        let mut waiting = self.waiting.lock();
        if waiting.len() < QUEUE_MAX {
            waiting.push_back(job);
        }
    }
}

impl Inner {
    /// Perhaps asks again later without one of the memories of a turn that went well (`scheduleAblation`). It never fails the turn.
    pub(super) fn plan_probe(self: &Arc<Self>, turn: &Turn<'_>, settled: &Settled) {
        if settled.outcome != Outcome::Succeeded || !self.brain.config().ablation_enabled || !self.model.is_set() {
            return;
        }
        let of_turn = ablation::Turn {
            id: &settled.turn_id,
            session_id: Some(turn.session_id).filter(|id| !id.is_empty()),
            scope_key: None,
            question: turn.user_message,
            answer: turn.assistant_message,
        };
        let queued = self.probes.len();
        let job = self.db().and_then(|db| ablation::choose(&db, &of_turn, queued, &mut Seeded::random()));
        match job {
            Ok(Some(job)) => {
                self.probes.add(job);
                let inner = self.clone();
                self.in_background(async move { inner.run_probes(&inner.cancel).await });
            }
            Ok(None) => {}
            Err(error) => LOG.debug(format_args!("no probe: {error:#}")),
        }
    }

    /// Runs what waits (`drainAblationQueue`). A second caller leaves it to the first.
    pub(super) async fn run_probes(&self, cancel: &CancellationToken) {
        let Ok(_at_work) = self.probes.at_work.try_lock() else { return };
        for _ in 0..QUEUE_MAX {
            if cancel.is_cancelled() {
                return;
            }
            let Some(job) = self.probes.waiting.lock().pop_front() else { return };
            if let Err(error) = self.run_probe(&job, cancel).await {
                LOG.debug(format_args!("a probe came to nothing: {error:#}"));
            }
        }
    }

    async fn run_probe(&self, job: &Job, cancel: &CancellationToken) -> Result<()> {
        let is_allowed = rate_limit::allows(&*self.db()?, TOKENS_EXPECTED)?;
        if !is_allowed {
            return Ok(());
        }
        let (with_all, without) = job.prompts();
        // The model is asked anew: the same question may get another answer, and how far apart two are is what the control shows.
        let mut answers = Vec::new();
        for prompt in [with_all, without] {
            match self.model.ask_again(&prompt, ANSWER_TOKENS_MAX, cancel).await {
                Ok(answer) => answers.push(answer),
                Err(NoAnswer::Failed(error)) => return Err(error),
                Err(_) => return Ok(()),
            }
        }
        let (Some(without), Some(control)) = (answers.pop(), answers.pop()) else { return Ok(()) };
        if job.session_id.as_deref().is_some_and(|id| self.is_deleted(id)) {
            return Ok(());
        }
        let run = Run { without, control: Some(control), ..Run::default() };
        let active = self.active();
        ablation::settle(&*self.db()?, job, &run, |db, row| credit::count_probe(db, row, &active)).map(drop)
    }
}
