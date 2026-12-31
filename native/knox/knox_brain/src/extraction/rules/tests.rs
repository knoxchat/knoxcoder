// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::fixture;
use SemanticCategory::{Decision, Preference, ProjectContext};
use serde_json::{Value, json};

fn has(text: &str, role: &str, category: SemanticCategory) -> bool {
    extract(text, role).iter().any(|memory| memory.category == category)
}

#[test]
fn a_decision_names_something() {
    let found = extract("We decided to use SQLite for the brain", "user");
    assert_eq!((found[0].category, found[0].importance), (Decision, Some(IMPORTANCE)));
    assert!(found[0].content.contains("SQLite"));
    assert!(extract("We should do it now please.", "user").is_empty());
    assert!(has("We should use SQLite for the local brain store.", "user", Decision));
    assert!(has("We're going to use SQLite for the brain store.", "user", Decision));
}

#[test]
fn what_the_assistant_is_about_to_do_is_nothing() {
    for text in ["I'll update the file", "I'll update the file with the latest changes from the branch now.", "Let me look at this next."] {
        assert!(extract(text, "assistant").is_empty(), "{text}");
    }
}

#[test]
fn a_project_sentence_needs_a_claim() {
    assert!(!has("This project is interesting to work on today.", "user", ProjectContext));
    assert!(has("This project uses SQLite for the brain storage layer.", "user", ProjectContext));
}

#[test]
fn a_preference_may_be_short() {
    assert!(has("always use bun", "user", Preference));
    assert!(has("Use bun for package installs.", "user", Preference));
    assert!(!has("Use the debugger for this breakpoint.", "user", Preference));
    assert_eq!(extract("Remember that the brain sqlite file lives under ~/.knoxcoder/memory.", "user")[0].importance, Some(REMEMBER_IMPORTANCE));
}

#[test]
fn a_turn_without_anything_that_lasts_is_empty() {
    const DOES: &str = "I'll update the file with the latest changes from the branch now.";
    for (user, assistant, tools, empty) in [
        ("always use bun", "", "", false),
        ("Remember bun is the package manager.", "", "", false),
        ("ok", DOES, "", true),
        ("thanks", "", "", true),
        ("", "", "", true),
        ("ok", "", "The problem was the lock file: it was written twice by two processes, and one of them lost.", false),
    ] {
        assert_eq!(is_empty_turn(user, assistant, tools, 80.0), empty, "{user} / {assistant}");
    }
}

/// Every text that 2.x was asked about gives the same memories.
#[test]
fn it_finds_what_2x_finds() {
    let cases: Vec<Value> = fixture("turn/rules.json");
    assert!(cases.len() > 60, "{}", cases.len());
    for case in cases {
        let (text, role) = (case["text"].as_str().unwrap(), case["role"].as_str().unwrap());
        let found: Vec<Value> = extract(text, role)
            .iter()
            .map(|new| json!({ "category": new.category, "title": new.title, "content": new.content, "importance": new.importance, "keywords": new.keywords }))
            .collect();
        assert_eq!(json!(found), case["found"], "{role}: {text}");
        assert_eq!(is_only_filler(text), case["filler"], "{text}");
        let labels = split_labels(text).map(|(user, assistant)| json!([user, assistant]));
        assert_eq!(json!(labels), case["labels"], "{text}");
        assert_eq!(is_empty_turn(text, "", "", 80.0), case["empty"], "{text}");
    }
}
