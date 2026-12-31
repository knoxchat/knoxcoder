// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat needs to know of the checkpoints; the Checkpoint Graph adds its own.

#[derive(Clone, Debug, Default)]
pub struct CheckpointsState {
    /// The chat's session, that the Checkpoint Graph shows. Empty when there is none.
    pub chat_session_id: String,
    /// The checkpoint that the host asked to show.
    pub selected: Option<String>,
}
