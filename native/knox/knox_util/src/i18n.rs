// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Translations, English and Chinese (`core/i18n/index.ts`). Each area has a [`Dictionary`]; the language is one for the
//! process, as the user sets it once.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Language {
    #[default]
    English,
    Chinese,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Chinese];

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Chinese => "zh",
        }
    }
    pub fn display_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Chinese => "中文",
        }
    }
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.code() == code)
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn language() -> Language {
    if CURRENT.load(Ordering::Relaxed) == 1 { Language::Chinese } else { Language::English }
}

pub fn set_language(language: Language) {
    CURRENT.store(u8::from(language == Language::Chinese), Ordering::Relaxed);
}

pub type Args<'a> = &'a [(&'a str, &'a dyn Display)];

pub struct Dictionary {
    en: HashMap<String, String>,
    zh: HashMap<String, String>,
}

impl Dictionary {
    /// Merges flat JSON objects of `key: text`; a later file wins.
    pub fn new(en: &[&str], zh: &[&str]) -> Self {
        let read = |files: &[&str]| files.iter().filter_map(|json| serde_json::from_str::<HashMap<String, String>>(json).ok()).flatten().collect();
        Self { en: read(en), zh: read(zh) }
    }

    fn text(&self, language: Language, key: &str) -> Option<&str> {
        let chinese = if language == Language::Chinese { self.zh.get(key) } else { None };
        chinese.or_else(|| self.en.get(key)).map(String::as_str)
    }

    /// The text of `key` in `language`, English when it is missing there, the key when it is missing everywhere.
    pub fn translate(&self, language: Language, key: &str, args: Args) -> String {
        interpolate(self.text(language, key).unwrap_or(key), args)
    }

    /// The dictionary's own copy of `key`, which lives as long as it does. `None` when it has no such text.
    pub fn key(&self, key: &str) -> Option<&str> {
        self.en.get_key_value(key).map(|(key, _)| key.as_str())
    }

    pub fn t(&self, key: &str) -> String {
        self.translate(language(), key, &[])
    }

    pub fn t_with(&self, key: &str, args: Args) -> String {
        self.translate(language(), key, args)
    }

    /// Keys one language has and the other has not.
    pub fn untranslated(&self) -> Vec<&str> {
        let only_english = self.en.keys().filter(|key| !self.zh.contains_key(*key));
        let only_chinese = self.zh.keys().filter(|key| !self.en.contains_key(*key));
        let mut keys: Vec<&str> = only_english.chain(only_chinese).map(String::as_str).collect();
        keys.sort_unstable();
        keys
    }
}

/// Puts values in `{{name}}`. A placeholder without a value stays, because tool texts are filled in later
/// (`{{{ filepath }}}`), and a value is not searched for placeholders.
pub fn interpolate(text: &str, args: Args) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(length) = rest[open + 2..].find("}}") else { break };
        let close = open + 2 + length;
        match args.iter().find(|(name, _)| *name == rest[open + 2..close].trim()) {
            Some((_, value)) => {
                out.push_str(&rest[..open]);
                out.push_str(&value.to_string());
            }
            None => out.push_str(&rest[..close + 2]),
        }
        rest = &rest[close + 2..];
    }
    out.push_str(rest);
    out
}

macro_rules! locale {
    ($lang:literal) => {
        &[
            include_str!(concat!("../locales/core/", $lang, "/core.json")),
            include_str!(concat!("../locales/core/", $lang, "/commands.json")),
            include_str!(concat!("../locales/core/", $lang, "/tools.json")),
            include_str!(concat!("../locales/core/", $lang, "/config.json")),
            include_str!(concat!("../locales/core/", $lang, "/errors.json")),
            include_str!(concat!("../locales/core/", $lang, "/providers.json")),
            include_str!(concat!("../locales/core/", $lang, "/implementations.json")),
        ]
    };
}

/// The texts of `core/`.
pub static CORE: LazyLock<Dictionary> = LazyLock::new(|| Dictionary::new(locale!("en"), locale!("zh")));

pub fn t(key: &str) -> String {
    CORE.t(key)
}

pub fn t_with(key: &str, args: Args) -> String {
    CORE.t_with(key, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_have_every_key_and_placeholder() {
        assert_eq!(CORE.untranslated(), Vec::<&str>::new());
        assert!(CORE.en.len() > 380, "{}", CORE.en.len());
        let placeholders = |text: &str| {
            let mut found: Vec<String> = text.split("{{").skip(1).filter_map(|part| Some(part.split_once("}}")?.0.trim().to_string())).collect();
            found.sort();
            found
        };
        for (key, english) in &CORE.en {
            assert_eq!(placeholders(english), placeholders(&CORE.zh[key]), "{key}");
        }
    }

    #[test]
    fn values_replace_placeholders() {
        assert_eq!(CORE.translate(Language::English, "toolNotFound", &[("name", &"x")]), "Tool x not found");
        assert_ne!(CORE.translate(Language::Chinese, "toolNotFound", &[("name", &"x")]), "Tool x not found");
        assert_eq!(CORE.translate(Language::Chinese, "no such key", &[]), "no such key");
        assert_eq!(interpolate("read {{{ filepath }}} in {{ dir }}", &[("dir", &"{{dir}}")]), "read {{{ filepath }}} in {{dir}}");
        assert_eq!(interpolate("a {{ open", &[]), "a {{ open");
    }
}
