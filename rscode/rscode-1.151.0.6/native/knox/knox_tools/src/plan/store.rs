// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The plans of all sessions.

use super::{CLEARED, DEFAULT_TITLE, PlanStep, StepStatus, TaskPlan, file};
use anyhow::{Result, anyhow};
use knox_shell::jobs::Subscription;
use knox_types::{AssistantMessage, ChatHistoryItem, ChatMessage, MessageContent, MessagePart, ThinkingMessage};
use knox_util::log::Logger;
use knox_util::{clock, js};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

const LOG: Logger = Logger("Plan");

/// Which step is meant: by its id or its number from 1, then by its title.
#[derive(Clone, Copy, Debug, Default)]
pub struct StepRef<'a> {
    pub id: Option<&'a str>,
    pub title: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StepChange<'a> {
    pub status: Option<StepStatus>,
    pub title: Option<&'a str>,
}

impl From<StepStatus> for StepChange<'_> {
    fn from(status: StepStatus) -> Self {
        Self { status: Some(status), title: None }
    }
}

type Listener = Arc<dyn Fn(&str) + Send + Sync>;

/// One plan for each session. Clones share the plans. A session without an id has the plan `default`, which is never on disk.
///
/// The default keeps plans in memory only.
#[derive(Clone, Default)]
pub struct PlanStore(Arc<Shared>);

#[derive(Default)]
struct Shared {
    sessions: Option<PathBuf>,
    /// `None`: cleared, whatever the disk says.
    plans: Mutex<HashMap<String, Option<TaskPlan>>>,
    /// Held while a file is written, so that the newest plan is written last.
    saving: Mutex<()>,
    listeners: RwLock<Vec<(u64, Listener)>>,
    subscribed: AtomicU64,
}

fn session_key(session: Option<&str>) -> &str {
    session.map(js::trim).filter(|id| !id.is_empty()).unwrap_or("default")
}

/// Text parts of a message, or what it says.
fn message_text(message: &ChatMessage) -> Cow<'_, str> {
    let content = match message {
        ChatMessage::User { content } => content,
        ChatMessage::Assistant(AssistantMessage { content, .. }) | ChatMessage::Thinking(ThinkingMessage { content, .. }) => content,
        ChatMessage::System { content } => return content.into(),
        ChatMessage::Tool(result) => return result.content.as_str().into(),
    };
    match content {
        MessageContent::Text(text) => text.into(),
        MessageContent::Parts(parts) => {
            let text = |part: &'_ MessagePart| match part {
                MessagePart::Text { text } => text.clone(),
                MessagePart::ImageUrl { .. } => String::new(),
            };
            parts.iter().map(text).collect::<Vec<_>>().join("\n").into()
        }
    }
}

fn find(plan: &TaskPlan, step: StepRef) -> Option<usize> {
    let given = |text: Option<&'_ str>| text.map(js::trim).filter(|text| !text.is_empty()).map(str::to_string);
    if let Some(id) = given(step.id) {
        if let Some(found) = plan.steps.iter().position(|step| step.id == id) {
            return Some(found);
        }
        let number = id.parse().ok().filter(|number: &f64| number.fract() == 0.0 && *number >= 1.0 && *number <= plan.steps.len() as f64);
        if let Some(number) = number {
            return Some(number as usize - 1);
        }
    }
    let title = given(step.title)?.to_lowercase();
    plan.steps.iter().position(|step| step.title.to_lowercase() == title)
}

fn change(plan: &mut TaskPlan, index: usize, change: StepChange) {
    if change.status == Some(StepStatus::InProgress) {
        for other in plan.steps.iter_mut().filter(|other| other.status == StepStatus::InProgress) {
            other.status = StepStatus::Pending;
        }
    }
    let step = &mut plan.steps[index];
    step.status = change.status.unwrap_or(step.status);
    if let Some(title) = change.title.map(js::trim).filter(|title| !title.is_empty()) {
        step.title = title.into();
    }
    if !step.status.is_open() {
        plan.promote_next();
    }
    plan.updated_at = clock::now_ms();
}

fn read_steps(raw: &[Value], start: usize) -> impl Iterator<Item = PlanStep> {
    raw.iter().enumerate().filter_map(move |(offset, raw)| PlanStep::read(raw, start + offset))
}

fn new_plan(title: Option<&str>, steps: &[Value]) -> TaskPlan {
    let title = title.map(js::trim).filter(|title| !title.is_empty()).unwrap_or(DEFAULT_TITLE);
    let mut plan = TaskPlan { title: title.into(), steps: read_steps(steps, 0).collect(), updated_at: clock::now_ms() };
    plan.promote_next();
    plan
}

impl PlanStore {
    /// Keeps the plans of saved sessions beside them; `sessions` is [`knox_util::paths::sessions`].
    pub fn in_folder(sessions: PathBuf) -> Self {
        Self(Arc::new(Shared { sessions: Some(sessions), ..Shared::default() }))
    }

    fn plans(&self) -> MutexGuard<'_, HashMap<String, Option<TaskPlan>>> {
        self.0.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The plan in memory, or the one on disk after a restart.
    fn load<'a>(&self, plans: &'a mut HashMap<String, Option<TaskPlan>>, key: &str) -> Option<&'a mut TaskPlan> {
        if !plans.contains_key(key) {
            let sessions = self.0.sessions.as_deref().filter(|_| key != "default")?;
            plans.insert(key.into(), Some(file::read(sessions, key)?));
        }
        plans.get_mut(key)?.as_mut()
    }

    pub fn get(&self, session: Option<&str>) -> Option<TaskPlan> {
        self.load(&mut self.plans(), session_key(session)).cloned()
    }

    /// Writes the file and tells the listeners. A plan that cannot be saved does not stop the turn.
    fn changed(&self, key: &str) {
        self.save(key);
        self.tell(key);
    }

    fn save(&self, key: &str) {
        if let Some(sessions) = self.0.sessions.as_deref().filter(|_| key != "default") {
            let _saving = self.0.saving.lock().unwrap_or_else(PoisonError::into_inner);
            let plan = self.plans().get(key).cloned().flatten();
            if let Err(error) = file::write(sessions, key, plan.as_ref()) {
                LOG.warn(format!("The plan of a session was not saved: {error:#}"));
            }
        }
    }

    fn tell(&self, key: &str) {
        let listeners: Vec<Listener> = self.0.listeners.read().unwrap_or_else(PoisonError::into_inner).iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(key);
        }
    }

    fn put(&self, session: Option<&str>, plan: TaskPlan) -> TaskPlan {
        let key = session_key(session);
        self.plans().insert(key.into(), Some(plan.clone()));
        self.changed(key);
        plan
    }

    /// Changes the plan of a session, or a new empty one. When `change` fails, nothing has changed.
    fn edit(&self, session: Option<&str>, change: impl FnOnce(&mut TaskPlan) -> Result<()>) -> Result<TaskPlan> {
        let key = session_key(session);
        let plan = {
            let mut plans = self.plans();
            let mut plan = self.load(&mut plans, key).cloned().unwrap_or_else(|| new_plan(None, &[]));
            change(&mut plan)?;
            plans.insert(key.into(), Some(plan.clone()));
            plan
        };
        self.changed(key);
        Ok(plan)
    }

    /// Replaces the plan. Steps are texts or `{title, id?, status?}`; the first open one becomes current.
    pub fn create(&self, session: Option<&str>, title: Option<&str>, steps: &[Value]) -> TaskPlan {
        self.put(session, new_plan(title, steps))
    }

    /// The same steps under another title.
    pub fn rename(&self, session: Option<&str>, title: &str) -> Result<TaskPlan> {
        self.edit(session, |plan| {
            plan.title = title.into();
            plan.promote_next();
            plan.updated_at = clock::now_ms();
            Ok(())
        })
    }

    /// Adds steps at the end (`addPlanSteps`).
    pub fn add(&self, session: Option<&str>, steps: &[Value]) -> Result<TaskPlan> {
        self.edit(session, |plan| {
            plan.steps.extend(read_steps(steps, plan.steps.len()));
            plan.promote_next();
            plan.updated_at = clock::now_ms();
            Ok(())
        })
    }

    /// Changes one step (`updatePlanStep`). Only one step is current, and after a step that ends the next pending one is.
    pub fn update(&self, session: Option<&str>, step: StepRef, changed: StepChange) -> Result<TaskPlan> {
        self.edit(session, |plan| {
            let index = find(plan, step).ok_or_else(|| anyhow!("No plan step matching {}.", step.id.or(step.title).unwrap_or("(missing step_id)")))?;
            change(plan, index, changed);
            Ok(())
        })
    }

    /// Ends a step (`completePlanStep`): the current one when none is named, or when the named one has ended already.
    pub fn complete(&self, session: Option<&str>, step: StepRef) -> Result<TaskPlan> {
        self.edit(session, |plan| {
            let named = find(plan, step);
            let current = plan.steps.iter().position(|step| step.status == StepStatus::InProgress);
            let target = match named {
                Some(named) if plan.steps[named].status.is_open() => Some(named),
                named => current.or(named),
            };
            let index = target.ok_or_else(|| anyhow!("No plan step matching {}.", step.title.unwrap_or("(missing step_id)")))?;
            change(plan, index, StepStatus::Done.into());
            Ok(())
        })
    }

    pub fn clear(&self, session: Option<&str>) {
        let key = session_key(session);
        self.plans().insert(key.into(), None);
        self.changed(key);
    }

    /// Forgets the plan of a session that is deleted, and its file (`removePersistedPlan`).
    pub fn delete(&self, session: &str) {
        let key = session_key(Some(session));
        {
            let _saving = self.0.saving.lock().unwrap_or_else(PoisonError::into_inner);
            self.plans().remove(key);
            if let Some(sessions) = &self.0.sessions
                && let Err(error) = file::remove(sessions, key)
            {
                LOG.warn(format!("The plan of a deleted session is still there: {error:#}"));
            }
        }
        self.tell(key);
    }

    /// The plan the loop holds a turn open for: that of the session, or else the newest in the transcript (`resolveOpenPlan`). `None`
    /// when it has no steps.
    pub fn open_plan(&self, session: Option<&str>, messages: &[ChatMessage]) -> Option<TaskPlan> {
        if let Some(plan) = self.get(session) {
            return Some(plan).filter(|plan| !plan.steps.is_empty());
        }
        for message in messages.iter().rev() {
            let text = message_text(message);
            if text.contains(CLEARED) {
                return None;
            }
            if let Some(plan) = TaskPlan::parse(&text).filter(|plan| !plan.steps.is_empty()) {
                return Some(plan);
            }
        }
        None
    }

    /// The block for the prompt (`formatPlanInject`); empty without a plan.
    pub fn prompt(&self, session: Option<&str>) -> String {
        self.get(session).map(|plan| plan.to_text()).unwrap_or_default()
    }

    /// [`PlanStore::prompt`]; without a plan, the newest one in the chat comes back into the store (`formatPlanInjectFromHistory`), so
    /// that its steps can be completed again.
    pub fn prompt_from_history(&self, session: Option<&str>, history: &[ChatHistoryItem]) -> String {
        let live = self.prompt(session);
        if !live.is_empty() {
            return live;
        }
        for item in history.iter().rev() {
            let context = item.context_items.iter().map(|item| (item.name == "Plan" && item.description == "cleared", item.content.as_str()));
            let message = match &item.message {
                ChatMessage::User { content: MessageContent::Text(text) }
                | ChatMessage::Assistant(AssistantMessage { content: MessageContent::Text(text), .. })
                | ChatMessage::Thinking(ThinkingMessage { content: MessageContent::Text(text), .. })
                | ChatMessage::System { content: text } => text,
                ChatMessage::Tool(result) => &result.content,
                _ => "",
            };
            for (cleared, text) in context.chain([(false, message)]) {
                if cleared || text.contains(CLEARED) {
                    return String::new();
                }
                if let Some(plan) = TaskPlan::parse(text) {
                    return self.adopt(session, plan).to_text();
                }
            }
        }
        String::new()
    }

    fn adopt(&self, session: Option<&str>, mut plan: TaskPlan) -> TaskPlan {
        if session.is_none_or(str::is_empty) || plan.steps.is_empty() {
            return plan;
        }
        plan.promote_next();
        plan.updated_at = clock::now_ms();
        self.put(session, plan)
    }

    /// Calls `listener` with the id of the session after each change of its plan; it reads the plan with [`PlanStore::get`].
    pub fn subscribe(&self, listener: impl Fn(&str) + Send + Sync + 'static) -> Subscription {
        let id = self.0.subscribed.fetch_add(1, Ordering::Relaxed);
        self.0.listeners.write().unwrap_or_else(PoisonError::into_inner).push((id, Arc::new(listener)));
        let shared = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.listeners.write().unwrap_or_else(PoisonError::into_inner).retain(|(other, _)| *other != id);
            }
        })
    }
}
