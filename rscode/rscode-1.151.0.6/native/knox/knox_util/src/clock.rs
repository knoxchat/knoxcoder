// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The time, which a test can fix for its thread.

use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

thread_local!(static FIXED: Cell<Option<i64>> = const { Cell::new(None) });

/// `Date.now()`.
pub fn now_ms() -> i64 {
    FIXED.get().unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX)))
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    crate::js::iso_string(now_ms())
}

/// Fixes the clock of this thread (`vi.setSystemTime`); `None` lets it run again. `#[tokio::test]` runs on one thread.
pub fn set_for_test(now: Option<i64>) {
    FIXED.set(now);
}
