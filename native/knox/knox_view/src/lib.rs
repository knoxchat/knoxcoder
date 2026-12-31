// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The state and logic of Knox's UI, without drawing (`src/vs/workbench/contrib/knox/common` and `browser/gui/controller`
//! of KnoxCoder 2.x). `knox_gui` draws a [`Store`]'s state and calls the controller, which runs on Knox's runtime.
//!
//! The chat, History, Memory, the Checkpoint Graph, Settings and the Department each have their own controller and store.
//! What they share goes through [`ViewHost::stored`] and [`UiEvent`](knox_types::protocol::events::UiEvent).

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod activity;
pub mod agent_request;
pub mod checkpoints;
pub mod chrome;
pub mod code_block;
pub mod code_diff;
pub mod context_meter;
pub mod controller;
pub mod edit;
pub mod find;
pub mod host;
pub mod input;
pub mod json;
pub mod language;
pub mod links;
pub mod markdown;
pub mod memory;
pub mod models;
pub mod org;
pub mod panels;
pub mod persist;
pub mod queue;
pub mod recipe_card;
pub mod session_history;
pub mod session_list;
pub mod sessions;
pub mod settings;
pub mod state;
pub mod store;
pub mod stream_error;
pub mod stream_text;
pub mod task_plan;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod text;
pub mod tools;
pub mod transcript;

pub use host::{Scope, ViewHost};
pub use state::State;
pub use store::Store;

use knox_util::i18n::Dictionary;
use std::sync::LazyLock;

macro_rules! locale {
    ($lang:literal) => {
        &[
            include_str!(concat!("../locales/", $lang, "/common.json")),
            include_str!(concat!("../locales/", $lang, "/settings.json")),
            include_str!(concat!("../locales/", $lang, "/chat.json")),
            include_str!(concat!("../locales/", $lang, "/history.json")),
            include_str!(concat!("../locales/", $lang, "/errors.json")),
            include_str!(concat!("../locales/", $lang, "/models.json")),
            include_str!(concat!("../locales/", $lang, "/stats.json")),
            include_str!(concat!("../locales/", $lang, "/tools.json")),
            include_str!(concat!("../locales/", $lang, "/org.json")),
        ]
    };
}

/// The UI's texts. The user chooses their language in the title bar, apart from the editor's.
pub static TEXTS: LazyLock<Dictionary> = LazyLock::new(|| Dictionary::new(locale!("en"), locale!("zh")));

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use knox_util::i18n::Language;

    fn texts(files: &[&str]) -> BTreeMap<String, String> {
        files.iter().flat_map(|file| serde_json::from_str::<BTreeMap<String, String>>(file).unwrap()).collect()
    }

    #[test]
    fn every_text_has_both_languages() {
        assert_eq!(super::TEXTS.untranslated(), Vec::<&str>::new());
        assert_eq!(super::TEXTS.translate(Language::Chinese, "settings", &[]), "设置");
        let (english, chinese) = (texts(locale!("en")), texts(locale!("zh")));
        for (key, text) in &english {
            let translation = &chinese[key];
            assert!(!text.trim().is_empty() && !translation.trim().is_empty(), "{key} is empty");
            let values = |text: &str| re!(r"\{\{\s*(\w+)\s*\}\}").captures_iter(text).map(|found| found[1].to_string()).collect::<BTreeSet<_>>();
            assert_eq!(values(text), values(translation), "{key}");
        }
    }
}
