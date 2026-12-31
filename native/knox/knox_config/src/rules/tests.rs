// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::front_matter::FrontMatter;
use super::report::{FILE_WARN_TOKENS, Kind, Report, State, TOTAL_WARN_TOKENS};
use super::*;
use crate::agent_profile::WorkspaceKind;
use crate::skills::Skill;
use agents_md::Project;
use knox_types::{IdeSettings, PolicyAction, PolicyRule};
use knox_util::fs_ide::FileSystemIde;
use knox_util::oracle::Probe;
use knox_util::testing::{GlobalDir, TempDir};
use std::path::Path;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn front_matter() {
    let (front, body) = front_matter::parse("---\napplyTo: \"**/*.ts\"\npriority: 7\n---\nUse strict TypeScript.\n");
    assert_eq!((front.apply_to, front.priority, body), (Some(strings(&["**/*.ts"])), Some(7), "Use strict TypeScript.\n"));
    let globs = |text: &str| front_matter::parse(text).0.apply_to.unwrap();
    assert_eq!(globs("---\napplyTo:\n  - src/**/*.ts\n  - \"test/**/*.ts\"\n---\nbody\n"), ["src/**/*.ts", "test/**/*.ts"]);
    assert_eq!(globs("---\napplyTo: ['*.py', \"*.go\"]\n---\nx\n"), ["*.py", "*.go"]);
    assert_eq!(globs("---\napplyTo: [*.py, *.go]\n---\nx\n"), ["*.py", "*.go"]);

    let text = "---\nalways:\n  - src/**\n  - npm test*\nask: git *\nnever:\n  - ~/.ssh/**\n  - rm -rf *\npriority: -3x\n---\nbody\n";
    let (front, body) = front_matter::parse(text);
    assert_eq!(front.always, Some(strings(&["src/**", "npm test*"])));
    assert_eq!(front.ask, Some(strings(&["git *"])));
    assert_eq!(front.never, Some(strings(&["~/.ssh/**", "rm -rf *"])));
    assert_eq!((front.priority, body), (Some(-3), "body\n"));
    assert_eq!(front_matter::parse("just content"), (FrontMatter::default(), "just content"));
}

#[test]
fn globs_choose_rules() {
    let applies = |glob: &str, active: &[&str]| globs_apply(&strings(&[glob]), &strings(active));
    assert!(applies("**", &[]) && applies("*", &[]));
    assert!(!applies("**/*.ts", &[]));
    assert!(applies("src/**/*.ts", &["src/util/foo.ts"]) && !applies("src/**/*.ts", &["README.md"]));
    assert!(applies("src/**/*.{ts,tsx}", &["src/a.tsx"]) && !applies("src/**/*.{ts,tsx}", &["src/a.js"]));
    assert!(applies("a.ts", &["../a.ts"]) && !applies("*.ts", &["."]));
    assert_eq!(expand_braces("{a,b}/{c,d}.{x}"), ["a/c.{x}", "a/d.{x}", "b/c.{x}", "b/d.{x}"]);
    assert!(applies("{a,b{c,d}}.ts", &["bd.ts"]) && !applies("{a,b{c,d}}.ts", &["b.ts"]));
    assert!(expand_braces(&"{a,b}".repeat(40)).len() < 300);
}

fn rule(file: &str, apply_to: &str, content: &str) -> RuleFile {
    RuleFile {
        source: RuleSource::Workspace,
        file: file.into(),
        apply_to: strings(&[apply_to]),
        priority: 10,
        content: content.into(),
        policy: None,
        wants_to_allow: Vec::new(),
    }
}

#[test]
fn only_fitting_rules_are_merged() {
    let rules = [rule("global", "**", "global-{os}-{arch}"), rule("ts", "**/*.ts", "typescript"), rule("py", "**/*.py", "python")];
    assert_eq!(merge(&rules, &strings(&["src/a.ts"])), format!("global-{}-{}\n\ntypescript", node_platform(), node_arch()));
    assert_eq!(merge(&rules[1..], &[]), "");
}

#[test]
fn rules_have_a_policy() {
    let text = "---\nnever:\n  - ~/.ssh/**\nalways: npm *\n---\n- always: src/**\n- ask: git *\n";
    let rule = |pattern: &str, action| PolicyRule { pattern: pattern.into(), action };
    let of_user = RuleFile::new(RuleSource::Global, "x".into(), 0, text);
    let policy = of_user.policy.unwrap();
    assert_eq!(policy.paths, Some(vec![rule("~/.ssh/**", PolicyAction::Deny), rule("src/**", PolicyAction::Allow)]));
    assert_eq!(policy.commands, Some(vec![rule("npm *", PolicyAction::Allow), rule("git *", PolicyAction::Ask)]));
    assert_eq!(of_user.wants_to_allow, [""; 0]);
    // A file of the project can only be stricter by itself.
    for source in [RuleSource::Workspace, RuleSource::Folder] {
        let of_project = RuleFile::new(source, "x".into(), 0, text);
        let policy = of_project.policy.unwrap();
        assert_eq!(policy.paths, Some(vec![rule("~/.ssh/**", PolicyAction::Deny)]));
        assert_eq!(policy.commands, Some(vec![rule("git *", PolicyAction::Ask)]));
        assert_eq!(of_project.wants_to_allow, ["npm *", "src/**"]);
    }
    assert_eq!(RuleFile::new(RuleSource::Workspace, "x".into(), 0, "- always: *").policy, None);
    assert_eq!(RuleFile::new(RuleSource::Workspace, "x".into(), 0, "text").policy, None);
}

#[test]
fn folders_and_relative_paths() {
    let folders = |uri: &str, dirs: &[&str]| folders_to_root(uri, &strings(dirs)).into_iter().map(|(folder, _)| folder).collect::<Vec<_>>();
    assert_eq!(folders("file:///repo/src/pkg/a.ts", &["file:///repo"]), ["file:///repo/src/pkg", "file:///repo/src", "file:///repo"]);
    assert_eq!(folders("file:///repo/AGENTS.md", &["file:///repo/"]), ["file:///repo"]);
    assert_eq!(folders("file:///repository/a", &["file:///repo"]), [""; 0]);
    assert_eq!(folders("file:///repo/app/src/a", &["file:///repo", "file:///repo/app"]), ["file:///repo/app/src", "file:///repo/app"]);
    assert_eq!(relative_path("/repo/src/a.ts", &strings(&["/repo"])), "src/a.ts");
    assert_eq!(relative_path("file:///repo/a%20b.ts", &strings(&["file:///repo"])), "a b.ts");
    assert_eq!(relative_path("/other/a.ts", &strings(&["/repo"])), "other/a.ts");
}

fn write(root: &Path, name: &str, text: &str) -> String {
    let file = root.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    uri::from_path(&file)
}

#[tokio::test]
async fn files_are_found_in_order() {
    let (global, app, lib) = (GlobalDir::new(), TempDir::new("app"), TempDir::new("lib"));
    write(global.path(), ".knoxrules", "from home");
    write(global.path(), "rules/style.md", "style");
    write(global.path(), "rules/image.png", "no text");
    for (name, text) in [("CLAUDE.md", "claude"), ("AGENTS.md", "agents"), (".knoxcoder/AGENTS.md", "knox agents"), (".knoxrules", "knox rules")] {
        write(app.path(), name, text);
    }
    write(app.path(), "src/AGENTS.md", "nested");
    write(app.path(), ".cursor/rules/style.mdc", "cursor");
    write(app.path(), ".github/copilot-instructions.md", "copilot");
    write(lib.path(), "AGENTS.md", "lib agents");
    write(lib.path(), "src/AGENTS.md", "lib nested");
    write(lib.path(), "CLAUDE.md", "---\npriority: 99\n---\nlast");
    write(lib.path(), ".knoxrules", "---\npriority: 1\n---\n");
    let open = write(app.path(), "src/main.ts", "");

    let ide = FileSystemIde::new(uri::from_path(app.path())).with_workspace_dir(uri::from_path(lib.path())).with_open_files([open]);
    let contents = async |ide: &FileSystemIde| discover(ide).await.unwrap().into_iter().map(|rule| (rule.content, rule.priority)).collect::<Vec<_>>();
    let expected =
        [("from home", 0), ("style", 5), ("claude", 7), ("agents", 8), ("lib agents", 8), ("knox agents", 9), ("knox rules", 10), ("nested", 13), ("last", 99)];
    assert_eq!(contents(&ide).await, expected.map(|(text, priority)| (text.to_string(), priority)));
    assert_eq!(active_paths(&ide).await, ["src/main.ts"]);

    let settings = IdeSettings { compat_instructions: Some(strings(&["cursor", "copilot", "other"])), ..IdeSettings::default() };
    let compat = contents(&ide.with_settings(settings)).await;
    assert!(compat.contains(&("cursor".into(), 4)) && compat.contains(&("copilot".into(), 5)));
}

#[tokio::test]
async fn instructions_of_a_project() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("project"));
    let ide = FileSystemIde::new(uri::from_path(dir.path()));
    assert_eq!(load(&ide).await.unwrap(), ProjectInstructions::default());
    write(dir.path(), "AGENTS.md", &format!("- never: rm -rf *\n{}", "x".repeat(4 * FILE_WARN_TOKENS)));
    write(dir.path(), "CLAUDE.md", "---\napplyTo: \"*.py\"\nnever: secret/**\n---\nonly for Python");
    let found = load(&ide).await.unwrap();
    assert!(found.system_prompt.unwrap().starts_with("- never: rm -rf *\nxxx"));
    assert_eq!(found.policy.commands.unwrap().len(), 1);
    // The policy also counts while no Python file is open.
    assert_eq!(found.policy.paths.unwrap().len(), 1);
    assert_eq!(found.warnings, ["AGENTS.md is large (~2005 tokens, limit 2000). Trim it or scope it with `applyTo`."]);
}

#[test]
fn a_report_has_costs_in_load_order() {
    let global = RuleFile { source: RuleSource::Global, ..rule("/h/.knoxrules", "**", &"a".repeat(400)) };
    let report = Report::new(&[global, rule("/w/AGENTS.md", "**", &"b".repeat(80))], &[], &[]);
    let entries: Vec<(&str, usize)> = report.entries.iter().map(|entry| (entry.name.as_str(), entry.tokens)).collect();
    assert_eq!(entries, [(".knoxrules", 100), ("AGENTS.md", 20)]);
    assert_eq!((report.loaded_tokens, report.warnings.len()), (120, 0));

    let scoped = [rule("/w/rust.md", "**/*.rs", "rust rules")];
    let state = |active: &[&str]| Report::new(&scoped, &[], &strings(active)).entries[0].state;
    assert_eq!((state(&["src/lib.rs"]), state(&["src/a.ts"]), state(&[])), (State::Loaded, State::ScopedOut, State::ScopedOut));

    let part = "y".repeat(TOTAL_WARN_TOKENS * 3);
    let report = Report::new(&[rule("/a.md", "**", &part), rule("/b.md", "**", &part)], &[], &[]);
    assert!(report.entries[0].is_oversized());
    assert_eq!(report.warnings[2], "Always-on instructions total ~9000 tokens (limit 6000). Scope or trim some of them.");
}

#[tokio::test]
async fn a_report_has_the_allow_rules_of_the_project() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("report"));
    write(dir.path(), "AGENTS.md", "- always: npm *\n- always: a``b`[x](http://y)\n");
    let ide = FileSystemIde::new(uri::from_path(dir.path()));
    let report = async || {
        let rules = discover(&ide).await.unwrap();
        let project_rules = consent::of_projects(&rules, &ide.workspace_dirs().await.unwrap());
        Report { project_rules, ..Report::new(&rules, &[], &[]) }.to_markdown()
    };
    let before = report().await;
    assert!(before.contains("### Allow rules of the project (2)\n") && before.contains("- not answered: ` AGENTS.md: always: npm * `"), "{before}");
    assert!(before.contains("- not answered: ``` AGENTS.md: always: a``b`[x](http://y) ```"), "{before}");
    load(&ide).await.unwrap().project_rules[0].save(consent::Answer::Allow).unwrap();
    assert!(report().await.contains("- allowed: ` AGENTS.md: always: npm * `"));
}

#[test]
fn a_report_has_skills() {
    let skill = |name: &str, location: &str, content: String, globs: &[&str]| Skill {
        name: name.into(),
        description: "Help".into(),
        location: location.into(),
        content,
        globs: strings(globs),
    };
    let skills = [skill("rust", "/h/.knoxcoder/skills/rust/SKILL.md", "z".repeat(800), &["**/*.rs"]), skill("any", "/w/skills/any/SKILL.md", "hi".into(), &[])];
    let report = Report::new(&[], &skills, &strings(&["a.ts"]));
    let [rust, any] = &report.entries[..] else { panic!("two entries") };
    assert_eq!((rust.state, rust.source, rust.kind), (State::ScopedOut, "user", Kind::Skill { body_tokens: 200 }));
    assert_eq!((any.state, any.source), (State::Loaded, "project"));
    assert_eq!(
        report.to_markdown(),
        "## Instructions for this turn\nAlways-on cost: ~27 tokens.\n\n### Rules (0, in load order; later overrides earlier)\nNone found.\n\n### Skills (2)\n\
         - **rust** [user] skipped (scoped out), ~30 tok listed, ~200 on load, scope **/*.rs\n  `/h/.knoxcoder/skills/rust/SKILL.md`\n\
         - **any** [project] loaded, ~27 tok listed, ~1 on load\n  `/w/skills/any/SKILL.md`"
    );
}

#[test]
fn a_new_agents_md() {
    let entries = strings(&["package.json", "tsconfig.json", "src", "tests"]);
    let folders = strings(&["src", "tests", ".git"]);
    let package = r#"{"name":"@x/demo","scripts":{"test":"vitest","build":"tsc"}}"#;
    let probe = Probe { entries: &entries, package_json: Some(package), pyproject: None };
    let text = agents_md::build(Project { name: "demo", probe, folders: &folders, codebase_card: None, has_tests: true });
    let expected = "# @x/demo

Instructions for coding agents working in this repository. Keep this file short;
move long reference material into linked docs.

## Layout

- `src/`
- `tests/`

## Commands

- build: `npm run build` (tsc)
- test: `npm run test` (vitest)
- check after edits: `npx tsc --noEmit` (from tsconfig.json)

## Test

```
npm test --silent
```

## Working rules

- Read a file before editing it. Make the smallest change that solves the task.
- Run the check command above after changes and fix what it reports.
- Add or update a test for behavior you change.
- Do not commit secrets or edit generated files.
";
    assert_eq!(text, expected);
    assert_eq!(agents_md::verify_command(&text), Some("npm test --silent"));

    let entries = strings(&["go.mod", "go.sum", "cmd"]);
    let go = agents_md::build(Project { name: "svc", probe: Probe { entries: &entries, ..Probe::default() }, ..Project::default() });
    assert!(go.contains("## Test\n\n```\ngo test ./...\n```"));
    let empty = agents_md::build(Project { name: "empty", ..Project::default() });
    assert!(empty.contains("TODO: add build and test commands.") && empty.contains("TODO: describe how tests are run"));
}

#[test]
fn a_command_checks_the_work() {
    assert_eq!(agents_md::verify_command("# demo\n\n## Test\n\n```\npnpm test --silent\n```\n"), Some("pnpm test --silent"));
    assert_eq!(agents_md::verify_command("## Verify\n\n```sh\n# all\nmake test\n```\n"), Some("make test"));
    assert_eq!(agents_md::verify_command("## Latest\n\n```\nmake\n```\n"), None);

    let command = |kind, entries: &[&str], package_json| verify::default_command(kind, Probe { entries: &strings(entries), package_json, pyproject: None });
    let node = |lock: &str| command(Some(WorkspaceKind::Node), &["package.json", lock], Some(r#"{"scripts":{"test":"vitest run"}}"#));
    assert_eq!(node("package-lock.json"), Some("npm test --silent"));
    assert_eq!(node("pnpm-lock.yaml"), Some("pnpm test --silent"));
    assert_eq!(node("yarn.lock"), Some("yarn test --silent"));
    assert_eq!(node("bun.lockb"), Some("bun run test --silent"));
    assert_eq!(command(Some(WorkspaceKind::Go), &["go.mod"], None), Some("go test ./..."));
    assert_eq!(command(Some(WorkspaceKind::Editor), &["package.json", "src", "extensions", "product.json"], None), None);
    assert_eq!(command(Some(WorkspaceKind::Python), &["pyproject.toml", "tests"], None), Some("python -m pytest -q"));
}

#[tokio::test]
async fn agents_md_names_the_command() {
    let dir = TempDir::new("verify");
    let ide = FileSystemIde::new(uri::from_path(dir.path()));
    assert_eq!(verify::discover(&ide).await, None);
    write(dir.path(), "package.json", r#"{"scripts":{"test":"vitest"}}"#);
    assert_eq!(verify::discover(&ide).await.as_deref(), Some("npm test --silent"));
    write(dir.path(), "AGENTS.md", "## Test\n\n```\nmake test\n```\n");
    assert_eq!(verify::discover(&ide).await.as_deref(), Some("make test"));
    write(dir.path(), ".knoxcoder/AGENTS.md", "## Test\n\n```\nmake check\n```\n");
    assert_eq!(verify::discover(&ide).await.as_deref(), Some("make check"));
}
