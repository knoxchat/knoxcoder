// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Puts a code block of the chat into a file. The block may leave code out, with comments such as `// ... existing code ...`
//! in its place (`core/edit/lazy`).

mod deterministic;
mod replace;
mod stream;
mod unified_diff;

pub use stream::stream_lazy_apply;

use crate::ast::{self, Grammars};
use knox_types::DiffLine;
use knox_util::{i18n::t, log::Logger, uri};

const LOG: Logger = Logger("LazyApply");

/// The diff that puts `code` into the file at `uri`, found with syntax trees or as a unified diff. `None` when it is not
/// certain enough; then a model has to do it. This parses the file, so call it on a thread that may block.
pub fn apply_instantly(grammars: &Grammars, old_file: &str, code: &str, uri: &str) -> Option<Vec<DiffLine>> {
    if ast::language_of_extension(&uri::extension(uri)).is_some()
        && let Some(diff) = deterministic::apply(grammars, old_file, code, uri)
    {
        return Some(diff);
    }
    if !unified_diff::is_unified_diff(code) {
        return None;
    }
    unified_diff::apply(old_file, code).inspect_err(|error| LOG.error(format_args!("{} {error}", t("failedToApplyUnifiedDiff")))).ok()
}

#[cfg(test)]
mod tests;
