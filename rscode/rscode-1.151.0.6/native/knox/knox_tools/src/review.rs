// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which sessions review their edits, kept across restarts (`core/tools/reviewStore.ts`): a file for each session in
//! `~/.knoxcoder/review`, and `pref.json` with the user's last choice for sessions that never made one.

use crate::staged::{StagedEdits, Stored, write_json};
use knox_util::log::Logger;
use knox_util::paths;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

const LOG: Logger = Logger("StagedReview");

/// The sessions with review on.
#[derive(Default)]
pub struct Reviews(Mutex<HashMap<String, Arc<StagedEdits>>>);

fn session_file(session_id: &str) -> PathBuf {
    folder().join(format!("{}.json", re!(r"[^\w.-]").replace_all(session_id, "_")))
}

fn folder() -> PathBuf {
    paths::global().join("review")
}

fn save_or_log(path: &Path, value: &Value) {
    if let Err(error) = write_json(path, value) {
        LOG.warn(format_args!("the choice to review edits was not saved: {error}"));
    }
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn set_preference(enabled: bool) {
    save_or_log(&folder().join("pref.json"), &json!({ "enabled": enabled }));
}

impl Reviews {
    /// The staged edits of a session with review on (`ensureReviewLoaded`).
    pub fn get(&self, session_id: &str) -> Option<Arc<StagedEdits>> {
        let mut sessions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(staged) = sessions.get(session_id) {
            return Some(Arc::clone(staged));
        }
        let file = session_file(session_id);
        let stored = read::<Stored>(&file);
        let is_new = stored.is_none();
        let stored = stored.unwrap_or_else(|| {
            let preference = read::<Value>(&folder().join("pref.json"));
            Stored { enabled: preference.is_some_and(|preference| preference["enabled"] == true), files: Vec::new() }
        });
        if !stored.enabled {
            return None;
        }
        let staged = Arc::new(StagedEdits::stored_in(file, stored.files));
        if is_new {
            staged.save();
        }
        sessions.insert(session_id.into(), Arc::clone(&staged));
        Some(staged)
    }

    /// Turns review on, for new sessions too.
    pub fn enable(&self, session_id: &str) -> Arc<StagedEdits> {
        set_preference(true);
        if let Some(staged) = self.get(session_id) {
            return staged;
        }
        let staged = Arc::new(StagedEdits::stored_in(session_file(session_id), Vec::new()));
        staged.save();
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(session_id.into(), Arc::clone(&staged));
        staged
    }

    /// Turns review off; `false` when edits are staged, which the user has to apply or discard first.
    pub fn disable(&self, session_id: &str) -> bool {
        if self.get(session_id).is_some_and(|staged| !staged.is_empty()) {
            return false;
        }
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(session_id);
        save_or_log(&session_file(session_id), &json!({ "enabled": false, "files": [] }));
        set_preference(false);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::staged::staging_ide;
    use crate::testing::MemoryIde;
    use knox_util::testing::GlobalDir;

    #[tokio::test]
    async fn staged_edits_survive_a_restart() {
        let global = GlobalDir::new();
        let reviews = Reviews::default();
        assert!(reviews.get("s/1").is_none(), "review is off until the user wants it");
        let staged = reviews.enable("s/1");
        let ide = staging_ide(MemoryIde::with([("file:///ws/a.ts", "a\n")]), staged);
        ide.write_file("file:///ws/a.ts", "b\n").await.unwrap();
        let file = std::fs::read_to_string(global.path().join("review/s_1.json")).unwrap();
        assert_eq!(file, r#"{"enabled":true,"files":[["file:///ws/a.ts",{"before":"a\n","after":"b\n"}]]}"#);

        let restarted = Reviews::default();
        assert_eq!(restarted.get("s/1").unwrap().get("file:///ws/a.ts").unwrap().after.unwrap(), "b\n");
        assert!(!restarted.disable("s/1"), "staged edits are not dropped");
        restarted.get("s/1").unwrap().discard(None).await;
        assert!(restarted.get("never decided").is_some(), "the last choice counts");
        assert!(restarted.disable("s/1") && restarted.get("s/1").is_none());
        let after = Reviews::default();
        assert!(after.get("s/1").is_none() && after.get("another").is_none() && after.get("never decided").is_some());
    }
}
