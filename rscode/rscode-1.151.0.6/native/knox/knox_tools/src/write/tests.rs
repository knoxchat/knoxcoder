// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::call::call_builtin;
use crate::context::{CallOptions, Turn};
use crate::testing::{MemoryIde, context};
use knox_config::policy::PolicyDecision;
use std::sync::Mutex;

const WRITER: Writer = Writer { tool: "builtin_apply_patch", action: "Patch" };

fn change(name: &str, before: Option<&str>, after: Option<&str>) -> Change {
    Change { path: name.into(), uri: format!("file:///ws/{name}"), before: before.map(Into::into), after: after.map(Into::into), move_to: None }
}

fn moved(name: &str, target: &str, before: &str, after: &str) -> Change {
    Change { move_to: Some((target.into(), format!("file:///ws/{target}"))), ..change(name, Some(before), Some(after)) }
}

#[tokio::test]
async fn files_are_written_in_order_and_known_after() {
    let ide = MemoryIde::with([("file:///ws/a.ts", "a"), ("file:///ws/b.ts", "b"), ("file:///ws/c.ts", "c")]);
    let cx = context(ide.clone());
    let changes = vec![change("a.ts", Some("a"), Some("A")), moved("b.ts", "d.ts", "b", "B"), change("c.ts", Some("c"), None)];
    assert!(matches!(commit(&cx, WRITER, changes).await, Ok(Written::Done(warnings)) if warnings.is_empty()));
    assert_eq!(ide.0.log(), ["write file:///ws/a.ts", "write file:///ws/d.ts", "remove file:///ws/b.ts", "remove file:///ws/c.ts"]);
    assert_eq!(
        (ide.0.text("file:///ws/a.ts").as_deref(), ide.0.text("file:///ws/d.ts").as_deref(), ide.0.text("file:///ws/b.ts")),
        (Some("A"), Some("B"), None)
    );
}

#[tokio::test]
async fn a_failure_undoes_what_was_written() {
    let files = [("file:///ws/a.ts", "a"), ("file:///ws/b.ts", "b"), ("file:///ws/c.ts", "c")];
    let ide = MemoryIde::with(files);
    ide.0.fail("file:///ws/c.ts", "EACCES: permission denied");
    let changes =
        vec![change("a.ts", Some("a"), Some("A")), change("new.ts", None, Some("n")), moved("b.ts", "d.ts", "b", "B"), change("c.ts", Some("c"), None)];
    let Err(Failure::Disk(error)) = commit(&context(ide.clone()), WRITER, changes).await else { panic!("it was written") };
    assert_eq!(error.to_string(), "EACCES: permission denied");
    for (uri, text) in files {
        assert_eq!(ide.0.text(uri).as_deref(), Some(text), "{uri}");
    }
    assert_eq!((ide.0.text("file:///ws/new.ts"), ide.0.text("file:///ws/d.ts")), (None, None));
}

#[tokio::test]
async fn a_call_that_was_stopped_writes_nothing() {
    let ide = MemoryIde::with([]);
    let cx = context(ide.clone());
    cx.cancel.cancel();
    let Err(Failure::Refused(error)) = commit(&cx, WRITER, vec![change("a.ts", None, Some("A"))]).await else { panic!("it was written") };
    assert_eq!((error.message.as_str(), error.code), ("Patch cancelled", ToolCallErrorCode::Cancelled));
    assert!(ide.0.log().is_empty());
}

#[tokio::test]
async fn weakened_tests_block_every_way_to_write() {
    let test = "#[test]\nfn works() { assert_eq!(add(1, 1), 2); }\n";
    let weaker = "#[test]\n#[ignore]\nfn works() { assert_eq!(add(1, 1), 2); }\n";
    for (tool, args) in [
        ("builtin_edit_file", json!({"filepath": "tests/a.rs", "old_string": "#[test]\n", "new_string": "#[test]\n#[ignore]\n"})),
        ("builtin_write_file", json!({"filepath": "tests/a.rs", "contents": weaker})),
        ("builtin_create_new_file", json!({"filepath": "tests/a.rs", "contents": weaker, "overwrite": true})),
        (
            "builtin_apply_patch",
            json!({"patch": "*** Begin Patch\n*** Update File: tests/a.rs\n@@\n #[test]\n+#[ignore]\n fn works() { assert_eq!(add(1, 1), 2); }\n*** End Patch"}),
        ),
        ("builtin_delete_file", json!({"filepath": "tests/a.rs"})),
    ] {
        let ide = MemoryIde::with([("file:///ws/tests/a.rs", test)]);
        let cx = ToolContext { turn: Arc::new(Turn { rust_policy: true, user_task: "fix the build".into() }), ..context(ide.clone()) };
        let result = call_builtin(tool, &args, &cx).await;
        assert_eq!(ide.0.text("file:///ws/tests/a.rs").as_deref(), Some(test), "{tool}: {result:?}");
    }
}

/// The policy hears of the file itself, whatever the call named.
#[tokio::test]
async fn rules_are_about_the_file_that_is_written() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&seen);
    let options = CallOptions {
        narrowing: Some(Arc::new(move |input| {
            let path = input.args["filepath"].as_str().unwrap_or_default().to_string();
            let is_private = path.starts_with("private/");
            keep.lock().unwrap().push(path);
            Ok(is_private.then(|| PolicyDecision::deny("outside ticket scope")))
        })),
        ..CallOptions::default()
    };
    let ide = MemoryIde::with([("file:///ws/private/a.ts", "a"), ("file:///ws/b.ts", "b")]);
    let cx = ToolContext { options: Arc::new(options), ..context(ide.clone()) };
    for changes in [vec![change("b.ts", Some("b"), Some("B")), change("private/a.ts", Some("a"), Some("A"))], vec![moved("b.ts", "private/b.ts", "b", "b")]] {
        let Err(Failure::Refused(error)) = commit(&cx, WRITER, changes).await else { panic!("it was written") };
        assert!(error.message.contains("outside ticket scope"), "{}", error.message);
    }
    assert!(ide.0.log().is_empty());
    assert_eq!(*seen.lock().unwrap(), ["b.ts", "private/a.ts", "b.ts", "private/b.ts"]);
}

/// The permission gate asks about a path outside; here the call was allowed, so it is written. What the call did not say is refused.
#[cfg(unix)]
#[tokio::test]
async fn nothing_is_written_outside_unless_the_call_said_so() {
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::symlink;
    let base = TempDir::new("write-place");
    let (ws, outside) = (base.path().join("ws"), base.path().join("outside"));
    for folder in [ws.join("src"), outside.clone()] {
        fs::create_dir_all(folder).unwrap();
    }
    let dir = uri::from_path(&ws);
    let cx = context(Arc::new(FileSystemIde::new(&dir)));
    symlink(&outside, ws.join("away")).unwrap();
    for path in ["src/a.txt", "away/named.txt", "../outside/named.txt"] {
        let file = ws.join(path);
        fs::write(&file, "old").unwrap();
        call_builtin("builtin_edit_file", &json!({"filepath": path, "old_string": "old", "new_string": "new"}), &cx).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new", "{path}");
    }

    // The call names a file in the workspace, and a link takes it elsewhere after the policy has looked.
    let mut target = change("src/late.txt", None, Some("x"));
    target.uri = uri::from_path(&ws.join("late/evil.txt"));
    symlink(&outside, ws.join("late")).unwrap();
    let Err(Failure::Refused(error)) = commit(&cx, WRITER, vec![target]).await else { panic!("it was written") };
    assert!(error.message.contains("it is outside the workspace, which the call did not say"), "{}", error.message);

    // To know of one file outside is not to know of another.
    let known = ToolContext { known_outside: [locks::key("../outside/named.txt", &[dir])].into(), ..cx };
    let mut other = change("other.txt", None, Some("x"));
    other.uri = uri::from_path(&outside.join("other.txt"));
    assert!(matches!(commit(&known, WRITER, vec![other]).await, Err(Failure::Refused(_))));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[tokio::test]
async fn secrets_of_the_user_are_never_written() {
    let home = paths::home_dir();
    let mut key = change("x", None, Some("k"));
    key.uri = format!("file://{home}/.ssh/authorized_keys");
    let ide = MemoryIde::with([]);
    let cx = ToolContext { known_outside: [locks::key(&key.uri, &[])].into(), ..context(ide.clone()) };
    assert!(matches!(commit(&cx, WRITER, vec![key]).await, Err(Failure::Refused(_))));
    assert!(ide.0.log().is_empty());
}
