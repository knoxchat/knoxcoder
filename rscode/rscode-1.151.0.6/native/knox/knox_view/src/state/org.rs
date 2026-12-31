// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat needs to know of the Department; its view and its settings add their own.

use knox_types::protocol::org::OrgBoardSnapshot;

#[derive(Clone, Debug, Default)]
pub struct OrgState {
    /// The next message goes to the Department's intake, not to the model (ORG-045).
    pub department_mode: bool,
    /// Loaded in the chat too: it says whether there is a Department, and how much waits in its inbox.
    pub board: Option<OrgBoardSnapshot>,
}
