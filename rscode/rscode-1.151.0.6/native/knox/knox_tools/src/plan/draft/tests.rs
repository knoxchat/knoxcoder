// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    /// The answer of the model, and the title and steps in it.
    drafts: Vec<(String, Option<Value>)>,
}

#[test]
fn drafts_are_read_as_before() {
    let fixture: Fixture = serde_json::from_str(include_str!("../../../fixtures/plans.json")).unwrap();
    for (answer, expected) in fixture.drafts {
        let draft = parse(&answer).map(|draft| {
            let mut json = serde_json::json!({"steps": draft.steps});
            if let Some(title) = draft.title {
                json["title"] = title.into();
            }
            json
        });
        assert_eq!(draft, expected, "{answer}");
    }
}

#[test]
fn steps_that_wait_for_the_user_are_left_out() {
    let parsed = parse("```json\n{\"title\":\"Snake\",\"steps\":[\"Scaffold\",\"Ask the user which Rust version\",\"Verify\"]}\n```").unwrap();
    assert_eq!((parsed.title.as_deref(), parsed.steps), (Some("Snake"), vec!["Scaffold".to_string(), "Verify".into()]));
    for (step, waits) in [("Say \"go\"", true), ("let the user pick", true), ("Task the user model", false), ("Prompt THE user", true)] {
        assert_eq!(waits_for_user(step), waits, "{step}");
    }
}
