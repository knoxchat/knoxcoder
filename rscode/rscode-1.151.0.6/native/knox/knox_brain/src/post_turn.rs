// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory does with a turn that ended (`postTurnWrite.ts`).

use crate::llm::{self, Ask, Exchange, Remembered};
use crate::sleep::schedule::Sleeper;
use crate::store::Db;
use crate::types::MemoryRef;
use crate::{cite, summary_tree};
use anyhow::Result;
use async_trait::async_trait;
use knox_util::{js, log::Logger};
use serde::Serialize;
use std::collections::HashSet;

const LOG: Logger = Logger("brain-turn");

#[derive(Clone, Copy, Debug, Default)]
pub struct Turn<'a> {
    pub session_id: &'a str,
    pub user_message: &'a str,
    pub assistant_message: &'a str,
    pub tool_summary: &'a str,
    pub title: &'a str,
    pub workspace_dir: &'a str,
    pub turn_id: Option<&'a str>,
    pub succeeded: Option<bool>,
    pub user_corrected: Option<bool>,
    pub recipe_hint: Option<&'a str>,
}

/// The parts of the pipeline that a turn goes through.
#[async_trait]
pub trait TurnParts: Send + Sync {
    type Attribution: Send;

    /// The memories that the answer was shown, without pinned and standing ones. Asked before the turn is attributed, which
    /// lets go of them.
    fn shown(&self, session_id: &str) -> Vec<MemoryRef>;

    /// Settles which memories the answer used, and plans the ablation probe of the turn.
    fn attribute(&self, turn: &Turn<'_>) -> Result<Self::Attribution>;

    /// Is there nothing in the turn that lasts (`shouldSkipPostTurnExtract`)? A short preference is something.
    fn is_empty(&self, turn: &Turn<'_>, min_chars: f64) -> bool;

    /// Makes the conversation the active one (`trackSession`).
    fn track_session(&self, turn: &Turn<'_>) -> Result<()>;

    /// Extracts by rules, when the model stored nothing; how many facts and entities.
    async fn write_by_rules(&self, turn: &Turn<'_>, attribution: Option<Self::Attribution>) -> Result<usize>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Written {
    pub stored: usize,
    /// Memory is off, or there was nothing to keep.
    pub skipped: bool,
    pub llm_used: bool,
    pub heuristic_used: bool,
}

/// The newest message of the user and the newest reply.
fn messages_of_turn(db: &Db, session_id: &str) -> Result<Vec<MemoryRef>> {
    let mut messages = Vec::new();
    for role in ["user", "assistant"] {
        let id: Option<i64> =
            db.value("SELECT id FROM brain_episodic WHERE session_id = ? AND role = ? AND tombstoned_at IS NULL ORDER BY id DESC LIMIT 1", (session_id, role))?;
        messages.extend(id.map(MemoryRef::episodic));
    }
    Ok(messages)
}

/// Takes a finished turn in (`runPostTurnWrite`): attributes it, puts it into the summary tree, starts the idle time of the
/// conversation again and keeps what it states. With idle extraction on, which is the default, no model is called: the
/// conversation is read whole once it is quiet (NEW-04).
pub async fn write<P: TurnParts>(ask: &Ask<'_>, sleeper: &Sleeper, parts: &P, turn: &Turn<'_>) -> Result<Written> {
    let nothing = Written { skipped: true, ..Written::default() };
    // FIX-05: off means no new writes and no attribution.
    if !ask.brain.is_enabled() {
        return Ok(nothing);
    }
    let title = Some(js::trim(turn.title)).filter(|title| !title.is_empty()).unwrap_or("Chat session");
    let turn = &Turn {
        user_message: js::trim(turn.user_message),
        assistant_message: js::trim(turn.assistant_message),
        tool_summary: js::trim(turn.tool_summary),
        title,
        ..*turn
    };
    // NEW-02: read before the turn is attributed.
    let shown = parts.shown(turn.session_id);
    let attribution = match parts.attribute(turn) {
        Ok(attribution) => Some(attribution),
        Err(error) => {
            LOG.warn(format_args!("the turn was not attributed: {error:#}"));
            None
        }
    };
    // FIX-21: every turn, also one that the lines below skip.
    sleeper.note_activity(turn.session_id);
    // FIX-31: now, not at the next consolidation, which links what fails here.
    if let Err(error) = ask.brain.db().and_then(|db| summary_tree::ingest_session(&db, turn.session_id)) {
        LOG.warn(format_args!("the turn is not in the summary tree yet: {error:#}"));
    }
    let config = ask.config();
    if parts.is_empty(turn, config.post_turn_min_chars) {
        return Ok(nothing);
    }
    parts.track_session(turn)?;

    let remembered = if config.extract_on_idle { Remembered::default() } else { ask_about(ask, turn, &shown).await? };
    if remembered.memories > 0 {
        return Ok(Written { stored: remembered.memories, llm_used: remembered.llm_used, ..Written::default() });
    }
    let stored = parts.write_by_rules(turn, attribution).await?;
    Ok(Written { stored, llm_used: remembered.llm_used, heuristic_used: true, ..Written::default() })
}

/// Sources of what the model keeps are the turn and the memories that the answer cited; the others it was shown only limit
/// the trust.
async fn ask_about(ask: &Ask<'_>, turn: &Turn<'_>, shown: &[MemoryRef]) -> Result<Remembered> {
    let cited: HashSet<String> = cite::parse(turn.assistant_message).iter().map(|cite| format!("{}:{}", cite.kind, cite.id)).collect();
    let (used, other): (Vec<MemoryRef>, Vec<MemoryRef>) = shown.iter().partition(|memory| cited.contains(&format!("{}:{}", memory.kind, memory.id)));
    let mut sources = messages_of_turn(&*ask.brain.db()?, turn.session_id)?;
    sources.extend(used);
    let result = [turn.assistant_message, turn.tool_summary].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n");
    let exchange = Exchange {
        action: if turn.user_message.is_empty() { "chat turn" } else { js::truncate(turn.user_message, 500) },
        result: js::truncate(&result, 2000),
        session_id: Some(turn.session_id),
        derived_from: &sources,
        trust_sources: &other,
    };
    Ok(llm::remember(ask, &exchange).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::Brain;
    use crate::llm::MemoryModel;
    use crate::llm::tests::{Asking, Script};
    use crate::provenance::MemorySrc;
    use crate::store::{semantic, sessions};
    use crate::testing::{fact, new_fact, session, turn};
    use crate::types::{MemoryKind, StoreInput};
    use knox_types::CancellationToken;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::Arc;

    /// The pipeline, which writes down what it is asked for.
    #[derive(Default)]
    struct Parts {
        shown: Vec<MemoryRef>,
        empty: bool,
        broken: bool,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl TurnParts for Parts {
        type Attribution = &'static str;

        fn shown(&self, _: &str) -> Vec<MemoryRef> {
            self.calls.lock().push("shown".into());
            self.shown.clone()
        }

        fn attribute(&self, turn: &Turn<'_>) -> Result<&'static str> {
            self.calls.lock().push(format!("attribute {:?}", turn.user_message));
            anyhow::ensure!(!self.broken, "no room");
            Ok("settled")
        }

        fn is_empty(&self, _: &Turn<'_>, min_chars: f64) -> bool {
            assert_eq!(min_chars, 80.0);
            self.empty
        }

        fn track_session(&self, turn: &Turn<'_>) -> Result<()> {
            self.calls.lock().push(format!("track {}", turn.title));
            Ok(())
        }

        async fn write_by_rules(&self, _: &Turn<'_>, attribution: Option<&'static str>) -> Result<usize> {
            self.calls.lock().push(format!("rules {attribution:?}"));
            Ok(2)
        }
    }

    const TURN: Turn<'_> = Turn {
        session_id: "s",
        user_message: " always use bun ",
        assistant_message: "I'll remember that.",
        tool_summary: "",
        title: " ",
        workspace_dir: "/w/app",
        turn_id: None,
        succeeded: None,
        user_corrected: None,
        recipe_hint: None,
    };

    fn asking(script: Option<&Arc<Script>>) -> (Asking, Sleeper) {
        let asking = Asking::new(script);
        session(&asking.db(), "s");
        turn(&asking.db(), "s", "user", "always use bun");
        let brain = Arc::new(Brain::new(asking.test.brain.path().to_owned()));
        let sleeper = Sleeper::new(brain, Arc::new(MemoryModel::default()), Arc::new(()), CancellationToken::new());
        (asking, sleeper)
    }

    const BUN: &str =
        r#"{"memories":[{"category":"preference","title":"Preference: use bun","content":"always use bun","importance":0.7}],"entities":[],"pattern":null}"#;

    /// NEW-04: with idle extraction, the default, only the rules work after a turn.
    #[tokio::test]
    async fn no_model_is_asked_after_a_turn() {
        let script = Script::new([("", Ok(BUN))]);
        let (asking, sleeper) = asking(Some(&script));
        let parts = Parts::default();
        let written = write(&asking.ask(), &sleeper, &parts, &TURN).await.unwrap();
        assert_eq!(written, Written { stored: 2, skipped: false, llm_used: false, heuristic_used: true });
        assert_eq!(*parts.calls.lock(), ["shown", "attribute \"always use bun\"", "track Chat session", "rules Some(\"settled\")"]);
        assert_eq!(script.asked(), 0);
        assert!(sleeper.next_idle().is_some_and(|(_, session)| session == "s"));
        assert!(summary_tree::root_of(&asking.db(), "s").unwrap().is_some());
    }

    /// FIX-21: it used to leave the timer unarmed.
    #[tokio::test]
    async fn an_empty_turn_starts_the_idle_time_too() {
        let (asking, sleeper) = asking(None);
        let parts = Parts { empty: true, broken: true, ..Parts::default() };
        assert_eq!(write(&asking.ask(), &sleeper, &parts, &TURN).await.unwrap(), Written { skipped: true, ..Written::default() });
        assert!(sleeper.next_idle().is_some());
        assert_eq!(parts.calls.lock().len(), 2);
    }

    /// FIX-05.
    #[tokio::test]
    async fn a_brain_that_is_switched_off_learns_nothing() {
        let (asking, sleeper) = asking(None);
        asking.test.brain.set_enabled(false);
        let parts = Parts::default();
        assert!(write(&asking.ask(), &sleeper, &parts, &TURN).await.unwrap().skipped);
        assert!(parts.calls.lock().is_empty() && sleeper.next_idle().is_none());
    }

    #[tokio::test]
    async fn the_rules_work_only_when_the_model_kept_nothing() {
        let script = Script::new([("", Ok(BUN))]);
        let (asking, sleeper) = asking(Some(&script));
        asking.db().save_config("extract_on_idle", "false").unwrap();
        let parts = Parts::default();
        let written = write(&asking.ask(), &sleeper, &parts, &TURN).await.unwrap();
        assert_eq!(written, Written { stored: 1, skipped: false, llm_used: true, heuristic_used: false });
        assert!(!parts.calls.lock().iter().any(|call| call.starts_with("rules")));
        let kept: Vec<(String, String)> = asking.db().rows("SELECT category, content FROM brain_semantic WHERE source_session_id = 's'", []).unwrap();
        assert_eq!(kept, [("preference".into(), "always use bun".into())]);

        asking.model.set(Some(Script::new([("", Ok(r#"{"memories":[],"entities":[],"pattern":null}"#))])));
        let written = write(&asking.ask(), &sleeper, &parts, &Turn { user_message: "", ..TURN }).await.unwrap();
        assert_eq!(written, Written { stored: 2, skipped: false, llm_used: true, heuristic_used: true });
    }

    /// NEW-02: what the answer cited is a source; what it was only shown limits the trust.
    #[tokio::test]
    async fn a_memory_that_the_answer_cited_is_a_source() {
        let answer = json!({ "memories": [{ "category": "fact", "title": "Gate", "content": "The gate has two keys in total." }] }).to_string();
        let script = Script::new([("", Ok(answer.as_str()))]);
        let (asking, sleeper) = asking(Some(&script));
        let (reply, cited, shown) = {
            let db = asking.db();
            db.save_config("extract_on_idle", "false").unwrap();
            let reply = turn(&db, "s", "assistant", "The gate has a second key.");
            let page = StoreInput { src: Some(MemorySrc::External), ..new_fact("Page", "a page says that the gate is blue") };
            (reply, fact(&db, "Key", "the gate has one key"), semantic::insert(&db, &page).unwrap())
        };
        let parts = Parts { shown: [cited, shown].map(MemoryRef::semantic).to_vec(), ..Parts::default() };
        let message = format!("It has a second key [mem:semantic:{cited}], not 999 [mem:semantic:999].");
        write(&asking.ask(), &sleeper, &parts, &Turn { assistant_message: &message, tool_summary: "read gate.md", ..TURN }).await.unwrap();
        assert!(script.prompts.lock()[0].0.contains(&format!("Action: always use bun\nResult: {message}\nread gate.md")));
        let db = asking.db();
        let (id, src): (i64, MemorySrc) = db.row("SELECT id, src FROM brain_semantic WHERE title = 'Gate'", []).unwrap().unwrap();
        assert_eq!(src, MemorySrc::External);
        let sources: Vec<(MemoryKind, i64)> =
            db.rows("SELECT source_type, source_id FROM brain_memory_sources WHERE memory_id = ? ORDER BY source_type, source_id", [id]).unwrap();
        assert_eq!(sources, [(MemoryKind::Episodic, 1), (MemoryKind::Episodic, reply), (MemoryKind::Semantic, cited)]);
        assert!(sessions::get(&db, "s").unwrap().is_some());
    }
}
