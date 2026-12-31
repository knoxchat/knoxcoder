// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The task that a turn works on (REL-13).
//!
//! A conversation keeps its task until a message starts something new. "continue" goes on with it, "new question: …" always
//! closes it and opens another.

use crate::store::{Db, topics};
use crate::text::words::{Intent, detect_intent};
use crate::types::BrainTask;
use anyhow::Result;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

const TITLE_CHARS: usize = 80;

/// "new question: style the button" → "style the button" (`taskTitleFromMessage`).
pub fn title(message: &str) -> String {
    static NEW_QUESTION: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:new question|new task|different question)\s*:?\s*"));
    let message = NEW_QUESTION.replace(js::trim(message), "");
    let line = js::trim(js::trim(&message).split('\n').next().unwrap_or_default());
    if line.is_empty() { "untitled task".into() } else { js::truncate(line, TITLE_CHARS).into() }
}

/// The task of a turn: the open one when `message` goes on with it, else a new one (`ensureTaskForTurn`). Without `intent`
/// the message decides.
pub fn of_turn(db: &Db, session_id: &str, message: &str, intent: Option<Intent>) -> Result<BrainTask> {
    let intent = intent.unwrap_or_else(|| detect_intent(message, "", db.config().topic_shift_jaccard));
    db.atomic(|| {
        if let Some(open) = topics::current_task(db, session_id)? {
            if intent == Intent::Continuation {
                return Ok(open);
            }
            topics::close_task(db, &open.id)?;
        }
        let topic = topics::latest_topic(db, session_id)?;
        topics::open_task(db, session_id, &title(message), topic.map(|topic| topic.id))
    })
}

/// The topic of the conversation has changed: closes its task (`closeOnTopicShift`). `last_new` is the last task that a
/// question of this conversation opened; that one is what the topic changed to, so it stays open and gets the topic.
pub fn on_topic_shift(db: &Db, session_id: &str, last_new: Option<&str>) -> Result<()> {
    let Some(open) = topics::current_task(db, session_id)? else { return Ok(()) };
    if last_new != Some(open.id.as_str()) {
        return topics::close_task(db, &open.id);
    }
    match topics::latest_topic(db, session_id)? {
        Some(topic) if open.topic_id != Some(topic.id) => topics::set_task_topic(db, &open.id, topic.id),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, session};

    #[test]
    fn a_title_is_the_first_line_without_the_prefix() {
        for (message, expected) in [
            ("new question: style the button", "style the button"),
            ("  New Task  fix the login\nand more", "fix the login"),
            ("new question:", "untitled task"),
            ("continue", "continue"),
        ] {
            assert_eq!(title(message), expected);
        }
        assert_eq!(title(&"字".repeat(100)).chars().count(), TITLE_CHARS);
    }

    #[test]
    fn a_new_question_closes_the_open_task_and_a_follow_up_keeps_it() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let opened = of_turn(&db, "s", "Implement OAuth login with JWT refresh", Some(Intent::NewTask)).unwrap();
        for intent in [Some(Intent::Continuation), None] {
            assert_eq!(of_turn(&db, "s", "continue", intent).unwrap().id, opened.id);
        }
        let next = of_turn(&db, "s", "new question: how do I style the button?", None).unwrap();
        assert_ne!(next.id, opened.id);
        assert_eq!((next.title.as_str(), next.closed_at.as_deref()), ("how do I style the button?", None));
        let tasks = topics::tasks(&db, "s").unwrap();
        assert_eq!(tasks.iter().map(|task| (task.id == opened.id, task.closed_at.is_some())).collect::<Vec<_>>(), [(true, true), (false, false)]);
        assert_eq!(topics::current_task(&db, "s").unwrap().unwrap().id, next.id);
    }

    #[test]
    fn a_follow_up_without_a_task_opens_one() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let topic = topics::current_topic(&db, "s", "login", "oauth, jwt").unwrap();
        let task = of_turn(&db, "s", "ok, continue", None).unwrap();
        assert_eq!((task.title.as_str(), task.topic_id), ("ok, continue", Some(topic.id)));
    }

    #[test]
    fn a_topic_shift_closes_the_task_unless_the_question_opened_it() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        on_topic_shift(&db, "s", None).unwrap();
        let task = of_turn(&db, "s", "Implement OAuth login", None).unwrap();
        let topic = topics::current_topic(&db, "s", "login", "oauth, jwt").unwrap();
        on_topic_shift(&db, "s", Some(&task.id)).unwrap();
        assert_eq!(topics::current_task(&db, "s").unwrap().unwrap().topic_id, Some(topic.id));
        on_topic_shift(&db, "s", None).unwrap();
        assert_eq!(topics::current_task(&db, "s").unwrap(), None);
    }
}
