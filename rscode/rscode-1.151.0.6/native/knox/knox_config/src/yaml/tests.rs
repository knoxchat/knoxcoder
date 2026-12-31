// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use serde_json::json;

/// What this version makes of a case of `yaml.jsonl`, in the shape TypeScript wrote it.
fn result(case: &Value) -> Value {
    if let Some(value) = case.get("value") {
        return json!({ "value": value, "wide": stringify_with(value, &Options { line_width: 0 }), "text": stringify(value) });
    }
    let source = case["source"].as_str().unwrap();
    let document = Document::parse(source);
    let (parsed, error) = match parse(source) {
        Ok(value) => (json!(js::stringify(&value).unwrap()), Value::Null),
        Err(error) => (Value::Null, json!(error.to_string())),
    };
    let messages = |errors: &[Error]| errors.iter().map(|error| error.message.clone()).collect::<Vec<_>>();
    json!({
        "source": source,
        "parsed": parsed,
        "error": error,
        "errors": messages(&document.errors),
        "warnings": messages(&document.warnings),
        "text": document.to_text(&Options::default()).ok(),
        "wide": document.to_text(&Options { line_width: 0 }).ok(),
    })
}

/// `tests/fixtures/yaml.jsonl` holds YAML texts and values with what the npm package makes of them.
#[test]
fn the_npm_package_reads_and_writes_the_same() {
    let path = std::env::var("KNOX_YAML_CASES").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/yaml.jsonl").into());
    let cases = std::fs::read_to_string(path).unwrap();
    let mut different = Vec::new();
    for line in cases.lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let result = result(&case);
        for (key, expected) in case.as_object().unwrap() {
            if result[key] != *expected {
                different.push(format!("{key}: expected {expected}\n          got {}\n  in {line}", result[key]));
                break;
            }
        }
    }
    assert!(different.is_empty(), "{} differences:\n{}", different.len(), different[..different.len().min(12)].join("\n"));
}

#[test]
fn an_edit_keeps_comments_and_styles() {
    let source =
        "# My team\nname: 'Team'  # shown in the list\n\nmembers:\n  # the first\n  - {name: A, model: x}\n  - name: B\n    model: \"y\"\nlimits: 0x10\n";
    let mut document = Document::parse(source);
    let contents = document.contents.as_mut().unwrap();
    assert_eq!(contents.get("name").and_then(Node::as_str), Some("Team"));
    contents.set("name", Node::from(&json!("New: name")));
    contents.set("added", Node::from(&json!({ "on": [1, true] })));
    contents.remove("limits");
    let members = contents.get_mut("members").unwrap().items_mut().unwrap();
    members[1].set("model", Node::from(&json!("z")));
    let text = document.to_text(&Options::default()).unwrap();
    let expected = "# My team\nname: 'New: name' # shown in the list\n\nmembers:\n  # the first\n  - { name: A, model: x }\n  - name: B\n    model: \"z\"\nadded:\n  on:\n    - 1\n    - true\n";
    assert_eq!(text, expected);
}

#[test]
fn hostile_texts_do_no_harm() {
    // Aliases of aliases grow without end.
    let bomb = (1..12).fold("a0: &a0 [x, x, x, x]\n".to_string(), |text, i| format!("{text}a{i}: &a{i} [*a{0}, *a{0}, *a{0}, *a{0}]\n", i - 1));
    assert_eq!(parse(&bomb).unwrap_err().to_string(), "Excessive alias count indicates a resource exhaustion attack");
    for open in ["[", "{a: ", "- ", "? ", "a:\n "] {
        let _ = Document::parse(&open.repeat(100_000));
    }
    let long: String = (0..3_000).map(|i| format!("key{i}: [a, \"b c\", {{x: 1}}] # note\n")).collect();
    let started = std::time::Instant::now();
    let document = Document::parse(&long);
    assert!(document.errors.is_empty());
    assert_eq!(document.to_text(&Options::default()).unwrap().lines().count(), 3_000);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}
