// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Closing a conversation: it gets its summary and is no longer active.

use crate::llm::{self, Ask};
use crate::sleep::SleepParts;
use crate::store::audit;
use crate::store::sessions::{self, SessionUpdate};
use anyhow::Result;
use knox_util::log::Logger;
use serde_json::json;

const LOG: Logger = Logger("brain-sessions");
/// Old conversations closed at a time.
const STALE_MAX: i64 = 10;

/// Closes a conversation (`closeSession`) and returns what is told about it. Its last topic and its working memory are the
/// caller's.
pub async fn close(ask: &Ask<'_>, session_id: &str) -> Result<String> {
    let Some(session) = sessions::get(&*ask.brain.db()?, session_id)? else {
        return Ok(format!("Session \"{session_id}\" not found."));
    };
    if session.summary.is_none_or(|summary| summary.is_empty()) && ask.config().auto_summarize {
        llm::summarize(ask, session_id, None).await?;
    }
    let db = ask.brain.db()?;
    sessions::update(&db, session_id, &SessionUpdate { is_active: Some(false), ..SessionUpdate::default() })?;
    audit::event(&db, "session:updated", &json!({ "session_id": session_id, "is_active": false, "auto_summarized": true }));
    Ok(format!("Session \"{}\" closed and summarized.", session.title))
}

/// Closes the conversations that nobody used for `hours` (`closeStaleSessions`); how many.
pub async fn close_stale(ask: &Ask<'_>, parts: &dyn SleepParts, hours: f64) -> Result<usize> {
    let stale: Vec<String> = ask.brain.db()?.values(
        "SELECT id FROM brain_sessions WHERE is_active = 1 AND updated_at < datetime('now', ?) ORDER BY updated_at ASC LIMIT ?",
        (format!("-{} hours", hours.floor().max(1.0)), STALE_MAX),
    )?;
    let mut closed = 0;
    for session in stale {
        if ask.cancel.is_cancelled() {
            break;
        }
        let result = match parts.before_close(&session) {
            Ok(()) => close(ask, &session).await.map(drop),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => closed += 1,
            Err(error) => LOG.warn(format_args!("a conversation was not closed: {error:#}")),
        }
    }
    Ok(closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::{Asking, Script};
    use crate::testing::{audited, session, turn};
    use parking_lot::Mutex;

    #[tokio::test]
    async fn a_closed_conversation_has_a_summary() {
        let script = Script::new([("Summarize the following", Ok("They moved the release to Tuesday."))]);
        let asking = Asking::new(Some(&script));
        for id in ["s", "quiet"] {
            session(&asking.db(), id);
            turn(&asking.db(), id, "user", "We release on Tuesday.");
        }
        assert_eq!(close(&asking.ask(), "nobody").await.unwrap(), "Session \"nobody\" not found.");
        assert_eq!(close(&asking.ask(), "s").await.unwrap(), "Session \"s\" closed and summarized.");
        asking.db().save_config("auto_summarize", "false").unwrap();
        close(&asking.ask(), "quiet").await.unwrap();
        // It has one: the model is not asked again.
        asking.db().save_config("auto_summarize", "true").unwrap();
        close(&asking.ask(), "s").await.unwrap();
        assert_eq!(script.asked(), 1);
        let db = asking.db();
        let [closed, quiet] = ["s", "quiet"].map(|id| sessions::get(&db, id).unwrap().unwrap());
        assert_eq!((closed.is_active, closed.summary.as_deref()), (false, Some("They moved the release to Tuesday.")));
        assert_eq!((quiet.is_active, quiet.summary), (false, None));
        assert_eq!(audited(&db, "session:updated").len(), 3);
    }

    #[tokio::test]
    async fn one_that_cannot_be_closed_does_not_stop_the_others() {
        #[derive(Default)]
        struct Parts(Mutex<Vec<String>>);
        impl SleepParts for Parts {
            fn before_close(&self, session_id: &str) -> Result<()> {
                self.0.lock().push(session_id.into());
                anyhow::ensure!(session_id != "b", "its topic is broken");
                Ok(())
            }
        }
        let asking = Asking::new(None);
        for (hours, id) in [(30, "a"), (28, "b"), (26, "c"), (1, "new")] {
            session(&asking.db(), id);
            asking.db().run("UPDATE brain_sessions SET updated_at = datetime('now', ?) WHERE id = ?", (format!("-{hours} hours"), id)).unwrap();
        }
        let parts = Parts::default();
        assert_eq!(close_stale(&asking.ask(), &parts, 24.0).await.unwrap(), 2);
        assert_eq!(*parts.0.lock(), ["a", "b", "c"]);
        let open: Vec<String> = asking.db().values("SELECT id FROM brain_sessions WHERE is_active = 1 ORDER BY id", []).unwrap();
        assert_eq!(open, ["b", "new"]);
        asking.cancel.cancel();
        assert_eq!(close_stale(&asking.ask(), &parts, 24.0).await.unwrap(), 0);
    }
}
