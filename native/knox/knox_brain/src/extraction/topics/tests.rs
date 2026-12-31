// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{TestBrain, session};

const AUTH: [&str; 2] = ["How should we implement JWT refresh tokens with OAuth?", "Store the OAuth refresh tokens encrypted"];

#[test]
fn a_message_that_shares_no_word_with_the_topic_starts_a_new_one() {
    let brain = TestBrain::new();
    let db = brain.db();
    session(&db, "s");
    topics::add_topic(&db, &NewTopic { session_id: "s", topic: "Authentication", keywords: "auth, jwt, oauth, refresh", start: 0, end: 2, confidence: 0.9 })
        .unwrap();
    let mut recent = Recent::default();
    assert_eq!(recent.note(&db, "s", AUTH[0], 3).unwrap(), None);
    let shift = recent.note(&db, "s", "now update the README badges for the documentation site", 4).unwrap().unwrap();
    assert_eq!((shift.topic.as_str(), shift.confidence), ("Update / Readme / Badges / Documentation", 1.0));
    assert_eq!(topics::latest_topic(&db, "s").unwrap().unwrap().topic, shift.topic);
    assert_eq!(recent.0.len(), 1);
}

#[test]
fn the_halves_of_the_last_messages_are_compared() {
    let brain = TestBrain::new();
    let db = brain.db();
    session(&db, "s");
    let mut recent = Recent::default();
    for (index, message) in [AUTH[0], AUTH[1], "Update the README badges"].into_iter().enumerate() {
        assert_eq!(recent.note(&db, "s", message, index as i64).unwrap(), None);
    }
    let ended = recent.note(&db, "s", "The README badges need a new colour", 3).unwrap().unwrap();
    assert!(ended.keywords.contains("oauth"), "{ended:?}");
    let found = topics::topics(&db, "s").unwrap();
    assert_eq!(found.iter().map(|topic| (topic.message_range_start, topic.message_range_end)).collect::<Vec<_>>(), [(0, 1), (2, 3)]);
    assert!(found[1].keywords.contains("badges"));
}

#[test]
fn closing_keeps_the_last_topic_unless_it_is_a_word_or_two() {
    let brain = TestBrain::new();
    let db = brain.db();
    session(&db, "s");
    let mut recent = Recent::default();
    for (index, message) in AUTH.into_iter().enumerate() {
        recent.note(&db, "s", message, index as i64).unwrap();
    }
    assert_eq!(recent.clone().close(&db, "s", 9).unwrap(), None);
    recent.note(&db, "s", "Rotate the OAuth refresh tokens", 2).unwrap();
    assert_eq!(recent.close(&db, "s", 9).unwrap().unwrap().confidence, CLOSING_CONFIDENCE);
    assert_eq!(topics::topics(&db, "s").unwrap()[0].message_range_end, 9);
}
