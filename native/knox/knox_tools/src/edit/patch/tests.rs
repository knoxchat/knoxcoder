// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use knox_config::patch::parse;
use serde::Deserialize;
use serde_json::{Value, json};

fn patched(content: &str, patch: &str, path: &str) -> Result<(String, Option<String>)> {
    let ops = parse(patch)?;
    let [PatchOp::Update { hunks, move_to, .. }] = &ops[..] else { bail!("one update expected") };
    Ok((apply_hunks(content, hunks, path)?, move_to.clone()))
}

/// What `applyHunksToContent` and `formatUnifiedDiffPreview` of 2.x made of these patches. What it refused is refused for the same reason, or
/// it is one of those whose place is found since.
#[test]
fn hunks_apply_as_in_2x() {
    let cases: Vec<(String, String, String, Value)> = serde_json::from_str(include_str!("../../../fixtures/patches.json")).unwrap();
    assert!(cases.len() >= 300);
    let mut better = Vec::new();
    for (path, content, patch, expected) in cases {
        let actual = match patched(&content, &patch, &path) {
            Ok((after, move_to)) => {
                let change = FileChange { path: &path, move_to: move_to.as_deref(), before: Some(&content), after: Some(&after) };
                json!({"after": after, "preview": preview(&[change])})
            }
            Err(error) => json!({"error": error.to_string()}),
        };
        if let Some(reason) = expected["error"].as_str().and_then(|error| error.split(". ").next()) {
            match actual["error"].as_str() {
                Some(error) => assert!(error.starts_with(reason), "{error}\n{expected}"),
                None => better.push(format!("{path}:\n{content}\n{patch}\n=>{}\n<=\n", actual["after"].as_str().unwrap_or_default())),
            }
            continue;
        }
        assert_eq!(actual, expected, "{path}:\n{content}\n{patch}");
    }
    assert_eq!(better.len(), 8, "{}", better.join("\n"));
}

#[test]
fn previews_look_as_in_2x() {
    #[derive(Deserialize)]
    struct Change {
        path: String,
        before: Option<String>,
        after: Option<String>,
    }
    let cases: Vec<(Vec<Change>, String)> = serde_json::from_str(include_str!("../../../fixtures/previews.json")).unwrap();
    for (changes, expected) in cases {
        let changes: Vec<FileChange> = changes
            .iter()
            .map(|change| FileChange { path: &change.path, move_to: None, before: change.before.as_deref(), after: change.after.as_deref() })
            .collect();
        assert_eq!(preview(&changes), expected);
    }
}

/// The tests of 2.x: file, hunk, and the file after it.
#[test]
fn drifted_hunks_still_apply() {
    let wrapped = "The helper is spliced at `msgsCopy.splice(-1, 0, ...)` (`countTokens.ts:440-452`), then moves it to the head (`:509`). The volatile plan/serial injects therefore sit inside the same system message that\n";
    for (content, hunk, expected) in [
        ("const a = 1;\nconst b = 2;\n", "@@\n const a = 1;\n-const b = 2;\n+const b = 3;", "const a = 1;\nconst b = 3;\n"),
        (
            "function a\n  return 1;\nfunction b\n  return 1;\n",
            "@@ function b\n function b\n-  return 1;\n+  return 2;",
            "function a\n  return 1;\nfunction b\n  return 2;\n",
        ),
        ("const a = 1;\nconst b = 2;  \n", "@@\n-const b = 2;\n+const b = 3;", "const a = 1;\nconst b = 3;\n"),
        ("const a = 1;\n    const b = 2;\n", "@@\n-  const b = 2;\n+  const b = 3;", "const a = 1;\n    const b = 3;\n"),
        (
            "This is what\nchatTurn.ts:157\nconstraint noted\n",
            "@@\n is what\n-chatTurn.ts:157\n+chatTurn.ts:169-170",
            "This is what\nchatTurn.ts:169-170\nconstraint noted\n",
        ),
        ("const a = 1;\nconst b = 2;\n", "--- a/a.ts\n+++ b/a.ts\n@@\n const a = 1;\n-const b = 2;\n+const b = 3;", "const a = 1;\nconst b = 3;\n"),
        (
            "const a = 1;\nconst b = 2;\n",
            "@@\n stale context that is not in the file\n const a = 1;\n-const b = 2;\n+const b = 3;",
            "const a = 1;\nconst b = 3;\n",
        ),
        (
            wrapped,
            "@@\n spliced at `msgsCopy.splice(-1, 0, ...)` (`countTokens.ts:440-452`), then moves it to\n the head\n-(`:509`). The volatile plan/serial injects therefore sit inside the same system message that\n+(`:507-508`). The volatile plan/serial injects therefore sit inside the same system message that",
            "The helper is spliced at `msgsCopy.splice(-1, 0, ...)` (`countTokens.ts:440-452`), then moves it to\nthe head\n(`:507-508`). The volatile plan/serial injects therefore sit inside the same system message that\n",
        ),
    ] {
        let patch = format!("*** Begin Patch\n*** Update File: a.ts\n{hunk}\n*** End Patch");
        assert_eq!(patched(content, &patch, "a.ts").unwrap().0, expected, "{hunk}");
    }
    let unified = "--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,2 @@\n const a = 1;\n-const b = 2;\n+const b = 3;\n";
    assert_eq!(patched("const a = 1;\nconst b = 2;\n", unified, "src/a.ts").unwrap().0, "const a = 1;\nconst b = 3;\n");
}

#[test]
fn a_hunk_that_fits_nowhere_or_twice() {
    let error = |content: &str, old: &str| {
        patched(content, &format!("*** Begin Patch\n*** Update File: a.ts\n@@\n-{old}\n+bar\n*** End Patch"), "a.ts").unwrap_err().to_string()
    };
    assert!(error("zzz\n", "foo").contains("did not match"));
    assert!(error("foo\nfoo\n", "foo").contains("matched 2 times"));
    assert!(error("const a = 1;\nconst b = 2;\n", "const b = 99;").contains("The closest text in the file now is:\n   1 | const a"));
}

/// 2.x put lines without CR into files with CRLF.
#[test]
fn a_crlf_file_stays_one() {
    let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+2\n+3\n*** End Patch";
    assert_eq!(patched("one\r\ntwo\r\nthree\r\n", patch, "a.txt").unwrap().0, "one\r\n2\r\n3\r\nthree\r\n");
}

#[test]
fn the_summary_names_every_file() {
    let update = |move_to: Option<&str>| PatchOp::Update { path: "u".into(), move_to: move_to.map(Into::into), hunks: Vec::new() };
    let ops = [PatchOp::Add { path: "a".into(), content: String::new() }, PatchOp::Delete { path: "d".into() }, update(None), update(Some("v"))];
    assert_eq!(summary(&ops), "A\ta\nD\td\nM\tu\nR\tu -> v");
}
