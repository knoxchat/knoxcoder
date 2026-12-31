// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a tool is, whatever the model calls it.

use knox_types::Tool;
use knox_util::js;
use serde_json::{Map, Value};

/// The card that shows a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Terminal,
    File,
    Search,
    RepoMap,
    Subdirectory,
    CreateFile,
    Subagent,
    AskUser,
    ToolSearch,
    Generic,
}

/// Tools that change files.
const FILE_EDITS: [&str; 10] = [
    "builtin_create_new_file",
    "builtin_edit_file",
    "builtin_write_file",
    "builtin_apply_patch",
    "builtin_generate_tests",
    "composite_smart_edit",
    "create_new_file",
    "edit_file",
    "write_file",
    "apply_patch",
];

pub fn is_file_edit(name: &str) -> bool {
    FILE_EDITS.contains(&name)
}

/// `AskUser-Question` → `ask_user_question`.
pub(crate) fn snake_case(name: &str) -> String {
    let name = re!("([a-z0-9])([A-Z])").replace_all(js::trim(name), "${1}_$2").to_lowercase();
    name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join("_")
}

pub fn is_ask_user(name: &str) -> bool {
    let name = snake_case(name);
    let name = name.strip_prefix("builtin_").unwrap_or(&name);
    matches!(name, "ask_user" | "askuser" | "ask_question" | "askuserquestion" | "ask_user_question")
}

/// The name without `builtin_`, in lower case with `_`.
pub(crate) fn bare(name: &str) -> String {
    name.strip_prefix("builtin_").unwrap_or(name).to_lowercase().replace('-', "_")
}

pub fn kind(name: &str) -> ToolKind {
    if is_ask_user(name) {
        return ToolKind::AskUser;
    }
    match bare(name).as_str() {
        "run_terminal_command" | "build" | "await_shell" | "qemu" | "debug" => ToolKind::Terminal,
        name if name.starts_with("pty") => ToolKind::Terminal,
        "create_new_file" | "createnewfile" => ToolKind::CreateFile,
        "read_file" | "edit_file" | "write_file" | "apply_patch" | "read_currently_open_file" => ToolKind::File,
        "exact_search" | "exactsearch" => ToolKind::Search,
        "view_repo_map" | "viewrepomap" => ToolKind::RepoMap,
        "view_subdirectory" | "viewsubdirectory" => ToolKind::Subdirectory,
        "task" => ToolKind::Subagent,
        "tool_search" => ToolKind::ToolSearch,
        _ => ToolKind::Generic,
    }
}

/// The catalog name of a tool that models drop `builtin_` from or know from other agents (`resolveBuiltInToolName`).
fn alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "read" | "read_file" | "readfile" | "read_file_line" | "read_file_lines" | "read_file_range" | "read_lines" | "read_range" | "view" | "view_file"
        | "cat" | "open_file" | "get_file" | "show_file" => "builtin_read_file",
        "write" | "write_file" | "writefile" => "builtin_write_file",
        "delete" | "delete_file" | "deletefile" | "remove_file" | "removefile" | "unlink" => "builtin_delete_file",
        "edit" | "edit_file" | "str_replace" | "strreplace" | "str_replace_editor" | "search_replace" => "builtin_edit_file",
        "apply_patch" | "applypatch" => "builtin_apply_patch",
        "create_file" | "create_new_file" => "builtin_create_new_file",
        "bash" | "shell" | "exec" | "execute" | "run" | "terminal" | "run_terminal_command" => "builtin_run_terminal_command",
        "grep" | "rg" | "ripgrep" | "exact_search" | "search" | "search_code" | "codebase_search" | "find_in_files" => "builtin_exact_search",
        "glob" | "find" => "builtin_glob",
        "list_dir" | "list_directory" | "view_subdirectory" | "ls" | "tree" => "builtin_view_subdirectory",
        "web_search" | "search_web" => "builtin_search_web",
        "ask_user" | "ask_question" | "askquestion" | "ask_user_question" | "askuserquestion" => "builtin_ask_user",
        "task" => "builtin_task",
        "workspace_checkpoint" | "checkpoint" => "builtin_workspace_checkpoint",
        "build" | "compile" | "kbuild" => "builtin_build",
        "pty" | "pty_start" => "builtin_pty_start",
        "pty_send" => "builtin_pty_send",
        "pty_read" => "builtin_pty_read",
        "qemu" => "builtin_qemu",
        "debug" | "gdb" | "dap" => "builtin_debug",
        "kconfig" | "menuconfig" => "builtin_kconfig",
        "maintainers" | "get_maintainer" | "get_maintainers" => "builtin_maintainers",
        "blame" | "git_blame" => "builtin_git_blame",
        "bisect" | "git_bisect" => "builtin_git_bisect",
        "plan" | "task_plan" | "todo" => "builtin_plan",
        _ => return None,
    })
}

const PREFIXES: [(&str, &str); 11] = [
    ("read_file", "builtin_read_file"),
    ("read_line", "builtin_read_file"),
    ("read_range", "builtin_read_file"),
    ("view_file", "builtin_read_file"),
    ("grep", "builtin_exact_search"),
    ("ripgrep", "builtin_exact_search"),
    ("exact_search", "builtin_exact_search"),
    ("search_code", "builtin_exact_search"),
    ("find_in_files", "builtin_exact_search"),
    ("list_dir", "builtin_view_subdirectory"),
    ("str_replace", "builtin_edit_file"),
];

/// What some models write instead of a name.
const PLACEHOLDERS: [&str; 12] =
    ["tool", "tool_name", "toolname", "function", "function_name", "func", "name", "unknown", "tool_call", "function_call", "callable", "action"];

/// The tool that takes such arguments.
fn from_args(args: &Map<String, Value>) -> Option<&'static str> {
    // Runs of other characters become one `_`, also at the ends.
    let normalize = |key: &String| {
        let mut out = String::new();
        for c in key.to_lowercase().chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.ends_with('_') {
                out.push('_');
            }
        }
        out
    };
    let keys: Vec<_> = args.keys().map(normalize).collect();
    let has = |names: &[&str]| keys.iter().any(|key| names.contains(&key.as_str()));
    let candidates = [
        (has(&["old_string", "new_string", "old_str", "new_str"]), "builtin_edit_file"),
        (has(&["patch", "diff"]), "builtin_apply_patch"),
        (has(&["command", "cmd", "shell_command"]), "builtin_run_terminal_command"),
        (has(&["pattern", "glob_pattern", "glob"]), "builtin_glob"),
        (has(&["questions", "question"]), "builtin_ask_user"),
        (has(&["directory", "dir", "directory_path", "maxfiles", "max_files"]), "builtin_view_subdirectory"),
        (has(&["query", "search_term", "pattern_text"]), "builtin_exact_search"),
        (has(&["contents", "content", "new_contents"]) && has(&["filepath", "file_path", "path"]), "builtin_write_file"),
        (has(&["filepath", "target_file", "file_path", "relativefilepath"]), "builtin_read_file"),
    ];
    candidates.into_iter().find(|(fits, _)| *fits).map(|(_, name)| name)
}

/// The catalog's name for `name`, so that titles, cards and permissions are those of the real tool. Empty when the name is
/// empty and the arguments say nothing either.
pub fn resolve(name: &str, tools: &[Tool], args: &Map<String, Value>) -> String {
    let trimmed = js::trim(name);
    if trimmed.is_empty() {
        return from_args(args).unwrap_or_default().into();
    }
    let normalized = snake_case(trimmed);
    let bare = normalized.strip_prefix("builtin_").unwrap_or(&normalized);
    if PLACEHOLDERS.contains(&bare) {
        return from_args(args).unwrap_or(bare).into();
    }
    let find = |matches: &dyn Fn(&str) -> bool| tools.iter().map(Tool::name).find(|name| matches(name)).map(str::to_string);
    let lower = trimmed.to_lowercase();
    let prefixed = format!("builtin_{bare}");
    find(&|name| name == trimmed)
        .or_else(|| find(&|name| name.to_lowercase() == lower))
        .or_else(|| find(&|name| [prefixed.as_str(), &normalized].contains(&name.to_lowercase().as_str())))
        .or_else(|| [&normalized, bare, &lower].into_iter().find_map(alias).map(Into::into))
        .or_else(|| PREFIXES.iter().find(|(prefix, _)| bare.starts_with(prefix)).map(|(_, name)| (*name).into()))
        .unwrap_or_else(|| trimmed.into())
}

/// The catalog's tool for a call.
pub fn find_tool<'a>(tools: &'a [Tool], name: &str) -> Option<&'a Tool> {
    let resolved = resolve(name, tools, &Map::new());
    tools.iter().find(|tool| tool.name() == resolved)
}

#[cfg(test)]
mod tests {
    use knox_types::ToolFunction;
    use serde_json::json;

    use super::*;

    #[test]
    fn kinds() {
        for (name, expected) in [
            ("builtin_ask_user", ToolKind::AskUser),
            ("AskQuestion", ToolKind::AskUser),
            ("AskUserQuestion", ToolKind::AskUser),
            ("builtin_run_terminal_command", ToolKind::Terminal),
            ("builtin_pty_send", ToolKind::Terminal),
            ("builtin_create_new_file", ToolKind::CreateFile),
            ("builtin_view_repo_map", ToolKind::RepoMap),
            ("builtin_task", ToolKind::Subagent),
            ("builtin_view_subdirectory", ToolKind::Subdirectory),
            ("builtin_exact_search", ToolKind::Search),
            ("builtin_tool_search", ToolKind::ToolSearch),
            ("builtin_glob", ToolKind::Generic),
            ("builtin_search_web", ToolKind::Generic),
            ("builtin_enhanced_search", ToolKind::Generic),
        ] {
            assert_eq!(kind(name), expected, "{name}");
        }
        assert!(["ask_user", "AskUser", "ask_question", "builtin_ask_question"].into_iter().all(is_ask_user) && !is_ask_user("builtin_task"));
    }

    #[test]
    fn models_have_their_own_names() {
        let args = |value: Value| if let Value::Object(args) = value { args } else { Map::new() };
        for (name, given, expected) in [
            ("view_subdirectory", json!({}), "builtin_view_subdirectory"),
            ("plan", json!({}), "builtin_plan"),
            ("", json!({}), ""),
            ("tool_name", json!({"command": "ls"}), "builtin_run_terminal_command"),
            ("tool_name", json!({"filepath": "Cargo.toml"}), "builtin_read_file"),
            ("", json!({"filepath": "a", "content": "b"}), "builtin_write_file"),
            ("tool", json!({}), "tool"),
            ("StrReplace", json!({}), "builtin_edit_file"),
            ("read_file_v2", json!({}), "builtin_read_file"),
            ("mcp__x", json!({}), "mcp__x"),
        ] {
            assert_eq!(resolve(name, &[], &args(given)), expected, "{name}");
        }
        let tool = |name: &str| Tool { function: ToolFunction { name: name.into(), ..Default::default() }, ..Default::default() };
        let tools = [tool("builtin_view_subdirectory"), tool("My-Tool"), tool("builtin_custom")];
        assert_eq!(
            ["ls", "my-tool", "custom", "nothing"].map(|name| find_tool(&tools, name).map(Tool::name)),
            [Some("builtin_view_subdirectory"), Some("My-Tool"), Some("builtin_custom"), None]
        );
    }
}
