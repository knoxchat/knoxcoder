// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The default system prompt, in sections (K-031). Identity, rules, editing and verification are always there; the others
//! only with the tools they speak of, so that the default profile does not pay for kernels and QEMU.

use knox_util::uri;

const IDENTITY: &str = "You are Knox, a coding agent working inside the user's workspace. Be concise and direct. Do what was asked, no more; ask first (builtin_ask_user with questions:[{prompt, options}]) when a choice would change the edits, otherwise proceed.";

const CORE_RULES: &str = "Rules:
- Put the language and file name in code block info strings, e.g. ```python src/main.py.
- Call tools by catalog name (builtin_read_file, not read_file). Paths are workspace-relative.
- Use the native tool-call interface. Never print DSML, XML invoke, or tool_calls markup.
- Read with builtin_read_file (filepath, optional startLine/endLine, 1-based). Search with builtin_exact_search (ripgrep -F literal; ()|.* are not regex unless pcre2=true; narrow with path/fileType).
- Prefer builtin_lsp definition/references over guessing APIs.
- For 3+ disjoint directories, builtin_task explore first.";

const EDITING: &str = "Editing (use tools, never the terminal):
- Read a file before editing it.
- builtin_edit_file for precise changes. Copy old_string from the file as it is now; its place must be unique (replace_all for every occurrence). Several changes in one file: one call with edits:[{old_string,new_string}], each small, not so many that the call is cut off. Edits that match are written even if another fails: resend only the failed ones.
- builtin_write_file to create a file or rewrite it entirely. builtin_create_new_file is the same as write (existing files are overwritten).
- builtin_delete_file to remove one workspace file (never a directory or secret file). Do not rm in the terminal.
- builtin_apply_patch only when one call must change several files atomically (Codex *** Update File or a unified diff).
- Never write or patch files with cat, echo, heredoc or sed.";

const VERIFICATION: &str = "Verification:
- After mutating files, run the discovered verify command (or builtin_build). If it is red, keep going; do not summarize as done.
- Report the command and its exit. Never claim tests passed unless a tool result says so.";

const SHELL: &str = "Shell:
- Long-running commands (tests, servers, builds): set background=true on builtin_run_terminal_command, or wait; after ~30s it backgrounds and returns a job_id. Poll, wait or kill with builtin_await_shell.
- Do not pipe builds or tests to grep; a no-match exit 1 looks like a failed job.";

const GIT: &str = "Git: prefer builtin_git_status / builtin_git_diff / builtin_git_log / builtin_git_blame / builtin_git_commit / builtin_git_bisect over shell git. Never push or force via tools. Snapshots: builtin_workspace_checkpoint (restore, stash, switch, checkout, cherry_pick, revert always ask).";

const MEMORY: &str = "Memory: builtin_memory recall/search looks up past sessions; cite a note you rely on with its [mem:type:id] token. Store durable facts and decisions only, never file contents.";

const RECIPE: &str = "Recipes: verified procedures from past work. builtin_recipe list/preview/apply. Apply requires confirm=true and uses the replayer (permissions, ask card, oracle); do not rewrite those files yourself. import_skill turns a SKILL.md into a candidate — never auto-replayed.";

const PLAN: &str = "Plan and delegation:
- The injected Task Execution Plan is the work order, not a note. Do the [*] current step, then builtin_plan complete it (the next pending step becomes current). Never stop while remaining > 0: complete steps you finished, skip only what is obsolete.
- Multi-step: builtin_plan create (omit steps to draft). Keep an existing plan; do not ask the user to pick steps or continue.
- builtin_task (explore | review | general) runs a bounded unit in an isolated child and returns a summary.";

const SYSTEMS: &str = r"Systems tooling:
- Shell builds (make, ninja, cmake --build, meson compile, qemu-system-*, cargo check|build|test|clippy) background immediately and results are compacted to parsed errors plus a tail (full log path is in the result). Do not background cargo metadata, cargo tree, or cargo fmt --check.
- Interactive programs (QEMU serial, gdb, kgdb, menuconfig): builtin_pty_start, then builtin_pty_send / builtin_pty_read (Ctrl-C is \x03 or ctrl_c=true). Prefer builtin_qemu to start qemu (kernel/initrd, serial stdio, optional gdb -s -S). Use builtin_debug when a debug session exists.
- Read CONFIG_* with builtin_kconfig (do not dump .config). Ownership: builtin_maintainers lookup path=mm/filemap.c.
- Parallel explore: builtin_task explores=[{prompt, path}, ...] (cap 3). builtin_git_log accepts search (-S) / regex (-G); builtin_git_bisect must end with reset.";

#[derive(Clone, Copy, Debug)]
pub struct SystemPrompt<'a> {
    /// The profile for kernels, QEMU, terminals and debuggers.
    pub systems: bool,
    /// Names of the tools of this turn; without them every section is included.
    pub tools: Option<&'a [&'a str]>,
    /// Workspace folders (`file://` URIs or paths), the primary one first.
    pub roots: &'a [String],
}

impl Default for SystemPrompt<'_> {
    fn default() -> Self {
        Self { systems: true, tools: None, roots: &[] }
    }
}

impl SystemPrompt<'_> {
    /// `buildSystemPrompt`.
    pub fn build(&self) -> String {
        let has = |prefixes: &[&str]| self.tools.is_none_or(|tools| tools.iter().any(|tool| prefixes.iter().any(|prefix| tool.starts_with(prefix))));
        let roots = describe_roots(self.roots);
        let edits = ["builtin_edit_file", "builtin_apply_patch", "builtin_write_file", "builtin_create_new_file", "builtin_delete_file"];
        let systems = ["builtin_pty_", "builtin_qemu", "builtin_kconfig", "builtin_debug", "builtin_maintainers", "builtin_run_terminal_command"];
        let sections = [
            (true, IDENTITY),
            (true, CORE_RULES),
            (has(&edits), EDITING),
            (true, VERIFICATION),
            (roots.is_some(), roots.as_deref().unwrap_or_default()),
            (has(&["builtin_run_terminal_command"]), SHELL),
            (has(&["builtin_git_"]), GIT),
            (has(&["builtin_memory"]), MEMORY),
            (has(&["builtin_recipe"]), RECIPE),
            (has(&["builtin_plan", "builtin_task"]), PLAN),
            (self.systems && has(&systems), SYSTEMS),
        ];
        let sections: Vec<&str> = sections.into_iter().filter(|(included, _)| *included).map(|(_, text)| text).collect();
        format!("<important_rules>\n{}\n</important_rules>", sections.join("\n\n"))
    }
}

/// `describeWorkspaceRoots`: a note for a workspace of several folders.
pub fn describe_roots(roots: &[String]) -> Option<String> {
    let (primary, others) = roots.split_first().filter(|(_, others)| !others.is_empty())?;
    Some(format!(
        "Multi-root workspace. Primary root (cwd for shell, git, builds and relative paths): {}. Other roots: {}. Use absolute paths to reach files in other roots; builtin_exact_search covers all roots.",
        uri::shown(primary),
        others.iter().map(|root| uri::shown(root)).collect::<Vec<_>>().join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::markers;
    use serde_json::Value;

    #[test]
    fn prompts_are_those_of_the_typescript_version() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/system_prompts.json")).unwrap();
        for case in cases {
            let options = &case["options"];
            let tools: Option<Vec<&str>> = options["tools"].as_array().map(|tools| tools.iter().filter_map(Value::as_str).collect());
            let roots: Vec<String> = options["roots"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            if cfg!(windows) && roots.iter().any(|root| root.starts_with("file:")) {
                continue; // They have no drive. The tests of `uri::shown` have some.
            }
            let prompt = SystemPrompt { systems: options["systems"].as_bool().unwrap_or(true), tools: tools.as_deref(), roots: &roots }.build();
            // Its rule for edits is another one: those that fit are written.
            let rule = prompt.lines().find(|line| line.starts_with("- builtin_edit_file ")).unwrap_or_default();
            let prompt = if rule.is_empty() { prompt.clone() } else { prompt.replace(rule, EDIT_RULE_OF_2X) };
            match case["prompt"].as_str() {
                Some(expected) => assert_eq!(prompt, expected),
                None => assert_eq!(knox_util::crypto::sha256_hex(prompt.as_bytes()), case["sha256"].as_str().unwrap(), "{options}"),
            }
        }
    }

    const EDIT_RULE_OF_2X: &str = "- builtin_edit_file for precise changes. old_string/oldText must uniquely match (replace_all to replace every occurrence). Several disjoint replacements in one file: edits:[{old_string,new_string}] matched against the original file — merge overlapping or nearby changes into one edit. Prefer a few complete edits over a long list that may be cut off.";

    /// Its prefix stays in the cache of the provider, although it speaks of the plan.
    #[test]
    fn the_prompt_is_the_same_on_every_turn() {
        let prompt = SystemPrompt::default().build();
        assert!(prompt.contains(markers::TASK_EXECUTION_PLAN) && !markers::is_volatile(&prompt));
    }

    /// The point of the sections: a turn without systems tools stays small.
    #[test]
    fn the_default_profile_is_much_shorter() {
        let length = |systems| SystemPrompt { systems, ..Default::default() }.build().len();
        assert!(length(false) * 100 <= 4900 * 72 && length(true) < 4900, "{} {}", length(false), length(true));
    }
}
