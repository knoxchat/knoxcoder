// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a build, a test run or a boot printed, and the commands that check the workspace (`core/tools/build`).

pub mod cargo;
pub mod cross_compile;
pub mod diagnostics;
pub mod gate;
pub mod oops;
pub mod pinned_crates;
pub mod qemu_monitor;
pub mod remedies;
pub mod rustdoc;
pub mod shell_log;
pub mod terminal_error;
pub mod test_output;
pub mod test_runner;
mod toolchain;
pub mod verify;

pub use knox_util::oracle;

use std::borrow::Cow;

/// `text` without colours and cursor moves.
pub fn strip_ansi(text: &str) -> Cow<'_, str> {
    pattern!(r"\x1b\[[0-9;]*[A-Za-z]").replace_all(text, "")
}

/// `text.split(/\r?\n/)`, without the `\r` of a line end that was cut in two.
pub(crate) fn lines(text: &str) -> impl DoubleEndedIterator<Item = &str> + Clone {
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// A number that a pattern matched as digits.
pub(crate) fn number(digits: &str) -> u64 {
    digits.parse().unwrap_or(u64::MAX)
}
