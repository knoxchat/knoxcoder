// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::matching::line_key;
use super::*;
use indexmap::IndexSet;
use serde_json::json;

fn result_of(path: &str, content: &str, args: &Args) -> Result<(String, Edited)> {
    collect(args).and_then(|(edits, note)| Ok((note, apply(path, content, &edits)?)))
}

/// What `collectEditsDetailed` and `applyCollectedEdits` of 2.x made of these calls. What 2.x could do gives the same file. What it refused is
/// refused for the same reason, or the edit is one of those that are found since.
#[test]
fn edits_apply_as_in_2x() {
    let cases: Vec<(String, String, Args, Value)> = serde_json::from_str(include_str!("../../fixtures/edits.json")).unwrap();
    assert!(cases.len() >= 400);
    let mut better = Vec::new();
    for (path, content, args, expected) in cases {
        let call = format!("{path}: {}\n{content}", Value::Object(args.clone()));
        match (result_of(&path, &content, &args), expected["error"].as_str()) {
            (Ok((note, edited)), None) => {
                let actual = json!({"next": edited.text, "replaced": edited.replaced, "notes": [note, edited.note]});
                // 2.x said the same thing for each edit.
                let notes: Vec<String> = serde_json::from_value(expected["notes"].clone()).unwrap();
                let notes: Vec<String> = notes.iter().map(|note| note.lines().collect::<IndexSet<_>>().into_iter().collect::<Vec<_>>().join("\n")).collect();
                let expected = json!({"next": expected["next"], "replaced": expected["replaced"], "notes": notes});
                // It put the space at the ends of both texts into the file a second time when it ignored wrapping.
                let is_wrapped = actual["notes"][1].as_str().is_some_and(|note| note.contains("ignoring line wrapping"));
                let code = |result: &Value| {
                    if is_wrapped { json!([line_key(result["next"].as_str().unwrap()), result["replaced"], result["notes"]]) } else { result.clone() }
                };
                assert_eq!(code(&actual), code(&expected), "{call}");
                assert!(edited.failed.is_empty(), "{call}");
            }
            (Ok((_, edited)), Some(error)) => better.push(format!("{call}\n=> {error}\n=> {edited:?}\n")),
            (Err(error), Some(expected)) => {
                let reason = expected.split_once("(no changes written): ").map_or(expected, |(_, reason)| reason);
                let reason = reason.split_once(". ").map_or(reason, |(reason, _)| reason);
                // Two other words for an empty one of several edits.
                let reason =
                    if reason.contains("oldText must not be empty") && !error.to_string().contains(reason) { "old_string cannot be empty" } else { reason };
                assert!(error.to_string().contains(reason), "{call}\n{error}\n{expected}");
            }
            (Err(error), None) => panic!("{call}\n{error}"),
        }
    }
    assert_eq!(better.len(), 98, "{}", better.join("\n"));
}

const SCRIPT: &str = r#"const input = document.querySelector(".password");
const toggleBtn = document.querySelector(".toggle");

toggleBtn.addEventListener("click", () => {
  const isHidden = input.type === "password";
  input.type = isHidden ? "text" : "password";
  toggleBtn.setAttribute("aria-label", isHidden ? "Hide password" : "Show password");
});

function first() {
  return x;
}

function second() {
  return x;
}
"#;

fn edit(old: &str, new: &str) -> Edit {
    Edit { old: old.into(), new: new.into(), all: false }
}

fn applied(content: &str, old: &str, new: &str) -> String {
    let edited = apply("script.js", content, &[edit(old, new)]).unwrap();
    assert!(edited.failed.is_empty() && edited.replaced == 1, "{edited:?}");
    edited.text
}

/// The model wrote the call as a formatter would, while the file has it on one line.
#[test]
fn code_is_found_however_it_is_wrapped() {
    let old = "  toggleBtn.setAttribute(\n    \"aria-label\",\n    isHidden ? \"Hide password\" : \"Show password\",\n  );";
    let line = r#"  toggleBtn.setAttribute("aria-label", isHidden ? "Hide password" : "Show password");"#;
    assert_eq!(applied(SCRIPT, old, "  label(isHidden);\n  done();"), SCRIPT.replace(line, "  label(isHidden);\n  done();"));
}

/// Lines that do not change may be wrong, those that change may not.
#[test]
fn lines_around_a_change_may_be_out_of_date() {
    let old = "toggleBtn.addEventListener(\"click\", function () {\n  const isHidden = input.type === \"password\";\n  input.type = isHidden ? \"text\" : \"password\";";
    let new = old.replace("\"text\" : \"password\"", "\"text\" : \"secret\"");
    assert_eq!(applied(SCRIPT, old, &new), SCRIPT.replace("\"text\" : \"password\"", "\"text\" : \"secret\""));
    let error = |old: &str, new: &str| apply("script.js", SCRIPT, &[edit(old, new)]).unwrap_err().to_string();
    let wrong = error(
        "  const isHidden = input.type === \"password\";\n  input.type = isHidden ? \"a\" : \"b\";",
        "  const isHidden = input.type === \"password\";\n  input.type = \"c\";",
    );
    assert!(wrong.starts_with("old_string was not found in \"script.js\". The closest text in the file now is:\n"), "{wrong}");
    assert!(wrong.contains("\n   6 |   input.type = isHidden ? \"text\" : \"password\";\n"), "{wrong}");
    // Not the one of `first` or `second`.
    assert!(error("function third() {\n  return x;\n}", "function third() {\n  return y;\n}").starts_with("old_string was not found"));
    assert!(error("  return x;", "  return y;").ends_with("It is at lines 11, 15."));
}

#[test]
fn edits_may_share_a_line_or_be_sent_again() {
    let edits = [
        edit(
            "  const isHidden = input.type === \"password\";\n  input.type = isHidden",
            "  const isHidden = input.type === \"password\";\n  input.kind = isHidden",
        ),
        edit(
            "toggleBtn.addEventListener(\"click\", () => {\n  const isHidden = input.type === \"password\";",
            "toggleBtn.onclick = (() => {\n  const isHidden = input.type === \"password\";",
        ),
    ];
    let edited = apply("script.js", SCRIPT, &edits).unwrap();
    assert_eq!(edited.text, SCRIPT.replace("input.type = is", "input.kind = is").replace("toggleBtn.addEventListener(\"click\", ", "toggleBtn.onclick = ("));
    assert!(edited.failed.is_empty());

    let again = apply("script.js", &edited.text, &edits).unwrap();
    assert_eq!((again.text, again.replaced, again.failed), (edited.text, 0, vec![]));
    assert!(again.note.starts_with("Edit 1 changed nothing: old_string is not in the file, but new_string is, at line 5.\nEdit 2 "), "{}", again.note);
}

#[test]
fn a_text_may_be_escaped_once_too_often() {
    assert_eq!(applied(SCRIPT, r#"function first() {\n  return x;"#, r#"function first() {\n  return \"y\";"#), SCRIPT.replacen("return x", "return \"y\"", 1));
    assert_eq!(applied("if (a && b < c) {}\n", "if (a &amp;&amp; b &lt; c)", "if (b &lt; c)"), "if (b < c) {}\n");
    // In the file it is what it says.
    assert_eq!(applied("print(\"a\\n\")\n", "\"a\\n\"", "\"b\\n\""), "print(\"b\\n\")\n");
}

#[test]
fn a_diff_has_only_the_lines_that_changed() {
    let before: Vec<String> = (1..=60).map(|line| format!("line {line}")).collect();
    let mut after = before.clone();
    after[1] = "two".into();
    after.insert(40, "new".into());
    after.remove(50);
    let diff = compact_diff(&before.join("\r\n"), &after.join("\r\n"));
    assert_eq!(diff, "@@ line 2: -1 +1 @@\n-line 2\n+two\n@@ line 41: -0 +1 @@\n+new\n@@ line 51: -1 +0 @@\n-line 50");
    let all = compact_diff(&before.join("\n"), "x");
    assert!(all.lines().count() <= 41 && all.ends_with("... (22 more diff lines)"), "{all}");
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
