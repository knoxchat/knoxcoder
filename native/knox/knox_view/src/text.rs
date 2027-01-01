// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A text for the user that is not in a language yet: what a page shows follows the language at once. And its colour.

use std::fmt::Display;

use chrono::Datelike;
use knox_util::i18n::Language;

use crate::TEXTS;
use crate::session_list::{date_text, local};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Text {
    /// A key of [`TEXTS`] with its values.
    Key(&'static str, Vec<(&'static str, Text)>),
    /// Texts with this between them.
    Joined(&'static str, Vec<Text>),
    /// A name, or the message of an error, as it came.
    Plain(String),
    /// A time, in milliseconds since 1970.
    Time(i64),
    /// `Jan 5, 2026`
    Day(i64),
    /// `Monday, Jan 5`
    Weekday(i64),
}

fn format(time: i64, format: &str) -> String {
    local(time).map(|time| time.format(format).to_string()).unwrap_or_default()
}

impl Text {
    pub const fn key(key: &'static str) -> Self {
        Self::Key(key, Vec::new())
    }

    pub fn with(key: &'static str, args: &[(&'static str, &dyn Display)]) -> Self {
        Self::Key(key, args.iter().map(|(name, value)| (*name, Self::Plain(value.to_string()))).collect())
    }

    /// The text of a value that a host sent, like `orgState_` with `ready`. One that has no text shows as it is.
    pub(crate) fn of(prefix: &str, value: &str) -> Self {
        TEXTS.key(&format!("{prefix}{value}")).map_or_else(|| Self::Plain(value.into()), Self::key)
    }

    /// `a · b`
    pub(crate) fn line(parts: impl IntoIterator<Item = Self>) -> Self {
        Self::Joined(" · ", parts.into_iter().collect())
    }

    pub fn show(&self, language: Language) -> String {
        match self {
            Self::Key(key, args) => {
                let args: Vec<(&str, String)> = args.iter().map(|(name, value)| (*name, value.show(language))).collect();
                let args: Vec<(&str, &dyn Display)> = args.iter().map(|(name, value)| (*name, value as &dyn Display)).collect();
                TEXTS.translate(language, key, &args)
            }
            Self::Joined(between, texts) => texts.iter().map(|text| text.show(language)).collect::<Vec<_>>().join(between),
            Self::Plain(text) => text.clone(),
            Self::Time(time) => date_text(*time, language, false),
            Self::Day(time) => format(*time, if language == Language::Chinese { "%Y年%-m月%-d日" } else { "%b %-d, %Y" }),
            Self::Weekday(time) if language == Language::Chinese => {
                let day = local(*time).map(|time| ["日", "一", "二", "三", "四", "五", "六"][time.weekday().num_days_from_sunday() as usize]);
                format!("{}星期{}", format(*time, "%-m月%-d日"), day.unwrap_or_default())
            }
            Self::Weekday(time) => format(*time, "%A, %b %-d"),
        }
    }
}

/// The colour of a chip or a badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Muted,
    Green,
    Yellow,
    Orange,
    Red,
    Blue,
    Purple,
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self::Plain(text.into())
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

/// Every text that a test names exists, in both languages.
#[cfg(test)]
pub(crate) fn assert_translated<'a>(keys: impl IntoIterator<Item = &'a str>) {
    for key in keys {
        for language in Language::ALL {
            assert_ne!(TEXTS.translate(language, key, &[]), key, "{} has no {key}", language.code());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_list::when_local;

    #[test]
    fn a_text_follows_the_language() {
        let text = Text::with("checkpointGraph.minutesAgo", &[("count", &16)]);
        assert_eq!(text.show(Language::English), "16 minutes ago");
        assert!(text.show(Language::Chinese).contains("16"));
        assert_eq!(Text::from("disk full".to_string()).show(Language::Chinese), "disk full");
        assert_eq!(Text::line([Text::of("orgState_", "ready"), Text::of("orgState_", "lost")]).show(Language::Chinese), "就绪 · lost");
        let noon = when_local("2026-01-05T12:00:00");
        let show = |text: Text| Language::ALL.map(|language| text.show(language));
        assert_eq!(show(Text::Day(noon)), ["Jan 5, 2026", "2026年1月5日"]);
        assert_eq!(show(Text::Weekday(noon)), ["Monday, Jan 5", "1月5日星期一"]);
    }
}
