// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory view does. The chat's own use of the memory is in `stream` and `config`.

use super::Controller;

impl Controller {
    /// The memory changed, or its page opened: reads the open tab again.
    pub(super) async fn refresh_memory(&self) {}
}
