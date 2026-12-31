// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Jev is asked. The texts are in `data/jev_questions.json`: that is the file to review when a judgment goes wrong. The
//! limits an answer has to reach stand next to the code that uses them.

use serde_json::{Map, Value};
use std::sync::LazyLock;

pub(super) type Questions = Map<String, Value>;

static TEXTS: LazyLock<Questions> = LazyLock::new(|| {
    #[expect(clippy::expect_used, reason = "the file is part of the program, and tests read it")]
    serde_json::from_str(include_str!("../../data/jev_questions.json")).expect("jev_questions.json is valid")
});

/// The question `name`, as it goes into a request.
pub(super) fn question(name: &str) -> Value {
    debug_assert!(TEXTS.contains_key(name), "{name}");
    TEXTS.get(name).cloned().unwrap_or_default()
}

pub(super) fn questions(names: &[&str]) -> Questions {
    names.iter().map(|name| (name.to_string(), question(name))).collect()
}

/// The question `name` with `placeholder` replaced in what it asks.
pub(super) fn question_about(name: &str, placeholder: &str, value: &str) -> Value {
    let mut question = question(name);
    if let Some(Value::String(text)) = question.pointer_mut("/instructions/question") {
        *text = text.replace(placeholder, value);
    }
    question
}

/// A question whose options come from the request.
pub(super) fn choice_among(name: &str, options: Map<String, Value>) -> Value {
    let mut question = question(name);
    question["criteria"] = options.into();
    question
}
