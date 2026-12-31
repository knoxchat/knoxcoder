// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::fixture;
use knox_tools::testing::MemoryIde;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct State {
    active_path: Option<String>,
    cursor_line: Option<u32>,
    open_paths: Vec<String>,
    git_porcelain: String,
    problems: Vec<Problem>,
}

fn text(state: &State) -> String {
    describe(&EditorState {
        active: state.active_path.as_deref(),
        cursor_line: state.cursor_line,
        open: &state.open_paths,
        git_status: &state.git_porcelain,
        problems: &state.problems,
    })
}

#[test]
fn names_files_changes_and_errors() {
    #[derive(Deserialize)]
    struct Cases {
        context: Vec<(State, String)>,
    }
    let cases = fixture::<Cases>("turn.json").context;
    assert!(cases.iter().any(|(_, text)| text.contains("Diagnostics:") && text.contains("Git:") && text.contains("Open:")));
    for (state, expected) in &cases {
        assert_eq!(text(state), *expected);
    }
    assert!(cases.iter().all(|(_, text)| !text.contains("AKIAIOSFODNN7EXAMPLE")));
}

#[test]
fn is_empty_without_anything_to_say() {
    assert_eq!(text(&State::default()), "");
}

#[tokio::test]
async fn asks_the_editor() {
    let ide = MemoryIde::with([("file:///ws/src/a.ts", "let a;")]);
    ide.0.show("file:///ws/src/a.ts");
    let text = load(&*ide).await;
    assert!(text.starts_with("## Turn Context\nActive: ws/src/a.ts"), "{text}");
}
