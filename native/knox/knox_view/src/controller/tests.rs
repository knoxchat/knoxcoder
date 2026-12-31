// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The controller in a [`Window`] without an editor.

mod checkpoints;
mod composer;
mod config;
mod memory;
mod org;
mod panels;
mod recipes;
mod sessions;
mod tools;
mod turns;

use knox_types::protocol::events::UiEvent;
use knox_types::protocol::turn::*;
use knox_types::{ChatMessage, ChatStreamItem, ToolStatus};
use serde_json::{Value, json};

use super::*;
use crate::host::Scope;
use crate::state::ToolCall;
use crate::testing::*;
