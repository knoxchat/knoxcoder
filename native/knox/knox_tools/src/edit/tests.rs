// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use serde_json::json;

/// What `collectEditsDetailed` and `applyCollectedEdits` of 2.x made of these calls.
#[test]
fn edits_apply_as_in_2x() {
    let cases: Vec<(String, String, Args, Value)> = serde_json::from_str(include_str!("../../fixtures/edits.json")).unwrap();
    assert!(cases.len() >= 400);
    for (path, content, args, expected) in cases {
        let actual = match collect(&args).and_then(|(edits, note)| Ok((note, apply(&path, &content, &edits)?))) {
            Ok((note, edited)) => {
                json!({"next": edited.text, "replaced": edited.replaced, "notes": [note, edited.note], "diff": compact_diff(&content, &edited.text)})
            }
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(actual, expected, "{path}: {}", Value::Object(args));
    }
}

#[test]
fn a_file_that_changed_since_it_was_read() {
    let seen = SeenFiles::default();
    assert!(!seen.is_stale("file:///a", "x"));
    seen.note("file:///a", "x");
    assert!(!seen.is_stale("file:///a", "x") && seen.is_stale("file:///a", "y"));
    for index in 0..SeenFiles::MAX {
        seen.note(&format!("file:///{index}"), "x");
    }
    assert!(!seen.is_stale("file:///a", "y"), "the oldest is forgotten");
}
