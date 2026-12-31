// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Descriptions in Chinese. The language is one for the process, so this is a program of its own.

use knox_agent::{commands, context::providers};
use knox_config::config::file::ContextEntry;
use knox_util::i18n::{Language, set_language};
use serde_json::{Value, json};
use std::collections::HashMap;

#[test]
fn descriptions_are_those_of_2_x() {
    let mut expected: Value = serde_json::from_str(include_str!("../fixtures/context_descriptions_zh.json")).unwrap();
    // What an integration needs to be in the list.
    let mut params = HashMap::from([
        ("google", json!({ "serperApiKey": "k" })),
        ("discord", json!({ "discordKey": "k" })),
        ("postgres", json!({ "host": "h", "database": "d" })),
        ("database", json!({ "connections": [{ "name": "c" }] })),
        ("issue", json!({ "githubToken": "k" })),
        ("http", json!({ "url": "http://localhost" })),
    ]);
    let titles = expected["providers"].as_array().unwrap().iter().map(|provider| provider["title"].as_str().unwrap());
    let entries: Vec<ContextEntry> = titles.map(|title| ContextEntry { provider: title.into(), params: params.remove(title) }).collect();
    let mut errors = Vec::new();
    let providers = providers::of_config(&entries, &mut errors);
    assert!(errors.is_empty(), "{errors:?}");

    set_language(Language::Chinese);
    assert_eq!(serde_json::to_value(providers::descriptions(&providers)).unwrap(), expected["providers"].take());
    assert_eq!(serde_json::to_value(commands::descriptions()).unwrap(), expected["commands"].take());
}
