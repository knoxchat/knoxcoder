// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workspace checkpoint engine (`host/checkpoints`).
//!
//! - [`store`]: the files of a store, each format on its own.
//! - [`engine`]: the checkpoints of one folder. It blocks, and knows nothing of other folders.
//! - [`folder`]: an engine with the queue of its changes.
//! - [`manager`]: the folders and sessions of a window, for async callers; [`ide`] is the same for tools.
//! - [`host`]: what the app has to provide.
#![forbid(unsafe_code)]

pub mod engine;
pub mod events;
pub mod folder;
pub mod host;
pub mod id;
pub mod ide;
pub mod ignore;
pub mod inline_diff;
pub mod json;
pub mod manager;
pub mod model;
mod node_path;
mod parallel;
pub mod sandbox;
pub mod settings;
pub mod store;
#[cfg(test)]
mod testing;
pub mod time;

use knox_util::i18n::Dictionary;
use std::sync::LazyLock;

/// The texts of checkpoints, also those that the app shows.
pub static TEXTS: LazyLock<Dictionary> =
    LazyLock::new(|| Dictionary::new(&[include_str!("../locales/en/checkpoints.json")], &[include_str!("../locales/zh/checkpoints.json")]));

#[cfg(test)]
mod tests {
    #[test]
    fn every_text_has_both_languages() {
        assert_eq!(super::TEXTS.untranslated(), Vec::<&str>::new());
        for key in [
            "checkpoint.encrypt.missingKey",
            "checkpoint.encrypt.decryptFailed",
            "checkpoint.error.sandbox",
            "checkpoint.error.quotaExceeded",
            "checkpoint.error.reconstruct",
            "checkpoint.restoreProgress.title",
            "checkpoint.restoreProgress.cancelled",
            "checkpoint.stash.empty",
            "checkpoint.stash.conflicts",
            "checkpoint.cherryPick.empty",
            "checkpoint.cherryPick.conflicts",
            "checkpoint.revert.empty",
            "checkpoint.revert.conflicts",
            "checkpoint.merge.continued",
            "checkpoint.merge.aborted",
            "checkpoint.blame.unsupported",
            "checkpoint.blame.openGraph",
            "checkpoint.worktree.created",
            "checkpoint.worktree.failed",
            "checkpoint.bisect.found",
            "checkpoint.bisect.reset",
            "checkpoint.checkout.refusedDirty",
            "checkpoint.checkout.switched",
            "checkpoint.checkout.detached",
            "checkpoint.corrupt",
            "checkpoint.diff.showingDiff",
            "checkpoint.fileHistory.followedDetail",
            "checkpoint.monitor.healthyAgeTooltip",
            "checkpoint.graph.title",
            "checkpoint.graph.cannotDeleteActive",
            "checkpoint.graph.cannotDeleteMain",
            "checkpoint.graph.mergeFailed",
            "checkpoint.graph.integrationUnavailable",
            "checkpoint.graph.bundleFilter",
            "checkpoint.graph.allFilesFilter",
        ] {
            assert_ne!(super::TEXTS.t(key), key);
        }
    }
}
