// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;

#[test]
fn a_goal_is_an_order_or_a_question() {
    for (message, intent) in [
        ("fix the login", Some("fix the login")),
        ("Is it slow? I think so", Some("Is it slow?")),
        ("\n  \nplease add a test\nand more", Some("please add a test")),
        ("the login is broken", None),
        ("", None),
    ] {
        assert_eq!(intent_of(message), intent, "{message}");
    }
    assert_eq!(js::len(intent_of(&format!("fix {}", "字".repeat(300))).unwrap()), 200);
}

#[test]
fn the_title_of_the_plan_comes_first() {
    assert_eq!(of_turn("how do I style the button?", "Ship login").as_deref(), Some("Ship login"));
    assert_eq!(of_turn("first line ask\nsecond line details", "").as_deref(), Some("first line ask"));
    assert_eq!(of_turn("   ", ""), None);
    assert_eq!(of_turn(&"x".repeat(501), "").unwrap(), format!("{}...", "x".repeat(500)));
}

/// REL-07: what memory finds is a hint and never what the user wants.
#[test]
fn only_the_user_sets_the_goal() {
    let mut goal = Goal::default();
    goal.plan("how do I style the button?", "", false);
    goal.note_knowledge("Decision: use postgres");
    goal.note_weight("URGENT CRITICAL: fix authentication now!!!", &Weight { salience: 0.95, ..Weight::default() });
    assert_eq!((goal.get(), goal.knowledge()), (Some("how do I style the button?"), Some("Decision: use postgres")));
    assert_eq!(goal.salience, Some(("URGENT CRITICAL: fix authentication now!!!".into(), 0.95)));

    goal.plan("continue", "", false);
    assert_eq!(goal.get(), Some("how do I style the button?"), "a follow-up keeps it");
    goal.plan("the badges", "", true);
    assert_eq!(goal.get(), None, "a new task has none until the message names one");
    goal.plan("the badges", " Ship login ", true);
    assert_eq!((goal.or(""), goal.or(" given ")), ("Ship login".into(), "given".into()));
}

#[test]
fn a_second_search_uses_the_titles_that_were_found() {
    let mut goal = Goal::default();
    assert!(goal.plan_second_search(["", "  "].into_iter()).is_empty());
    assert_eq!(goal.plan_second_search(["OAuth is on", "JWT refresh"].into_iter()), ["OAuth", "JWT", "refresh"]);
}
