// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{ScriptedLlm, fixture, grammars, signed, signed_stream};
use knox_llm::messages::content::text_of;
use knox_types::{CancellationToken, ChatMessage};
use serde::Deserialize;
use std::sync::Arc;

/// What 2.x makes of the same input.
#[derive(Deserialize)]
struct Fixture {
    lazy: Vec<LazyCase>,
    unified: Vec<UnifiedCase>,
    instant: Vec<InstantCase>,
}

#[derive(Deserialize)]
struct LazyCase {
    old: String,
    answer: String,
    fast: Vec<String>,
    requests: Vec<Vec<ChatMessage>>,
    diff: Vec<String>,
}

#[derive(Deserialize)]
struct UnifiedCase {
    source: String,
    diff: String,
    is_diff: bool,
    result: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct InstantCase {
    uri: String,
    old: String,
    code: String,
    result: Option<Vec<String>>,
}

#[tokio::test]
async fn fills_in_unchanged_code_like_2x() {
    for case in fixture::<Fixture>("edit.json").lazy {
        let llm = ScriptedLlm::new([case.answer]).with_model("claude-3-5-sonnet");
        let fast = Arc::new(ScriptedLlm::new(case.fast));
        let diff = stream_lazy_apply(&case.old, "file:///w/a.js", "new();\n  code();", &llm, fast.clone(), CancellationToken::new()).await.unwrap();
        assert_eq!(signed_stream(diff).await.unwrap(), case.diff);
        let requests: Vec<_> = llm.requests().into_iter().chain(fast.requests()).map(|request| request.messages).collect();
        assert_eq!(requests, case.requests.into_iter().map(without_indentation).collect::<Vec<_>>());
    }
}

/// 2.x meant to take the indentation of its source code out of the prompt, but the list of rules kept it from that.
fn without_indentation(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let strip = |message| match message {
        ChatMessage::User { content } if text_of(&content).starts_with("    ORIGINAL CODE") => {
            ChatMessage::user(text_of(&content).split('\n').map(|line| line.strip_prefix("    ").unwrap_or(line)).collect::<Vec<_>>().join("\n"))
        }
        message => message,
    };
    messages.into_iter().map(strip).collect()
}

#[tokio::test]
async fn asks_only_models_that_know_the_format() {
    let llm = ScriptedLlm::new(["a"]).with_model("gpt-4o");
    let applied = stream_lazy_apply("a", "a.js", "b", &llm, Arc::new(ScriptedLlm::new(["b"])), CancellationToken::new()).await;
    assert!(applied.err().unwrap().to_string().contains("gpt-4o"));
    assert_eq!(llm.requests(), []);
}

#[test]
fn applies_unified_diffs_like_2x() {
    for case in fixture::<Fixture>("edit.json").unified {
        assert_eq!(unified_diff::is_unified_diff(&case.diff), case.is_diff, "{}", case.diff);
        assert_eq!(unified_diff::apply(&case.source, &case.diff).ok().map(|diff| signed(&diff)), case.result, "{}\n---\n{}", case.source, case.diff);
    }
}

#[test]
fn applies_with_syntax_trees_like_2x() {
    let Some(grammars) = grammars() else { return };
    let mut wrong = 0;
    for (at, case) in fixture::<Fixture>("edit.json").instant.into_iter().enumerate() {
        let diff = deterministic::apply(&grammars, &case.old, &case.code, &case.uri).map(|diff| signed(&diff));
        if diff != case.result {
            wrong += 1;
            eprintln!("=== case {at} {}\n{}\n--- expected\n{}\n--- found\n{}", case.uri, case.code, show(&case.result), show(&diff));
        }
    }
    assert_eq!(wrong, 0);
}

#[track_caller]
fn check(uri: &str, old: &str, code: &str, expected: &[&str]) {
    let Some(grammars) = grammars() else { return };
    assert_eq!(signed(&apply_instantly(&grammars, old, code, uri).unwrap()), expected);
}

#[test]
fn replaces_the_function_with_the_same_name() {
    // They look alike, and 2.x put `b` in the place of `a`.
    let old = "function a() {\n  return 1;\n}\nfunction b() {\n  return 2;\n}\nfoo(a, b);\nbar();\n";
    let expected = [" function a() {", "   return 1;", " }", " function b() {", "-  return 2;", "+  return 3;", " }", " foo(a, b);", " bar();"];
    check("file:///a.js", old, "// ... existing code ...\nfunction b() {\n  return 3;\n}\n// ... existing code ...\n", &expected);
}

#[test]
fn counts_the_empty_lines_at_the_start_of_a_file() {
    // 2.x cut the file at the wrong place, by as much as the file is indented by.
    let old = "\n\nclass A {\n  a() {\n    return 1;\n  }\n\n  b() {\n    x();\n    return 2;\n  }\n}\n";
    let code = "  b() {\n    x();\n    return 3;\n  }";
    let expected =
        [" ", " ", " class A {", "   a() {", "     return 1;", "   }", " ", "   b() {", "     x();", "-    return 2;", "+    return 3;", "   }", " }"];
    check("file:///a.js", old, code, &expected);
}

#[test]
fn applies_a_unified_diff_to_any_file() {
    check("file:///a.txt", "a\nb", "@@ -1,2 +1,2 @@\n a\n-b\n+c\n", &[" a", "-b", "+c"]);
    // Also of a language, when it is no code of it.
    check("file:///a.js", "a();\nb();", "@@ -1,2 +1,2 @@\n a();\n-b();\n+c();\n", &[" a();", "-b();", "+c();"]);
}

fn show(diff: &Option<Vec<String>>) -> String {
    diff.as_ref().map_or("nothing".into(), |diff| diff.join("\n"))
}
