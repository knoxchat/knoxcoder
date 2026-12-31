// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Names of the built-in tools, and what models call them (`core/tools/builtIn.ts`). The policy, the models' text parser
//! and `knox_tools` share them.
//!
//! Models drop the `builtin_` prefix, use camelCase, or use the short names of other agents (`read_file`, `Read`,
//! `grep`). [`resolve`] maps those to the catalog name, so lookup and permissions see the real tool.

use serde_json::{Map, Value};
use std::borrow::Cow;

macro_rules! names {
    ($($name:ident = $text:literal;)*) => {
        $(pub const $name: &str = $text;)*
        pub const ALL: &[&str] = &[$($name),*];
    };
}

names! {
    READ_FILE = "builtin_read_file";
    READ_CURRENTLY_OPEN_FILE = "builtin_read_currently_open_file";
    CREATE_NEW_FILE = "builtin_create_new_file";
    EDIT_FILE = "builtin_edit_file";
    WRITE_FILE = "builtin_write_file";
    DELETE_FILE = "builtin_delete_file";
    APPLY_PATCH = "builtin_apply_patch";
    RUN_TERMINAL_COMMAND = "builtin_run_terminal_command";
    AWAIT_SHELL = "builtin_await_shell";
    VIEW_SUBDIRECTORY = "builtin_view_subdirectory";
    GLOB = "builtin_glob";
    VIEW_REPO_MAP = "builtin_view_repo_map";
    EXACT_SEARCH = "builtin_exact_search";
    SEARCH_WEB = "builtin_search_web";
    FETCH_URL = "builtin_fetch_url";
    VIEW_DIFF = "builtin_view_diff";
    ENHANCED_SEARCH = "builtin_enhanced_search";
    INTELLIGENT_CHAIN = "builtin_intelligent_chain";
    SKILL = "builtin_skill";
    LSP = "builtin_lsp";
    MEMORY = "builtin_memory";
    RECIPE = "builtin_recipe";
    GENERATE_TESTS = "builtin_generate_tests";
    TASK = "builtin_task";
    ASK_USER = "builtin_ask_user";
    GIT_STATUS = "builtin_git_status";
    GIT_DIFF = "builtin_git_diff";
    GIT_LOG = "builtin_git_log";
    GIT_BLAME = "builtin_git_blame";
    GIT_COMMIT = "builtin_git_commit";
    GIT_BISECT = "builtin_git_bisect";
    WORKSPACE_CHECKPOINT = "builtin_workspace_checkpoint";
    BUILD = "builtin_build";
    PTY_START = "builtin_pty_start";
    PTY_SEND = "builtin_pty_send";
    PTY_READ = "builtin_pty_read";
    QEMU = "builtin_qemu";
    DEBUG = "builtin_debug";
    KCONFIG = "builtin_kconfig";
    MAINTAINERS = "builtin_maintainers";
    PLAN = "builtin_plan";
    TOOL_SEARCH = "builtin_tool_search";
    ORG_TICKET = "builtin_org_ticket";
    ORG_MEMO = "builtin_org_memo";
    ORG_HANDOFF = "builtin_org_handoff";
    ORG_DECISION = "builtin_org_decision";
    ORG_BOARD = "builtin_org_board";
}

/// Default and limits of `maxFiles` of [`VIEW_SUBDIRECTORY`].
pub const DEFAULT_VIEW_SUBDIRECTORY_MAX_FILES: u32 = 1000;
pub const MIN_VIEW_SUBDIRECTORY_MAX_FILES: u32 = 50;
pub const MAX_VIEW_SUBDIRECTORY_MAX_FILES: u32 = 20_000;

/// In this order [`suggest`] looks for a similar name.
const ALIASES: &[(&str, &str)] = &[
    ("read", READ_FILE),
    ("read_file", READ_FILE),
    ("readfile", READ_FILE),
    ("read_file_line", READ_FILE),
    ("read_file_lines", READ_FILE),
    ("read_file_range", READ_FILE),
    ("read_lines", READ_FILE),
    ("read_range", READ_FILE),
    ("view", READ_FILE),
    ("view_file", READ_FILE),
    ("cat", READ_FILE),
    ("open_file", READ_FILE),
    ("get_file", READ_FILE),
    ("show_file", READ_FILE),
    ("write", WRITE_FILE),
    ("write_file", WRITE_FILE),
    ("writefile", WRITE_FILE),
    ("delete", DELETE_FILE),
    ("delete_file", DELETE_FILE),
    ("deletefile", DELETE_FILE),
    ("remove_file", DELETE_FILE),
    ("removefile", DELETE_FILE),
    ("unlink", DELETE_FILE),
    ("edit", EDIT_FILE),
    ("edit_file", EDIT_FILE),
    ("str_replace", EDIT_FILE),
    ("strreplace", EDIT_FILE),
    ("str_replace_editor", EDIT_FILE),
    ("search_replace", EDIT_FILE),
    ("apply_patch", APPLY_PATCH),
    ("applypatch", APPLY_PATCH),
    ("create_file", CREATE_NEW_FILE),
    ("create_new_file", CREATE_NEW_FILE),
    ("bash", RUN_TERMINAL_COMMAND),
    ("shell", RUN_TERMINAL_COMMAND),
    ("exec", RUN_TERMINAL_COMMAND),
    ("execute", RUN_TERMINAL_COMMAND),
    ("run", RUN_TERMINAL_COMMAND),
    ("terminal", RUN_TERMINAL_COMMAND),
    ("run_terminal_command", RUN_TERMINAL_COMMAND),
    ("grep", EXACT_SEARCH),
    ("rg", EXACT_SEARCH),
    ("ripgrep", EXACT_SEARCH),
    ("exact_search", EXACT_SEARCH),
    ("search", EXACT_SEARCH),
    ("search_code", EXACT_SEARCH),
    ("codebase_search", EXACT_SEARCH),
    ("find_in_files", EXACT_SEARCH),
    ("glob", GLOB),
    ("find", GLOB),
    ("list_dir", VIEW_SUBDIRECTORY),
    ("list_directory", VIEW_SUBDIRECTORY),
    ("view_subdirectory", VIEW_SUBDIRECTORY),
    ("ls", VIEW_SUBDIRECTORY),
    ("tree", VIEW_SUBDIRECTORY),
    ("web_search", SEARCH_WEB),
    ("search_web", SEARCH_WEB),
    ("fetch_url", FETCH_URL),
    ("fetchurl", FETCH_URL),
    ("web_fetch", FETCH_URL),
    ("webfetch", FETCH_URL),
    ("fetch", FETCH_URL),
    ("ask_user", ASK_USER),
    ("ask_question", ASK_USER),
    ("askquestion", ASK_USER),
    ("ask_user_question", ASK_USER),
    ("askuserquestion", ASK_USER),
    ("task", TASK),
    ("workspace_checkpoint", WORKSPACE_CHECKPOINT),
    ("checkpoint", WORKSPACE_CHECKPOINT),
    ("build", BUILD),
    ("compile", BUILD),
    ("kbuild", BUILD),
    ("pty", PTY_START),
    ("pty_start", PTY_START),
    ("pty_send", PTY_SEND),
    ("pty_read", PTY_READ),
    ("qemu", QEMU),
    ("debug", DEBUG),
    ("gdb", DEBUG),
    ("dap", DEBUG),
    ("kconfig", KCONFIG),
    ("menuconfig", KCONFIG),
    ("maintainers", MAINTAINERS),
    ("get_maintainer", MAINTAINERS),
    ("get_maintainers", MAINTAINERS),
    ("blame", GIT_BLAME),
    ("git_blame", GIT_BLAME),
    ("bisect", GIT_BISECT),
    ("git_bisect", GIT_BISECT),
    ("plan", PLAN),
    ("task_plan", PLAN),
    ("todo", PLAN),
    ("recipe", RECIPE),
    ("recipes", RECIPE),
    ("builtin_recipe_list", RECIPE),
    ("builtin_recipe_preview", RECIPE),
    ("builtin_recipe_apply", RECIPE),
    ("recipe_list", RECIPE),
    ("recipe_preview", RECIPE),
    ("recipe_apply", RECIPE),
];

/// Placeholders of the JSON schema that models copy instead of a name. The arguments tell which tool was meant.
const PLACEHOLDERS: &[&str] =
    &["tool", "tool_name", "toolname", "function", "function_name", "func", "name", "unknown", "tool_call", "function_call", "callable", "action"];

const PREFIXES: &[(&str, &str)] = &[
    ("read_file", READ_FILE),
    ("read_line", READ_FILE),
    ("read_range", READ_FILE),
    ("view_file", READ_FILE),
    ("grep", EXACT_SEARCH),
    ("ripgrep", EXACT_SEARCH),
    ("exact_search", EXACT_SEARCH),
    ("search_code", EXACT_SEARCH),
    ("find_in_files", EXACT_SEARCH),
    ("list_dir", VIEW_SUBDIRECTORY),
    ("str_replace", EDIT_FILE),
];

fn bare(name: &str) -> &str {
    name.strip_prefix("builtin_").unwrap_or(name)
}

fn catalog(name: &str) -> Option<&'static str> {
    ALL.iter().copied().find(|tool| *tool == name)
}

fn alias(name: &str) -> Option<&'static str> {
    ALIASES.iter().find(|(alias, _)| *alias == name).map(|(_, tool)| *tool)
}

/// `ReadFile Line` as `read_file_line`.
fn normalize(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut before = ' ';
    for c in name.trim().chars() {
        if c.is_ascii_uppercase() && (before.is_ascii_lowercase() || before.is_ascii_digit()) {
            out.push('_');
        }
        out.push(c);
        before = c;
    }
    out.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_")
}

fn edit_distance(a: &str, b: &str) -> usize {
    if a.len().abs_diff(b.len()) > 3 {
        return usize::MAX;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, a) in a.bytes().enumerate() {
        let mut diagonal = i;
        row[0] = i + 1;
        for (j, b) in b.bytes().enumerate() {
            let replaced = diagonal + usize::from(a != b);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// The tool whose name or alias is at most two letters away (`suggestBuiltInToolName`).
pub fn suggest(name: &str) -> Option<&'static str> {
    let normalized = normalize(name);
    let bare_name = bare(&normalized);
    if bare_name.is_empty() {
        return None;
    }
    let candidates = ALIASES.iter().copied().chain(ALL.iter().map(|tool| (bare(tool), *tool)));
    let mut best = None;
    let mut least = 3;
    for (candidate, tool) in candidates {
        let distance = edit_distance(bare_name, candidate);
        if distance < least {
            (best, least) = (Some(tool), distance);
        }
    }
    best
}

/// No name, or a placeholder such as `tool_name`.
pub fn is_placeholder(name: &str) -> bool {
    name.trim().is_empty() || PLACEHOLDERS.contains(&bare(&normalize(name)))
}

/// The tool a call means by its argument names (`inferBuiltInToolNameFromArgs`).
pub fn infer_from_args(args: &Map<String, Value>) -> Option<&'static str> {
    let keys: Vec<String> = args.keys().map(|key| re!("[^a-z0-9]+").replace_all(&key.to_lowercase(), "_").into_owned()).collect();
    let any = |names: &[&str]| keys.iter().any(|key| names.contains(&key.as_str()));
    if any(&["old_string", "new_string", "old_str", "new_str"]) {
        Some(EDIT_FILE)
    } else if any(&["patch", "diff"]) {
        Some(APPLY_PATCH)
    } else if any(&["command", "cmd", "shell_command"]) {
        Some(RUN_TERMINAL_COMMAND)
    } else if any(&["pattern", "glob_pattern", "glob"]) {
        Some(GLOB)
    } else if any(&["questions", "question"]) {
        Some(ASK_USER)
    } else if any(&["directory", "dir", "directory_path", "maxfiles", "max_files"]) {
        Some(VIEW_SUBDIRECTORY)
    } else if any(&["query", "search_term", "pattern_text"]) {
        Some(EXACT_SEARCH)
    } else if any(&["contents", "content", "new_contents"]) && any(&["filepath", "file_path", "path"]) {
        Some(WRITE_FILE)
    } else if any(&["filepath", "target_file", "file_path", "relativefilepath"]) {
        Some(READ_FILE)
    } else {
        None
    }
}

/// The catalog name for what a model called a tool; an unknown name stays (`resolveBuiltInToolName`).
pub fn resolve(name: &str) -> Cow<'_, str> {
    let trimmed = name.trim();
    let normalized = normalize(trimmed);
    let bare_name = bare(&normalized);
    if is_placeholder(trimmed) {
        return if bare_name.is_empty() { Cow::Borrowed(trimmed) } else { Cow::Owned(bare_name.to_string()) };
    }
    let lower = trimmed.to_lowercase();
    let known = |name: &str| catalog(name).or_else(|| alias(name));
    let found = known(trimmed)
        .or_else(|| known(&lower))
        .or_else(|| known(&normalized))
        .or_else(|| alias(bare_name))
        .or_else(|| catalog(&format!("builtin_{}", bare(&lower))))
        .or_else(|| PREFIXES.iter().find(|(prefix, _)| bare_name.starts_with(prefix)).map(|(_, tool)| *tool))
        .or_else(|| ALL.iter().copied().find(|tool| bare_name.strip_prefix(bare(tool)).is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))))
        .or_else(|| suggest(trimmed));
    found.map_or(Cow::Borrowed(trimmed), Cow::Borrowed)
}

/// [`resolve`], and for a placeholder the tool its arguments mean (`resolveBuiltInToolCall`).
pub fn resolve_call<'a>(name: &'a str, args: Option<&Map<String, Value>>) -> Cow<'a, str> {
    let resolved = resolve(name);
    if is_placeholder(name) || is_placeholder(&resolved) {
        return args.and_then(infer_from_args).map_or(resolved, Cow::Borrowed);
    }
    resolved
}

/// `formatUnknownToolError`.
pub fn unknown_tool_error(name: &str) -> String {
    let mut lines = vec![format!("Tool \"{name}\" not found.")];
    if let Some(suggestion) = suggest(name).filter(|suggestion| *suggestion != name) {
        lines.push(format!("Did you mean {suggestion}?"));
    }
    lines.extend(
        [
            "Call tools by catalog names (builtin_read_file, builtin_glob, …). Do not call a tool named tool_name — that is a schema placeholder.",
            "There is no read_file_line tool — use builtin_read_file with filepath and optional startLine/endLine.",
            "Search with builtin_exact_search (literal -F, not grep/rg). List files with builtin_glob or builtin_view_subdirectory.",
        ]
        .map(String::from),
    );
    lines.join("\n")
}

/// `resolveViewSubdirectoryMaxFiles`.
pub fn view_subdirectory_max_files(configured: Option<u32>) -> u32 {
    match configured {
        None | Some(0) => DEFAULT_VIEW_SUBDIRECTORY_MAX_FILES,
        Some(limit) => limit.clamp(MIN_VIEW_SUBDIRECTORY_MAX_FILES, MAX_VIEW_SUBDIRECTORY_MAX_FILES),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_models_use() {
        for (name, tool) in [
            (READ_FILE, READ_FILE),
            ("read_file", READ_FILE),
            ("Read", READ_FILE),
            ("grep", EXACT_SEARCH),
            ("rg", EXACT_SEARCH),
            ("list_dir", VIEW_SUBDIRECTORY),
            ("bash", RUN_TERMINAL_COMMAND),
            ("workspace_checkpoint", WORKSPACE_CHECKPOINT),
            ("build", BUILD),
            ("compile", BUILD),
            ("pty", PTY_START),
            ("pty_send", PTY_SEND),
            ("pty_read", PTY_READ),
            ("qemu", QEMU),
            ("debug", DEBUG),
            ("gdb", DEBUG),
            ("kconfig", KCONFIG),
            ("maintainers", MAINTAINERS),
            ("get_maintainer", MAINTAINERS),
            ("blame", GIT_BLAME),
            ("bisect", GIT_BISECT),
            ("plan", PLAN),
            ("todo", PLAN),
            ("checkpoint", WORKSPACE_CHECKPOINT),
            ("recipe", RECIPE),
            ("builtin_recipe_list", RECIPE),
            ("recipe_apply", RECIPE),
            ("delete_file", DELETE_FILE),
            ("unlink", DELETE_FILE),
            ("read_file_line", READ_FILE),
            ("ReadFileLine", READ_FILE),
            ("builtin_read_file_line", READ_FILE),
            ("exect_search", EXACT_SEARCH),
            ("view_repo_map", VIEW_REPO_MAP),
            ("custom_http_tool", "custom_http_tool"),
            ("", ""),
            ("tool_name", "tool_name"),
        ] {
            assert_eq!(resolve(name), tool, "{name}");
        }
    }

    /// K-071: the memory tools became one.
    #[test]
    fn old_memory_tools() {
        for name in ["builtin_memory_graph", "builtin_memory_sessions", "builtin_memory_manage", "builtin_memory_learn"] {
            assert_eq!(resolve(name), MEMORY);
            assert!(!ALL.contains(&name));
        }
    }

    #[test]
    fn a_placeholder_is_resolved_by_its_arguments() {
        for (name, args, tool) in [
            ("tool_name", json!({"command": "find . -name Cargo.toml"}), RUN_TERMINAL_COMMAND),
            ("Tool Name", json!({"filepath": "Cargo.toml"}), READ_FILE),
            ("function_name", json!({"filepath": "src/main.rs", "old_string": "a", "new_string": "b"}), EDIT_FILE),
            ("tool_name", json!({"pattern": "**/Cargo.toml"}), GLOB),
            ("tool_name", json!({}), "tool_name"),
        ] {
            assert_eq!(resolve_call(name, args.as_object()), tool);
        }
        assert_eq!(resolve_call("tool_name", None), "tool_name");
    }

    #[test]
    fn unknown_tools_get_advice() {
        let message = unknown_tool_error("read_file_line");
        assert!(message.contains("read_file_line") && message.contains(READ_FILE) && message.contains("startLine"));
    }

    #[test]
    fn max_files_is_clamped() {
        for (configured, limit) in [(None, 1000), (Some(0), 1000), (Some(25), 50), (Some(5000), 5000), (Some(999_999), 20_000)] {
            assert_eq!(view_subdirectory_max_files(configured), limit);
        }
    }
}
