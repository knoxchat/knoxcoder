// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tools that are loaded on demand (K-021, `core/tools/deferred.ts`). Every schema goes with every request, which costs tokens and makes
//! small models choose worse. So a core set is sent, and the rest is behind `builtin_tool_search`: the model asks for a tool, and can call
//! it in the next step. The loaded tool needs its permission as ever.

use crate::registry;
use crate::tool::{BUILT_IN_GROUP, Spec};
use knox_config::agent_profile::WorkspaceKind;
use knox_config::tool_names as names;
use knox_types::{ContextItem, Tool};
use knox_util::i18n::language;
use knox_util::js;
use serde_json::{Value, json};

/// Sent with every request.
const CORE: [&str; 20] = [
    names::READ_FILE,
    names::READ_CURRENTLY_OPEN_FILE,
    names::CREATE_NEW_FILE,
    names::EDIT_FILE,
    names::WRITE_FILE,
    names::DELETE_FILE,
    names::APPLY_PATCH,
    names::RUN_TERMINAL_COMMAND,
    names::AWAIT_SHELL,
    names::VIEW_SUBDIRECTORY,
    names::GLOB,
    names::VIEW_REPO_MAP,
    names::EXACT_SEARCH,
    names::PLAN,
    names::ASK_USER,
    names::TASK,
    names::SKILL,
    names::RECIPE,
    names::GIT_STATUS,
    names::GIT_DIFF,
];

/// Also sent for work on a kernel, in QEMU or on a serial line.
const SYSTEMS_CORE: [&str; 9] =
    [names::BUILD, names::PTY_START, names::PTY_SEND, names::PTY_READ, names::QEMU, names::DEBUG, names::KCONFIG, names::MAINTAINERS, names::LSP];

const MAX_FOUND: usize = 6;

/// What the session has use for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Active {
    pub systems: bool,
    /// See [`promotes_lsp`].
    pub lsp: bool,
    /// The brain is on and remembers something (FIX-09). Behind the search, the model almost never found the memory.
    pub memory: bool,
    /// Composite tools can be found; else they are not there at all.
    pub composite: bool,
}

impl Active {
    fn is_core(self, name: &str) -> bool {
        CORE.contains(&name) || (name == names::MEMORY && self.memory) || (name == names::LSP && self.lsp) || (self.systems && SYSTEMS_CORE.contains(&name))
    }
}

/// `shouldPromoteLsp`: a known kind of project has a language server.
pub fn promotes_lsp(kind: Option<WorkspaceKind>, systems: bool) -> bool {
    systems || kind.is_some()
}

/// The tools of a conversation. Searching moves tools from `deferred` to `active`, which the loop sends with the next request.
#[derive(Clone, Debug, Default)]
pub struct ToolSet {
    pub active: Vec<Tool>,
    /// Stays complete, so that a tool that is loaded already is found again.
    pub deferred: Vec<Tool>,
}

impl ToolSet {
    /// `splitDeferredTools`. Tools of the user are never deferred, and nothing is when it would save fewer than two tools.
    pub fn new(tools: Vec<Tool>, use_of: Active) -> Self {
        let tools: Vec<Tool> = tools.into_iter().filter(|tool| tool.name() != names::TOOL_SEARCH).collect();
        let is_deferred = |name: &str| if registry::is_composite(name) { use_of.composite } else { name.starts_with("builtin_") && !use_of.is_core(name) };
        if tools.iter().filter(|tool| is_deferred(tool.name())).count() < 2 {
            return Self { active: tools, deferred: Vec::new() };
        }
        let (deferred, mut active): (Vec<Tool>, Vec<Tool>) = tools.into_iter().partition(|tool| is_deferred(tool.name()));
        active.retain(|tool| !registry::is_composite(tool.name()));
        active.push(search_tool(&deferred));
        Self { active, deferred }
    }

    fn is_active(&self, name: &str) -> bool {
        self.active.iter().any(|tool| tool.name() == name)
    }

    /// `autoloadDeferredTool` (K-064): the model calls a tool that is not loaded, by its name or another one. It is loaded, and the call can
    /// run.
    pub fn autoload(&mut self, name: &str) -> Option<&Tool> {
        let wanted = names::resolve(name);
        let tool = self.deferred.iter().find(|tool| tool.name() == name || (!wanted.is_empty() && tool.name() == wanted))?;
        if !self.is_active(tool.name()) {
            self.active.push(tool.clone());
        }
        Some(tool)
    }

    /// Runs `builtin_tool_search`.
    pub fn search(&mut self, args: &Value) -> Vec<ContextItem> {
        let found: Vec<Tool> = self.find(args).into_iter().cloned().collect();
        let mut lines = Vec::new();
        if found.is_empty() {
            let names: Vec<&str> = self.deferred.iter().map(Tool::name).collect();
            lines.push(format!("No tool matched. Available to load: {}.", names.join(", ")));
        }
        let (already, new): (Vec<Tool>, Vec<Tool>) = found.into_iter().partition(|tool| self.is_active(tool.name()));
        let names = |tools: &[Tool]| tools.iter().map(Tool::name).collect::<Vec<_>>().join(", ");
        if !new.is_empty() {
            lines.push(format!("Loaded: {}. Call them on your next step.", names(&new)));
        }
        if !already.is_empty() {
            lines.push(format!("Already available: {}.", names(&already)));
        }
        self.active.extend(new);
        vec![ContextItem::new("Tool search", "Tool search", lines.join("\n"))]
    }

    /// `searchDeferredTools`: tools with these names, then those with the most words of the query.
    fn find(&self, args: &Value) -> Vec<&Tool> {
        let mut found: Vec<&Tool> = Vec::new();
        let names: Vec<&str> = match &args["names"] {
            Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
            Value::String(name) => vec![name],
            _ => Vec::new(),
        };
        for wanted in names.iter().map(|name| js::trim(name).to_lowercase()) {
            let is_it = |tool: &&Tool| {
                let name = tool.name().to_lowercase();
                name == wanted || name.strip_prefix("builtin_") == Some(&wanted)
            };
            found.extend(self.deferred.iter().find(is_it).filter(|tool| !found.iter().any(|known| known.name() == tool.name())));
        }
        let terms = words(args["query"].as_str().unwrap_or_default());
        let score = |tool: &Tool| {
            let (name, about) = (words(tool.name()), words(first_sentence(tool.function.description.as_deref().unwrap_or_default()).as_str()));
            let of_term = |term: &String| {
                let by_name = if name.contains(term) { 3 } else { 2 * u32::from(name.iter().any(|word| word.starts_with(term.as_str()))) };
                by_name + u32::from(about.contains(term))
            };
            terms.iter().map(of_term).sum::<u32>()
        };
        let mut scored: Vec<(u32, &Tool)> = self.deferred.iter().map(|tool| (score(tool), tool)).filter(|(score, _)| *score > 0).collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        for (_, tool) in scored {
            if !found.iter().any(|known| known.name() == tool.name()) {
                found.push(tool);
            }
        }
        found.truncate(MAX_FOUND);
        found
    }
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| word.len() > 1).map(Into::into).collect()
}

fn first_sentence(text: &str) -> String {
    let line = js::trim(text).lines().next().unwrap_or_default();
    let sentence = re!(r"[.!?](?:\s|$)").find(line).map_or(line, |end| &line[..=end.start()]);
    if js::len(sentence) > 72 { format!("{}...", js::truncate(sentence, 69)) } else { sentence.into() }
}

/// `buildToolSearchTool`.
fn search_tool(deferred: &[Tool]) -> Tool {
    let catalog: Vec<String> =
        deferred.iter().map(|tool| format!("- {}: {}", tool.name(), first_sentence(tool.function.description.as_deref().unwrap_or_default()))).collect();
    let spec = Spec {
        name: names::TOOL_SEARCH,
        titles: ["toolSearchTitle", "toolSearchWants", "toolSearchRuns", "toolSearchRan"],
        readonly: true,
        group: BUILT_IN_GROUP,
        description: format!(
            "Load extra tools that are not in your list yet. Pass exact tool names, or a short keyword query. The matching tools become callable on your next step.\n\nNot loaded yet:\n{}",
            catalog.join("\n")
        )
        .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "names": {"type": "array", "items": {"type": "string"}, "description": "Exact tool names to load."},
                "query": {"type": "string", "description": "Keywords, for example \"git blame\" or \"memory\"."},
            },
        }),
    };
    spec.tool(language())
}

/// `estimateToolSchemaTokens`: what the schemas cost in each request, roughly.
pub fn estimate_tokens(tools: &[Tool]) -> usize {
    tools.iter().map(|tool| serde_json::to_string(&tool.function).map_or(0, |json| js::len(&json))).sum::<usize>().div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::basic_tools;

    fn has(tools: &[Tool], name: &str) -> bool {
        tools.iter().any(|tool| tool.name() == name)
    }

    fn split(use_of: Active) -> ToolSet {
        ToolSet::new(basic_tools(), use_of)
    }

    #[test]
    fn a_core_set_is_sent() {
        let set = split(Active::default());
        for name in [names::READ_FILE, names::EDIT_FILE, names::TOOL_SEARCH, names::GIT_STATUS, names::GIT_DIFF, names::RECIPE] {
            assert!(has(&set.active, name) && !has(&set.deferred, name), "{name}");
        }
        for name in [names::LSP, names::MEMORY, names::GIT_BLAME, names::QEMU] {
            assert!(has(&set.deferred, name) && !has(&set.active, name), "{name}");
        }
        let (all, now) = (estimate_tokens(&basic_tools()), estimate_tokens(&set.active));
        assert!(now * 10 < all * 6 && now < 7000, "{now} of {all} tokens");
    }

    #[test]
    fn the_session_brings_tools_to_the_front() {
        let nothing = Active::default();
        let lsp = split(Active { lsp: true, ..nothing });
        assert!(has(&lsp.active, names::LSP) && !has(&lsp.deferred, names::LSP));
        let systems = split(Active { systems: true, ..nothing });
        assert!([names::QEMU, names::BUILD, names::LSP].iter().all(|name| has(&systems.active, name)));
        assert!(!nothing.is_core(names::MEMORY) && Active { memory: true, ..nothing }.is_core(names::MEMORY));
        assert!(!promotes_lsp(None, false) && promotes_lsp(None, true));
    }

    #[test]
    fn composite_tools_are_found_only_when_they_are_on() {
        let with_composite = || basic_tools().into_iter().chain(registry::COMPOSITE.iter().map(|tool| tool.definition())).collect::<Vec<_>>();
        let hidden = ToolSet::new(with_composite(), Active::default());
        assert!(!hidden.active.iter().chain(&hidden.deferred).any(|tool| registry::is_composite(tool.name())));
        let shown = ToolSet::new(with_composite(), Active { composite: true, ..Active::default() });
        assert!(has(&shown.deferred, "composite_smart_edit"));
    }

    #[test]
    fn tools_of_the_user_are_always_sent() {
        let mut mine = Tool::default();
        mine.function.name = "my_tool".into();
        let tools: Vec<Tool> = basic_tools().into_iter().chain([mine.clone()]).collect();
        assert!(has(&ToolSet::new(tools, Active::default()).active, "my_tool"));
        let few = ToolSet::new(vec![mine, registry::find(names::QEMU).unwrap().definition()], Active::default());
        assert!(few.deferred.is_empty() && has(&few.active, names::QEMU) && !has(&few.active, names::TOOL_SEARCH), "one is not worth a search");
    }

    #[test]
    fn tools_are_found_by_name_and_by_word() {
        let set = split(Active::default());
        let found = |args: Value| set.find(&args).iter().map(|tool| tool.name().to_string()).collect::<Vec<_>>();
        assert_eq!(found(json!({"names": ["git_blame", "builtin_qemu", "git_blame"]})), [names::GIT_BLAME, names::QEMU]);
        assert_eq!(found(json!({"names": " Git_Blame "})), [names::GIT_BLAME]);
        assert_eq!(found(json!({"query": "git blame"}))[0], names::GIT_BLAME);
        assert!(found(json!({"query": "zzzz"})).is_empty() && found(json!({})).is_empty());
    }

    #[test]
    fn found_tools_are_loaded_once() {
        let mut set = split(Active::default());
        let before = set.active.len();
        let mut search = |args: Value| set.search(&args).remove(0).content;
        assert_eq!(search(json!({"names": ["builtin_git_log"]})), "Loaded: builtin_git_log. Call them on your next step.");
        assert_eq!(search(json!({"names": ["builtin_git_log"]})), "Already available: builtin_git_log.");
        assert!(search(json!({"query": "zzzz"})).starts_with("No tool matched. Available to load: builtin_build, "));
        assert_eq!(set.active.len(), before + 1);
    }

    #[test]
    fn a_call_loads_its_tool() {
        let mut set = split(Active::default());
        let before = set.active.len();
        for name in ["git_blame", "builtin_git_blame"] {
            assert_eq!(set.autoload(name).unwrap().name(), names::GIT_BLAME);
        }
        assert!(has(&set.active, names::GIT_BLAME) && set.active.len() == before + 1);
        assert!(set.autoload("not_a_tool").is_none());
    }
}
