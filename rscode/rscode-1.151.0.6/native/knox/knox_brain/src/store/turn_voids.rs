// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! NEW-18: answers the user threw away.
//!
//! A cited memory is credited when the next message does not object. Restoring a checkpoint or sending the same message
//! again says that the answer was not accepted, but not that a memory was wrong, so the turn is voided: its memories get
//! neither credit nor penalty. Only ids are stored, and they go with the conversation.

use super::Db;
use crate::types::text_enum;
use anyhow::Result;
use knox_util::js;

text_enum! {
    VoidReason { CheckpointRestore = "checkpoint_restore", Regenerated = "regenerated" } else Regenerated
}

/// Voids the latest attributed turn of a session; its id, if there is one.
pub fn void_latest(db: &Db, session_id: &str, reason: VoidReason) -> Result<Option<String>> {
    let turn: Option<String> = db.value(
        "SELECT turn_id FROM brain_attribution WHERE session_id = ? AND turn_id IS NOT NULL AND turn_id != ''
          ORDER BY datetime(created_at) DESC, id DESC LIMIT 1",
        [js::trim(session_id)],
    )?;
    if let Some(turn) = &turn {
        db.run("INSERT OR IGNORE INTO brain_turn_voids (turn_id, session_id, reason) VALUES (?, ?, ?)", (turn, js::trim(session_id), reason))?;
    }
    Ok(turn)
}

pub fn reason_of(db: &Db, turn_id: &str) -> Result<Option<VoidReason>> {
    db.value("SELECT reason FROM brain_turn_voids WHERE turn_id = ?", [turn_id])
}

/// Is the newest message of the user the one before it again? Attribution runs after the answer, so the newest is the one
/// that the answer was for.
pub fn is_resend(db: &Db, session_id: &str) -> Result<bool> {
    let last: Vec<String> = db
        .values("SELECT content FROM brain_episodic WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL ORDER BY id DESC LIMIT 2", [session_id])?;
    let words = |text: &str| text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    Ok(match last.as_slice() {
        [newest, before] => js::len(&words(newest)) >= 8 && words(newest) == words(before),
        _ => false,
    })
}

pub fn drop_of(db: &Db, session_id: &str) -> Result<()> {
    db.run("DELETE FROM brain_turn_voids WHERE session_id = ?", [session_id])?;
    Ok(())
}
