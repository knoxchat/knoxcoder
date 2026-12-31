// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a turn has to know of the session's plan (`core/tools/planStore.ts`), which is in the [`PlanStore`].

use knox_tools::plan::PlanStore;
use knox_types::ChatMessage;

/// A plan with steps to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPlan {
    pub remaining: u32,
    /// Tells the model to go on (`buildPlanHoldInstruction`). It has [`PLAN_HOLD`](knox_llm::messages::markers::PLAN_HOLD) in it.
    pub instruction: String,
}

/// The plan of one session. When the store has none, as after a restart, the last plan in the transcript counts (`resolveOpenPlan`).
pub trait Plan: Send + Sync {
    /// `None`: there is no plan, or all of it is done.
    fn open(&self, messages: &[ChatMessage]) -> Option<OpenPlan>;

    /// The plan as the prompt shows it (`formatPlanInject`).
    fn prompt_text(&self, messages: &[ChatMessage]) -> Option<String>;
}

/// The plan of a session in the store.
#[derive(Clone)]
pub struct SessionPlan {
    pub store: PlanStore,
    pub session: Option<String>,
}

impl Plan for SessionPlan {
    fn open(&self, messages: &[ChatMessage]) -> Option<OpenPlan> {
        let plan = self.store.open_plan(self.session.as_deref(), messages)?;
        let remaining = plan.remaining();
        (remaining > 0).then(|| OpenPlan { remaining: remaining.try_into().unwrap_or(u32::MAX), instruction: plan.hold_instruction() })
    }

    fn prompt_text(&self, messages: &[ChatMessage]) -> Option<String> {
        let text = self.store.prompt(self.session.as_deref());
        if text.is_empty() { self.store.open_plan(self.session.as_deref(), messages).map(|plan| plan.to_text()) } else { Some(text) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_llm::messages::markers::PLAN_HOLD;
    use knox_tools::plan::{StepRef, StepStatus};
    use serde_json::json;

    #[test]
    fn a_turn_knows_the_plan_of_its_session() {
        let store = PlanStore::default();
        let plan = SessionPlan { store: store.clone(), session: Some("s".into()) };
        assert_eq!((plan.open(&[]), plan.prompt_text(&[])), (None, None));

        let made = store.create(Some("s"), Some("Port"), &[json!("Read"), json!("Write")]);
        let open = plan.open(&[]).unwrap();
        assert!(open.remaining == 2 && open.instruction.contains(PLAN_HOLD) && open.instruction.contains("Write"), "{}", open.instruction);
        assert_eq!(plan.prompt_text(&[]), Some(made.to_text()));

        // After a restart only the transcript knows it.
        let restarted = SessionPlan { store: PlanStore::default(), ..plan.clone() };
        let transcript = [ChatMessage::user(made.to_text())];
        assert_eq!(restarted.open(&transcript).map(|open| open.remaining), Some(2));
        assert_eq!(restarted.prompt_text(&transcript), Some(made.to_text()));

        store.update(Some("s"), StepRef { id: Some("1"), title: None }, StepStatus::Skipped.into()).unwrap();
        store.complete(Some("s"), StepRef { id: Some("2"), title: None }).unwrap();
        assert_eq!(plan.open(&transcript), None, "what is done counts more than an old message");
    }
}
