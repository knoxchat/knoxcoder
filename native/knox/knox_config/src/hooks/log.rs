// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The hooks that ran since Knox started. The UI shows them (`knoxchat.showHooksLog`).

use super::LOG;
use knox_types::protocol::core::HookEntry;
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use tokio::sync::broadcast;

const MAX_ENTRIES: usize = 500;

static ENTRIES: Mutex<VecDeque<HookEntry>> = Mutex::new(VecDeque::new());
static NEW: LazyLock<broadcast::Sender<HookEntry>> = LazyLock::new(|| broadcast::Sender::new(MAX_ENTRIES));

fn lock() -> MutexGuard<'static, VecDeque<HookEntry>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn add(entry: HookEntry) {
    LOG.info(format(&entry));
    let mut entries = lock();
    entries.push_back(entry.clone());
    if entries.len() > MAX_ENTRIES {
        entries.pop_front();
    }
    drop(entries);
    // It fails when no one listens.
    let _ = NEW.send(entry);
}

/// The last `limit` entries, the newest at the end.
pub fn last(limit: usize) -> Vec<HookEntry> {
    let entries = lock();
    entries.iter().skip(entries.len().saturating_sub(limit)).cloned().collect()
}

pub fn clear() {
    lock().clear();
}

/// Entries from now on.
pub fn subscribe() -> broadcast::Receiver<HookEntry> {
    NEW.subscribe()
}

/// The entry in one line, with its time in UTC.
pub fn format(entry: &HookEntry) -> String {
    let HookEntry { at, event, tool_name, command, outcome, duration_ms, detail } = entry;
    let second = at.div_euclid(1000).rem_euclid(86_400);
    let (hours, minutes, seconds) = (second / 3600, second / 60 % 60, second % 60);
    let tool = tool_name.as_ref().map(|name| format!(" {name}")).unwrap_or_default();
    let detail = detail.as_ref().filter(|detail| !detail.is_empty()).map(|detail| format!(": {detail}")).unwrap_or_default();
    format!("{hours:02}:{minutes:02}:{seconds:02} {event}{tool} {command} -> {outcome} ({duration_ms}ms){detail}")
}
