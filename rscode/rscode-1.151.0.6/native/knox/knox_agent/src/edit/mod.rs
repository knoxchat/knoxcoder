// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edits that a model writes, as line diffs (`core/edit`, `core/diff`).
//!
//! [`stream_diff_lines`] asks a model for an edit and compares its answer with the old lines while it arrives.
//! [`lazy::apply_instantly`] puts a code block of the chat into a file without a model.

pub mod assist;
mod distance;
pub mod lazy;
pub mod lines;
mod stream_diff;
mod stream_edit;

pub use stream_diff::stream_diff;
pub use stream_edit::stream_diff_lines;

use anyhow::Result;
use futures::stream::BoxStream;
use knox_types::DiffLine;

/// Lines of a model's answer, without their `\n`.
pub type LineStream = BoxStream<'static, Result<String>>;
/// Dropping it stops the model's request.
pub type DiffStream = BoxStream<'static, Result<DiffLine>>;

/// `text.split(/\r?\n/)`.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    // A `\r` at the very end is not part of a line break.
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    lines
}

#[cfg(test)]
mod tests;
