// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A text for the user that is not in a language yet: what a page shows follows the language at once.

use knox_util::i18n::Language;
use std::fmt::Display;

use crate::TEXTS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Text {
    /// A key of [`TEXTS`] with its values.
    Key(&'static str, Vec<(&'static str, String)>),
    /// A name, or the message of an error, as it came.
    Plain(String),
}

impl Text {
    pub const fn key(key: &'static str) -> Self {
        Self::Key(key, Vec::new())
    }

    pub fn with(key: &'static str, args: &[(&'static str, &dyn Display)]) -> Self {
        Self::Key(key, args.iter().map(|(name, value)| (*name, value.to_string())).collect())
    }

    pub fn show(&self, language: Language) -> String {
        match self {
            Self::Key(key, args) => {
                let args: Vec<(&str, &dyn Display)> = args.iter().map(|(name, value)| (*name, value as &dyn Display)).collect();
                TEXTS.translate(language, key, &args)
            }
            Self::Plain(text) => text.clone(),
        }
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

    #[test]
    fn a_text_follows_the_language() {
        let text = Text::with("checkpointGraph.minutesAgo", &[("count", &16)]);
        assert_eq!(text.show(Language::English), "16 minutes ago");
        assert!(text.show(Language::Chinese).contains("16"));
        assert_eq!(Text::from("disk full".to_string()).show(Language::Chinese), "disk full");
    }
}
