// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tests of the whole of memory, as the app uses it.

mod chat;
mod dispatch;
mod numbers;
mod prompts;
mod turns;

use super::*;
use crate::llm::tests::Script;
use crate::post_turn::Turn;
use crate::retrieval::context::BuiltContext;
use crate::retrieval::item::{InjectedMemoryItem, ItemKind};
use crate::store::semantic;
use crate::testing::{TestBrain, new_fact};
use crate::types::StoreInput;
use knox_util::testing::TempDir;
use serde_json::{Map, Value, json};

/// Memory with a brain of its own, and what it told.
pub(super) struct App {
    pub memory: Memory,
    told: Arc<Mutex<Vec<Notice>>>,
    pub dir: TempDir,
}

impl std::ops::Deref for App {
    type Target = Memory;

    fn deref(&self) -> &Memory {
        &self.memory
    }
}

impl App {
    pub fn new() -> Self {
        Self::with(Arc::new(()))
    }

    pub fn with(host: Arc<dyn Host>) -> Self {
        let TestBrain { dir, brain } = TestBrain::new();
        // No draws, so that the same search finds the same.
        brain.db().unwrap().save_config("explore_rate", "0").unwrap();
        let memory = Memory::with(Arc::new(brain), host, Arc::new(()));
        let told = Arc::new(Mutex::new(Vec::new()));
        let for_listener = told.clone();
        memory.listen(move |notice| for_listener.lock().push(notice.clone()));
        Self { memory, told, dir }
    }

    pub fn db(&self) -> DbGuard<'_> {
        self.memory.inner.db().unwrap()
    }

    /// The events since the last look, with their data.
    pub fn events(&self) -> Vec<(&'static str, Value)> {
        self.notices().into_iter().filter_map(|notice| if let Notice::Event(event) = notice { Some((event.name, event.data)) } else { None }).collect()
    }

    pub fn notices(&self) -> Vec<Notice> {
        std::mem::take(&mut *self.told.lock())
    }

    /// An action that needs no model.
    pub fn ask(&self, action: &str, args: Value) -> String {
        self.memory.act(action, args.as_object().unwrap()).unwrap_or_else(|error| format!("Error: {error:#}"))
    }

    /// A conversation in the project `app`, which the user looks at.
    pub fn open(&self, id: &str) {
        self.open_session(id, id, "/w/app").unwrap();
    }

    /// Stores a fact that a conversation taught.
    pub fn learn(&self, session: &str, title: &str, content: &str) -> i64 {
        self.store(&StoreInput { session_id: Some(session.into()), importance: Some(0.9), ..new_fact(title, content) }).unwrap().id
    }

    /// What the prompt for a message gets.
    pub fn prompt(&self, session: &str, message: &str) -> BuiltContext {
        self.build_context(&about(session, message)).unwrap()
    }

    /// The working memory of a conversation.
    pub fn held(&self, session: &str) -> Vec<String> {
        self.memory.inner.with_session(session, |session| session.memory.items().into_iter().map(|item| item.content).collect()).unwrap()
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db().count(sql, []).unwrap()
    }

    /// Helpful, unhelpful and stability of a fact.
    pub fn uses(&self, id: i64) -> (f64, f64, f64) {
        self.db().row("SELECT helpful_count + 0.0, unhelpful_count + 0.0, stability FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap()
    }
}

pub(super) fn about(session: &str, message: &str) -> ContextRequest {
    ContextRequest { message: message.into(), session_id: Some(session.into()), ..ContextRequest::default() }
}

pub(super) fn has(built: &BuiltContext, id: i64) -> bool {
    item(built, id).is_some()
}

/// The entry of a fact.
pub(super) fn item(built: &BuiltContext, id: i64) -> Option<&InjectedMemoryItem> {
    built.items.iter().find(|item| item.kind == ItemKind::Semantic && item.id == Some(id))
}

/// The end of a turn that went well.
pub(super) fn ended<'a>(session: &'a str, asked: &'a str, answer: &'a str) -> FinishedTurn<'a> {
    let turn = Turn {
        session_id: session,
        user_message: asked,
        assistant_message: answer,
        title: session,
        workspace_dir: "/w/app",
        succeeded: Some(true),
        ..Turn::default()
    };
    FinishedTurn { turn, is_cancelled: false }
}
