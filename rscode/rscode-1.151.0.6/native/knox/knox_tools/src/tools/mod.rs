// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tools, one file for each or for a family. [`crate::registry`] lists them.

pub mod apply_patch;
pub mod ask_user;
pub mod await_shell;
pub mod build;
pub mod composite;
pub mod create_file;
pub mod debug;
pub mod delete_file;
pub mod edit_file;
pub mod exact_search;
pub mod fetch_url;
pub mod generate_tests;
pub mod git;
pub mod git_bisect;
pub mod glob;
pub mod kconfig;
pub mod lsp;
pub mod maintainers;
pub mod memory;
pub mod org;
pub mod plan;
pub mod pty;
pub mod qemu;
pub mod read_file;
pub mod read_open_file;
pub mod recipe;
pub mod search_web;
pub mod skill;
pub mod task;
pub mod terminal;
pub mod view_diff;
pub mod view_repo_map;
pub mod view_subdirectory;
pub mod workspace_checkpoint;
pub mod write_file;

use knox_types::{ToolCallError, ToolCallErrorCode};

/// The error of a tool whose port is still to come.
pub(crate) fn not_ported(name: &str) -> anyhow::Error {
    ToolCallError::new(ToolCallErrorCode::InternalError, name, format!("Tool \"{name}\" is not available in this version yet")).into()
}
