// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Redacted logging through the `log` facade (`core/util/knoxLog.ts`). The app's logger sets the level; `KNOX_LOG_LEVEL`
//! raises or lowers it for Knox.

use crate::redact::redact_secrets;
use log::{Level, LevelFilter};
use std::fmt::Display;
use std::sync::LazyLock;

static LEVEL: LazyLock<LevelFilter> = LazyLock::new(|| level(&std::env::var("KNOX_LOG_LEVEL").unwrap_or_default(), cfg!(debug_assertions)));

/// `getKnoxLogLevel`: what is set, else info while developing and warn in a release.
fn level(set: &str, development: bool) -> LevelFilter {
    match set.to_ascii_lowercase().as_str() {
        "debug" => LevelFilter::Debug,
        "info" => LevelFilter::Info,
        "warn" => LevelFilter::Warn,
        "error" => LevelFilter::Error,
        _ if development => LevelFilter::Info,
        _ => LevelFilter::Warn,
    }
}

/// `createKnoxLogger(scope)`.
#[derive(Clone, Copy, Debug)]
pub struct Logger(pub &'static str);

impl Logger {
    fn emit(self, level: Level, message: &dyn Display) {
        if level <= *LEVEL {
            log::log!(target: "knox", level, "[{}] {}", self.0, redact_secrets(&message.to_string()));
        }
    }
    pub fn debug(self, message: impl Display) {
        self.emit(Level::Debug, &message);
    }
    pub fn info(self, message: impl Display) {
        self.emit(Level::Info, &message);
    }
    pub fn warn(self, message: impl Display) {
        self.emit(Level::Warn, &message);
    }
    pub fn error(self, message: impl Display) {
        self.emit(Level::Error, &message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_is_set_or_follows_the_build() {
        assert_eq!((level("", false), level("", true)), (LevelFilter::Warn, LevelFilter::Info));
        assert_eq!((level("DEBUG", false), level("error", true), level("loud", false)), (LevelFilter::Debug, LevelFilter::Error, LevelFilter::Warn));
    }
}
