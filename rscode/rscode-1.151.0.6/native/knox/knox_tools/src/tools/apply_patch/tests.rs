// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::testing::{MemoryIde, TestIde, context, run};
use std::sync::Arc;

async fn patch(ide: &Arc<TestIde>, operations: &str) -> Result<ContextItem> {
    let text = format!("*** Begin Patch\n{operations}\n*** End Patch");
    Ok(run(&ApplyPatch, json!({ "patch": text }), &context(ide.clone())).await?.remove(0))
}

fn text(ide: &TestIde, path: &str) -> Option<String> {
    ide.0.text(&format!("file:///ws/{path}"))
}

const UPDATE: &str = "*** Update File: src/a.ts\n@@\n const a = 1;\n-const b = 2;\n+const b = 3;";

#[tokio::test]
async fn a_file_is_updated() {
    let files = [("file:///ws/src/a.ts", "const a = 1;\nconst b = 2;\n")];
    let ide = MemoryIde::with(files);
    let item = patch(&ide, UPDATE).await.unwrap();
    assert_eq!(text(&ide, "src/a.ts").unwrap(), "const a = 1;\nconst b = 3;\n");
    assert_eq!(item.description, "Applied patch (1 file): src/a.ts");
    assert!(item.content.starts_with("Applied patch atomically.\n\nM\tsrc/a.ts\n\n--- src/a.ts\n+++ src/a.ts\n"), "{}", item.content);
    assert!(item.content.contains("\n+const b = 3;"));

    let again = patch(&ide, UPDATE.replace("-const b = 2;\n+const b = 3;", " const b = 3;").as_str()).await.unwrap();
    assert_eq!(again.description, "Already up to date: src/a.ts");
    assert!(again.content.starts_with("No changes written: applying this patch leaves \"src/a.ts\" identical"));

    for args in [json!({"diff": format!("*** Begin Patch\n{UPDATE}\n*** End Patch")}), json!({"patch": ["*** Begin Patch", UPDATE, "*** End Patch"]})] {
        let ide = MemoryIde::with(files);
        run(&ApplyPatch, args, &context(ide.clone())).await.unwrap();
        assert!(text(&ide, "src/a.ts").unwrap().contains("b = 3"));
    }
    assert!(run(&ApplyPatch, json!({}), &context(ide)).await.unwrap_err().to_string().contains("patch"));
}

#[tokio::test]
async fn files_are_added_deleted_and_moved() {
    let ide = MemoryIde::with([("file:///ws/src/gone.ts", "bye\n"), ("file:///ws/src/old.ts", "a\nb\n"), ("file:///ws/src/there.ts", "exists\n")]);
    let item = patch(
        &ide,
        "*** Add File: src/new.ts\n+hello\n*** Delete File: src/gone.ts\n*** Update File: src/old.ts\n*** Move to: lib/new.ts\n@@\n-a\n+c\n*** Add File: src/there.ts\n+x",
    );
    let item = item.await.unwrap();
    assert_eq!(item.description, "Applied patch (4 files): src/new.ts, src/gone.ts, src/old.ts -> lib/new.ts, src/there.ts");
    assert!(item.content.contains("A\tsrc/new.ts\nD\tsrc/gone.ts\nR\tsrc/old.ts -> lib/new.ts\nA\tsrc/there.ts\n"), "{}", item.content);
    assert!(item.content.contains("\n\nAdd File \"src/there.ts\" already existed; overwrote it instead of failing."));
    let now = ["src/new.ts", "src/gone.ts", "src/old.ts", "lib/new.ts", "src/there.ts"].map(|path| text(&ide, path));
    assert_eq!(now, [Some("hello\n".into()), None, None, Some("c\nb\n".into()), Some("x\n".into())]);
    let error = patch(&ide, "*** Update File: src/new.ts\n*** Move to: src/there.ts\n@@\n-hello\n+x").await.unwrap_err();
    assert_eq!(error.to_string(), "Cannot move to \"src/there.ts\": destination already exists.");
}

#[tokio::test]
async fn all_files_or_none() {
    let ide = MemoryIde::with([("file:///ws/src/ok.ts", "ok\n")]);
    ide.0.fail("file:///ws/src/ok.ts", "disk full");
    let operations = "*** Add File: src/new.ts\n+hello\n*** Update File: src/ok.ts\n@@\n-ok\n+ok2";
    assert_eq!(patch(&ide, operations).await.unwrap_err().to_string(), "disk full");
    assert_eq!((text(&ide, "src/new.ts"), text(&ide, "src/ok.ts").as_deref()), (None, Some("ok\n")));
    let error = patch(&ide, "*** Add File: src/b.ts\n+x\n*** Delete File: src/none.ts").await.unwrap_err();
    assert!(error.to_string().contains("\"src/none.ts\" does not exist") && text(&ide, "src/b.ts").is_none());
}

/// In 2.x each operation started from the file on disk, so the last one won.
#[tokio::test]
async fn a_file_may_come_twice() {
    let ide = MemoryIde::with([("file:///ws/a", "1\n2\n3\n"), ("file:///ws/old/Cargo.toml", "[package]\nedition = \"2021\"\n")]);
    patch(&ide, "*** Update File: a\n@@\n-1\n+one\n*** Update File: a\n@@\n-3\n+three").await.unwrap();
    assert_eq!(text(&ide, "a").unwrap(), "one\n2\nthree\n");
    patch(&ide, "*** Add File: b\n+x\n*** Update File: b\n*** Move to: c\n@@\n-x\n+y").await.unwrap();
    assert_eq!((text(&ide, "b"), text(&ide, "c")), (None, Some("y\n".into())));
    patch(&ide, "*** Delete File: old/Cargo.toml\n*** Add File: old/Cargo.toml\n+[package]\n+edition = \"2021\"").await.unwrap();
    assert_eq!(text(&ide, "old/Cargo.toml").unwrap(), "[package]\nedition = \"2021\"\n");
}

#[tokio::test]
async fn a_new_crate_gets_the_current_edition() {
    let ide = MemoryIde::with([]);
    let item = patch(&ide, "*** Add File: Cargo.toml\n+[package]\n+name = \"demo\"\n+version = \"0.1.0\"\n+edition = \"2021\"").await.unwrap();
    let text = text(&ide, "Cargo.toml").unwrap();
    assert!(text.contains("edition = \"2024\"") && text.contains("rust-version = \"1.98.1\"") && !text.contains("2021"), "{text}");
    assert!(item.content.contains("\n\nKnox normalized new Rust project pins"));
}
