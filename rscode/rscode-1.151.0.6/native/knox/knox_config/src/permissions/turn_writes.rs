// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! K-091: the files each session wrote last (`core/tools/turnWrites.ts`), so the policy sees "write a script, then run
//! it".

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const KEPT: usize = 16;

static WRITES: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(Mutex::default);

fn writes() -> MutexGuard<'static, HashMap<String, Vec<String>>> {
    WRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(session_id: Option<&str>) -> &str {
    session_id.map(str::trim).filter(|id| !id.is_empty()).unwrap_or("anon")
}

pub fn record(session_id: Option<&str>, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let mut writes = writes();
    let kept = writes.entry(key(session_id).to_string()).or_default();
    kept.extend(paths.iter().map(|path| path.trim()).filter(|path| !path.is_empty()).map(str::to_string));
    kept.drain(..kept.len().saturating_sub(KEPT));
}

pub fn recent(session_id: Option<&str>) -> Vec<String> {
    writes().get(key(session_id)).cloned().unwrap_or_default()
}

/// Forgets a session that ended.
pub fn reset(session_id: Option<&str>) {
    writes().remove(key(session_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_sixteen_are_kept() {
        let id = Some(" turn-writes ");
        record(id, &(0..20).map(|n| format!(" f{n} ")).collect::<Vec<_>>());
        record(Some("turn-writes"), &[" ".into()]);
        let kept = recent(id);
        assert_eq!((kept.len(), kept[0].as_str(), kept[15].as_str()), (16, "f4", "f19"));
        reset(id);
        assert!(recent(id).is_empty());
    }
}
