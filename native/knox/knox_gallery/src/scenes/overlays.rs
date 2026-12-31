// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What opens above the composer, its dialogs, and the settings as a page.

use knox_types::{ToolSetting, ToolStatus};
use knox_util::clock::now_ms;
use knox_view::State;
use knox_view::state::settings::{PromptDraft, Rule, SettingsTab};
use knox_view::state::{HistorySession, Overlay, Route};
use knox_view::testing::{calling, reply, user};
use serde_json::json;

use super::pages::catalogs;
use super::{Scene, parse};

pub const SCENES: &[Scene] = &[
    Scene { name: "overlay-rules", route: None, set: |state| open(state, Overlay::Rules), draw: None },
    Scene { name: "overlay-prompts", route: None, set: |state| open(state, Overlay::Prompts), draw: None },
    Scene { name: "overlay-context", route: None, set: |state| open(state, Overlay::Context), draw: None },
    Scene { name: "overlay-tools", route: None, set: tools, draw: None },
    Scene { name: "overlay-settings", route: None, set: |state| open(state, Overlay::Settings), draw: None },
    Scene { name: "overlay-history", route: None, set: |state| open(state, Overlay::History), draw: None },
    Scene { name: "history", route: Some(Route::History), set: thousands, draw: None },
    Scene { name: "history-empty", route: Some(Route::History), set: |_| {}, draw: None },
    Scene { name: "dialog-delete", route: Some(Route::History), set: delete, draw: None },
    Scene { name: "dialog-prompt", route: None, set: prompt, draw: None },
    Scene { name: "settings-general", route: Some(Route::Config), set: |state| page(state, SettingsTab::General), draw: None },
    Scene { name: "settings-models", route: Some(Route::Config), set: |state| page(state, SettingsTab::Models), draw: None },
    Scene { name: "settings-tools", route: Some(Route::Config), set: |state| page(state, SettingsTab::Tools), draw: None },
    Scene { name: "settings-prompts", route: Some(Route::Config), set: |state| page(state, SettingsTab::Prompts), draw: None },
    Scene { name: "settings-rules", route: Some(Route::Config), set: |state| page(state, SettingsTab::Rules), draw: None },
];

fn fill(state: &mut State) {
    state.chat.history.set(vec![user("u1", "Make the list faster."), reply("a1", "I look at the code first.")]);
    let settings = &mut state.settings;
    settings.jev_enabled = true;
    settings.rules = vec![
        Rule { title: "Rust".into(), body: "Prefer small functions.\nComments say why, not what.".into() },
        Rule {
            title: "a-rule-with-a-long-file-name-that-does-not-fit.md".into(),
            body: "Test **behaviour**, not code.\n\n- One case for each rule\n- `cargo test`".into(),
        },
    ];
    settings.prompt_path = "/tmp/knox-fixture/.knox/prompts".into();
    settings.slash_commands = parse!([
        { "name": "review", "description": "Review the changes of this branch", "prompt": "Review the changes. Name every bug with its file and line." },
        { "name": "commit", "description": "Write a commit message", "prompt": "Write a commit message for the staged changes." },
        { "name": "a-prompt-with-a-long-name", "description": "What it does is a long text that does not fit in the row of a narrow view", "prompt": "Do it." },
    ]);
    settings.bookmarked_commands = vec!["review".into()];
    settings.context_providers = parse!([
        { "title": "file", "displayTitle": "Files", "description": "Type to search", "type": "submenu" },
        { "title": "diff", "displayTitle": "Git Diff", "description": "Reference the current git diff", "type": "normal" },
        { "title": "terminal", "displayTitle": "Terminal", "description": "Reference the contents of the terminal, which can be a long text that does not fit", "type": "normal" },
        { "title": "web", "displayTitle": "Web", "description": "Search the web", "type": "query" },
    ]);
    let tool = |name: &str, title: &str, group: &str, readonly: bool| json!({ "type": "function", "function": { "name": name }, "displayTitle": title, "readonly": readonly, "group": group });
    state.tools.tools = parse!([
        tool("builtin_read_file", "Read File", "Built-In", true),
        tool("builtin_grep_search", "Grep Search", "Built-In", true),
        tool("builtin_edit_existing_file", "Edit File", "Built-In", false),
        tool("builtin_run_terminal_command", "Run Terminal Command", "Built-In", false),
        tool("fixture_search_issues", "Search Issues", "Issues", true),
        tool("fixture_close_issue", "Close an Issue With a Rather Long Name", "Issues", false),
        tool("fixture_close_issue", "Close Issue", "Issues of Another Server", false),
    ]);
    state.tools.settings.insert("builtin_grep_search".into(), ToolSetting::Disabled);
    state.tools.session_allowlist = vec!["builtin_edit_existing_file".into()];
    state.tools.excluded_groups = vec!["Issues of Another Server".into()];
    sessions(state, 9);
    catalogs(state);
}

fn sessions(state: &mut State, count: i64) {
    const TITLES: [&str; 5] = [
        "Make the list faster",
        "Why does the parser fail on empty lines?",
        "Docs",
        "A session with a long title that ends in an ellipsis in most views",
        "Port the settings",
    ];
    let session = |index: i64| HistorySession {
        id: format!("session-{index}"),
        title: format!("{} {}", TITLES[index as usize % TITLES.len()], index + 1),
        date: (now_ms() - index * 9 * 3_600_000).to_string(),
        workspace_directory: format!("file:///tmp/knox-fixture/{}", ["editor", "website"][index as usize % 2]),
    };
    state.sessions.list = (0..count).map(session).collect();
    state.chat.session_id = "session-1".into();
    state.sessions.pinned = vec!["session-4".into()];
    state.sessions.content_hits = [("session-2".to_owned(), "… the page about the list says that …".to_owned())].into();
}

fn open(state: &mut State, overlay: Overlay) {
    fill(state);
    state.overlay = Some(overlay);
}

/// A call waits for the user.
fn tools(state: &mut State) {
    open(state, Overlay::Tools);
    let mut asks = calling(&[("c1", "builtin_run_terminal_command", r#"{"command":"cargo test"}"#)]);
    (asks.tool_calls[0].status, asks.tool_calls[0].awaiting_approval) = (ToolStatus::Generated, true);
    state.chat.history.set(vec![user("u1", "Make the list faster."), asks]);
}

fn thousands(state: &mut State) {
    sessions(state, 5000);
}

fn delete(state: &mut State) {
    sessions(state, 9);
    state.sessions.selection_mode = true;
    state.sessions.selected = ["session-1".to_owned(), "session-3".to_owned()].into();
    state.sessions.confirm_delete = true;
}

fn prompt(state: &mut State) {
    open(state, Overlay::Prompts);
    let content = "Review the changes. Name every bug with its file and line.".into();
    state.settings.prompt_draft =
        Some(PromptDraft { name: "review".into(), description: "Review the changes of this branch".into(), content, editing: Some("review".into()) });
}

fn page(state: &mut State, tab: SettingsTab) {
    fill(state);
    state.settings.tab = tab;
}
