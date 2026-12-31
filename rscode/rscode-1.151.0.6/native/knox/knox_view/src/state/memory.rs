// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat needs to know of the memory; the Memory view adds its own.

use knox_types::protocol::core::InjectedMemory;

#[derive(Clone, Debug)]
pub struct MemoryState {
    /// `memory_mode` of the memory's configuration.
    pub mode: String,
    /// The memories that the last prompt got.
    pub last_inject: Vec<InjectedMemory>,
}

impl Default for MemoryState {
    fn default() -> Self {
        Self { mode: "summarized".into(), last_inject: Vec::new() }
    }
}
