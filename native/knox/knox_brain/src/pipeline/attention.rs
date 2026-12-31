// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a turn is about: how strongly it is put, and what the working memory keeps in view (MEM-31, stages T and A).

use super::working_memory::{CURRENT_TURN, Source, WorkingMemory};
use crate::config::MemoryConfig;
use crate::retrieval::gate;
use crate::retrieval::item::{InjectedMemoryItem, ItemKind};
use crate::retrieval::query::RetrievalQuery;
use crate::text::valence;
use crate::text::words::Intent;
use crate::types::EmotionalValence;
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, json};

const SLOT_CHARS: usize = 800;
/// Shown memories that the working memory is turned to after a prompt was built.
const HIGHLIGHTS: usize = 3;
/// What a message is worth before its words are looked at.
const PRIOR: f64 = 0.5;

/// How strongly a text is put. `i0` is the relevance it starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Weight {
    pub salience: f64,
    pub valence: EmotionalValence,
    pub i0: f64,
}

/// Stage A (`Amygdala.weight`).
pub fn weigh(text: &str, role: &str) -> Weight {
    let salience = valence::salience(text, role, PRIOR).clamp(0.0, 1.0);
    Weight { salience, valence: valence::feeling(text), i0: salience }
}

/// Stage T (`Thalamus.filterTurn`): a new task starts with an empty scratchpad, and a follow-up looks at what it goes on with.
pub fn focus(memory: &mut WorkingMemory, message: &str, query: &RetrievalQuery, config: &MemoryConfig) {
    if query.intent == Intent::NewTask {
        memory.clear();
    }
    let follows = query.intent == Intent::Continuation && !js::trim(&query.text).is_empty();
    memory.attend(if follows { &query.text } else { message }, config);
}

/// Puts the message into the slot of the current turn. Its weight never decides whether it gets there.
pub fn hold(memory: &mut WorkingMemory, message: &str, weight: &Weight) {
    let message = js::trim(message);
    if !message.is_empty() {
        let details = Map::from_iter([
            ("valence".to_owned(), json!(weight.valence)),
            ("salience".to_owned(), json!(weight.salience)),
            ("i0".to_owned(), json!(weight.i0)),
        ]);
        memory.add(CURRENT_TURN, js::truncate(message, SLOT_CHARS), Source::User, weight.i0, Some(details));
    }
}

/// After a prompt was built (B_s→T): what it shows is in view for the next turn. Only what passed the gate, so that nothing irrelevant
/// is raised.
pub fn look_at_shown(memory: &mut WorkingMemory, items: &[InjectedMemoryItem], config: &MemoryConfig) {
    let is_memory = |item: &&InjectedMemoryItem| matches!(item.kind, ItemKind::Semantic | ItemKind::Episodic);
    let shown = items.iter().filter(is_memory).filter(|item| gate::is_evidence(&item.reason) && !item.title.is_empty());
    for item in shown.take(HIGHLIGHTS) {
        memory.attend(&item.title, config);
    }
}
