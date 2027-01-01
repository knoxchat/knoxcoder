// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! All built-in tools, and which of them a session offers to the model (`core/tools/index.ts`, `catalog.ts`).

use crate::tool::BuiltinTool;
use crate::tools::*;
use knox_config::tool_names as names;
use knox_types::{DebugControlRequest, Ide, Tool};
use std::collections::HashMap;
use std::sync::LazyLock;

/// `allTools`: offered to every agent, in the order the model sees them.
pub static BASIC: &[&dyn BuiltinTool] = &[
    &read_file::ReadFile,
    &create_file::CreateFile,
    &edit_file::EditFile,
    &write_file::WriteFile,
    &delete_file::DeleteFile,
    &apply_patch::ApplyPatch,
    &terminal::RunTerminalCommand,
    &build::Build,
    &await_shell::AwaitShell,
    &pty::PtyStart,
    &pty::PtySend,
    &pty::PtyRead,
    &view_subdirectory::ViewSubdirectory,
    &glob::Glob,
    &view_repo_map::ViewRepoMap,
    &exact_search::ExactSearch,
    &search_web::SearchWeb,
    &fetch_url::FetchUrl,
    &view_diff::ViewDiff,
    &read_open_file::ReadOpenFile,
    &skill::Skill,
    &lsp::Lsp,
    &memory::Memory,
    &recipe::Recipe,
    &task::Task,
    &ask_user::AskUser,
    &git::GitStatus,
    &git::GitDiff,
    &git::GitLog,
    &git::GitBlame,
    &git::GitCommit,
    &git_bisect::GitBisect,
    &qemu::Qemu,
    &kconfig::Kconfig,
    &maintainers::Maintainers,
    &workspace_checkpoint::WorkspaceCheckpoint,
    &plan::Plan,
    &generate_tests::GenerateTests,
];

/// Offered for systems work, or while a debug session runs (HL-46).
static DEBUG: &dyn BuiltinTool = &debug::Debug;

/// Off unless the user turns them on (`experimental.enableCompositeTools`).
pub static COMPOSITE: &[&dyn BuiltinTool] = &[
    &composite::smart_edit::SmartEdit,
    &composite::implement_feature::ImplementFeature,
    &composite::investigate_bug::InvestigateBug,
    &composite::code_review::CodeReview,
    &composite::migrate::Migrate,
    &composite::health_check::HealthCheck,
    &composite::learn_codebase::LearnCodebase,
];

/// Of the Department: `knox_org` offers them to its seats.
pub static ORG: &[&dyn BuiltinTool] = &[&org::OrgTicket, &org::OrgMemo, &org::OrgHandoff, &org::OrgDecision, &org::OrgBoard];

/// Every built-in tool.
pub fn all() -> impl Iterator<Item = &'static dyn BuiltinTool> {
    BASIC.iter().chain([&DEBUG]).chain(COMPOSITE).chain(ORG).copied()
}

/// A tool by its exact name; [`knox_config::tool_names::resolve`] knows the others that models use.
pub fn find(name: &str) -> Option<&'static dyn BuiltinTool> {
    static BY_NAME: LazyLock<HashMap<&str, &dyn BuiltinTool>> = LazyLock::new(|| all().map(|tool| (tool.name(), tool)).collect());
    BY_NAME.get(name).copied()
}

/// The entries of [`BASIC`] on the model's list, with titles in the language of the user.
pub fn basic_tools() -> Vec<Tool> {
    BASIC.iter().map(|tool| tool.definition()).collect()
}

/// `isCompositeToolName`.
pub fn is_composite(name: &str) -> bool {
    name.starts_with("composite_")
}

/// What decides about tools that are not for everyone.
#[derive(Clone, Copy, Debug, Default)]
pub struct Offer {
    /// The agent works on a kernel, a driver or firmware.
    pub systems: bool,
    pub has_debug_session: bool,
    pub composite: bool,
}

impl Offer {
    /// The debugger tells whether a session runs; without one that can be asked, none does.
    pub async fn new(systems: bool, composite: bool, ide: &dyn Ide) -> Self {
        let status = ide.debug_control(DebugControlRequest { op: "status".into(), ..DebugControlRequest::default() }).await;
        Self { systems, composite, has_debug_session: status.is_ok_and(|status| status.session_active == Some(true)) }
    }

    /// `selectAgentTools`: `base` are the tools of the config, those of [`BASIC`] and of MCP servers.
    pub fn select(self, mut base: Vec<Tool>) -> Vec<Tool> {
        base.retain(|tool| tool.name() != names::DEBUG && (self.composite || !is_composite(tool.name())));
        if self.systems || self.has_debug_session {
            base.push(DEBUG.definition());
        }
        if self.composite {
            for tool in COMPOSITE {
                if !base.iter().any(|known| known.name() == tool.name()) {
                    base.push(tool.definition());
                }
            }
        }
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::i18n::Language;
    use serde_json::{Value, json};

    /// `resolveToolTimeoutMs` (HL-14): in seconds, without a wait, with the wait 0, with a minute and with twenty minutes.
    #[test]
    fn time_limits_are_those_of_2x() {
        let own = [
            ("builtin_run_terminal_command", [120; 4]),
            ("builtin_build", [600; 4]),
            ("builtin_await_shell", [610, 600, 600, 1210]),
            ("builtin_pty_send", [15; 4]),
            ("builtin_pty_read", [30, 30, 70, 1210]),
            ("builtin_search_web", [20; 4]),
            ("builtin_task", [600; 4]),
            ("builtin_git_bisect", [600; 4]),
            ("builtin_qemu", [30, 30, 70, 1210]),
        ];
        let calls = [json!({}), json!({"timeout_ms": 0}), json!({"timeout_ms": 60_000}), json!({"timeout": "1200000"})];
        for tool in all() {
            let expected = own.iter().find(|(name, _)| *name == tool.name()).map_or([30; 4], |(_, limits)| *limits);
            let limits = calls.each_ref().map(|call| tool.timeout(call.as_object().unwrap()).map_or(30, |limit| limit.as_secs()));
            assert_eq!(limits, expected, "{}", tool.name());
        }
    }

    /// The definitions of 2.x in English: what models and people see of each tool.
    #[test]
    fn definitions_are_those_of_2x() {
        let expected: Vec<Tool> = serde_json::from_str(include_str!("../fixtures/definitions.json")).unwrap();
        for expected in &expected {
            let tool = find(expected.name()).unwrap_or_else(|| panic!("no {}", expected.name()));
            // It writes the edits that fit, which 2.x did not.
            if tool.name() == names::EDIT_FILE {
                continue;
            }
            let tool = tool.spec().tool(Language::English);
            let text = |tool: &Tool| serde_json::to_string_pretty(tool).unwrap();
            assert_eq!(text(&tool), text(expected));
        }
        assert_eq!(all().count(), expected.len());
        let basic: Vec<&str> = BASIC.iter().map(|tool| tool.name()).collect();
        assert_eq!(basic, expected.iter().map(Tool::name).take(basic.len()).collect::<Vec<_>>(), "in this order");
    }

    #[test]
    fn titles_are_translated() {
        for tool in all() {
            let [en, zh] = [Language::English, Language::Chinese].map(|language| tool.spec().tool(language));
            for text in [&en.display_title, &zh.display_title, &en.group, &zh.group] {
                assert!(!text.is_empty() && !text.ends_with("Title"), "{}: {text}", tool.name());
            }
            assert_ne!(en.is_currently, zh.is_currently, "{}", tool.name());
        }
    }

    /// Providers accept different parts of JSON Schema, and a gateway may hide that it could not read one. These all take.
    fn lint(schema: &Value, path: &str, depth: usize, problems: &mut Vec<String>) {
        const FORBIDDEN: [&str; 9] = ["$ref", "$defs", "definitions", "patternProperties", "if", "then", "else", "not", "allOf"];
        let Some(map) = schema.as_object() else { return problems.push(format!("{path}: not an object")) };
        problems.extend(FORBIDDEN.iter().filter(|key| map.contains_key(**key)).map(|key| format!("{path}: {key}")));
        if depth > 6 {
            return problems.push(format!("{path}: nested too deep"));
        }
        if !["type", "anyOf", "oneOf", "enum"].iter().any(|key| map.contains_key(*key)) {
            problems.push(format!("{path}: no type"));
        }
        if schema["type"] == "array" {
            lint(&schema["items"], &format!("{path}[]"), depth + 1, problems);
        }
        if schema["enum"].as_array().is_some_and(Vec::is_empty) {
            problems.push(format!("{path}: empty enum"));
        }
        let properties = schema["properties"].as_object();
        for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !properties.is_some_and(|properties| properties.contains_key(name)) {
                problems.push(format!("{path}: {name} is required but not declared"));
            }
        }
        for (name, child) in properties.into_iter().flatten() {
            lint(child, &format!("{path}.{name}"), depth + 1, problems);
        }
    }

    #[test]
    fn schemas_suit_every_provider() {
        let mut problems = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tool in all().map(|tool| tool.spec()) {
            assert!(seen.insert(tool.name) && re!(r"^[a-zA-Z0-9_-]{1,64}$").is_match(tool.name), "{}", tool.name);
            if tool.description.trim().len() < 10 || tool.parameters["type"] != "object" {
                problems.push(format!("{}: description or parameters", tool.name));
            }
            lint(&tool.parameters, tool.name, 0, &mut problems);
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn some_tools_are_offered_on_demand() {
        let offered = |offer: Offer| offer.select(basic_tools()).iter().map(|tool| tool.name().to_string()).collect::<Vec<_>>();
        let has = |offer: Offer, name: &str| offered(offer).iter().any(|offered| offered == name);
        let nothing = Offer::default();
        assert_eq!(offered(nothing).len(), BASIC.len());
        assert!(!has(nothing, names::DEBUG) && has(Offer { systems: true, ..nothing }, names::DEBUG));
        assert!(has(Offer { has_debug_session: true, ..nothing }, names::DEBUG));
        let composite = Offer { composite: true, ..nothing };
        assert!(!has(nothing, "composite_smart_edit") && has(composite, "composite_smart_edit"));
        assert_eq!(composite.select(composite.select(basic_tools())).len(), BASIC.len() + COMPOSITE.len(), "each once");
    }

    #[test]
    fn one_memory_tool() {
        for legacy in ["builtin_memory_graph", "builtin_memory_sessions", "builtin_memory_manage", "builtin_memory_learn"] {
            assert!(find(legacy).is_none());
        }
        let spec = find(names::MEMORY).unwrap().spec();
        let actions: Vec<&str> = spec.parameters["properties"]["action"]["enum"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(actions.len() <= 12 && spec.description.len() < 1500);
        for action in ["attribute", "archive", "delete"] {
            assert!(actions.contains(&action), "{action}");
        }
        for banned in ["heal", "five_tier_consolidate", "get_cache_stats", "root_cause_analysis", "restore", "rollback_checkpoint", "create_checkpoint"] {
            assert!(!actions.contains(&banned) && !spec.description.contains(banned), "{banned}");
        }
        assert_eq!(spec.parameters["properties"]["helpful"]["type"], "boolean");
    }
}
