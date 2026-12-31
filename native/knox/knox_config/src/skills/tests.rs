// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::front_matter::quote_colons;
use super::*;
use crate::agent_profile::WorkspaceKind;
use crate::fetch::{Request, Response};
use async_trait::async_trait;
use knox_types::AgentProfile;
use knox_util::crypto::sha256_hex;
use knox_util::testing::{GlobalDir, TempDir};
use std::collections::HashMap;
use std::sync::Mutex;

fn data(text: &str) -> Vec<(String, String)> {
    FrontMatter::parse(text).unwrap().data.into_iter().collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

#[test]
fn front_matter() {
    let parsed = FrontMatter::parse("---\nname: my-skill\ndescription: A test skill\n---\n# Hello\nThis is the body.").unwrap();
    assert_eq!(parsed.data["name"], "my-skill");
    assert_eq!(parsed.content, "# Hello\nThis is the body.");

    let cases: &[(&str, &[(&str, &str)])] = &[
        ("---\nname: \"quoted-skill\"\ndescription: 'single quoted'\n---\nbody", &[("name", "quoted-skill"), ("description", "single quoted")]),
        ("---\n---\nbody content", &[]),
        ("---\n# This is a comment\nname: with-comments\ndescription: Has comments\n---\nbody", &[("name", "with-comments"), ("description", "Has comments")]),
        ("---\r\nname: windows\r\ndescription: Windows line endings\r\n---\r\nBody", &[("name", "windows"), ("description", "Windows line endings")]),
        ("---\nname: c\ndescription: \"Has a colon: in the value\"\n---\nbody", &[("name", "c"), ("description", "Has a colon: in the value")]),
        (
            "---\nname: m\ndescription: >\n  This is a multiline\n  description value\n---\n",
            &[("name", "m"), ("description", "This is a multiline description value\n")],
        ),
        ("---\nname: x\nversion: \"1.0\"\ntags: tools, automation\n---\n", &[("name", "x"), ("version", "1.0"), ("tags", "tools, automation")]),
        // Not valid YAML, but other agents take it.
        ("---\nname: loose\ndescription: Use it: always\n---\n", &[("name", "loose"), ("description", "Use it: always")]),
        ("---\nname: \"broken\ndescription: [a\n---\n", &[("name", "\"broken"), ("description", "[a")]),
        // `String(value)` of other types.
        ("---\nglobs: [a, 1.50, true, null]\nmap: {a: 1}\nempty:\n---\n", &[("globs", "a,1.5,true,"), ("map", "[object Object]"), ("empty", "null")]),
    ];
    for (text, expected) in cases {
        assert_eq!(data(text), pairs(expected), "{text}");
    }
    assert_eq!(FrontMatter::parse("---\n---\nbody content").unwrap().content, "body content");
    for none in ["# Just a markdown file\nNo frontmatter here.", "---\nname: x", "---\njust text\n---\n"] {
        assert_eq!(FrontMatter::parse(none), None, "{none}");
    }
}

#[test]
fn values_with_a_colon_become_blocks() {
    let block = "name: test\ndescription: Has a colon: in value\n# a: b: c\n  indented: x: y\nquoted: \"Already: quoted\"";
    let expected = "name: test\ndescription: |-\n  Has a colon: in value\n# a: b: c\n  indented: x: y\nquoted: \"Already: quoted\"";
    assert_eq!(quote_colons(block), expected);
}

#[test]
fn references() {
    let text =
        "\nUse @./scripts/build.sh to build the project.\nReference @src/config.ts for configuration.\nAlso check @../other/file.txt and @package.json.\n";
    assert_eq!(file_refs(text), ["./scripts/build.sh", "src/config.ts", "../other/file.txt", "package.json"]);
    assert_eq!(file_refs("mail a@b.com-@c `@d` (@e)"), ["c", "e)"]);
    let text = "\nRun !`npm install` to install deps.\nThen execute !`./scripts/deploy.sh --env prod` to deploy.\n";
    assert_eq!(shell_refs(text), ["npm install", "./scripts/deploy.sh --env prod"]);
}

#[test]
fn globs() {
    assert_eq!(parse_globs("src/**/*.{ts,tsx}, *.py"), ["src/**/*.{ts,tsx}", "*.py"]);
    assert_eq!(parse_globs("[\"a/**\", \"b\"]"), ["a/**", "b"]);
    assert_eq!(parse_globs(""), [""; 0]);
    let scoped = |glob: &str| Skill { globs: vec![glob.into()], ..Skill::default() };
    assert!(scoped("**/*.rs").applies_to(&["x/y.rs".into()]));
    assert!(scoped("src/**/*.{ts,tsx}").applies_to(&["src/a/b.tsx".into()]));
    assert!(Skill::default().applies_to(&[]));
}

fn skill(name: &str, description: &str) -> Skill {
    Skill { name: name.into(), description: description.into(), location: format!("/tmp/{name}/SKILL.md").into(), content: "# body".into(), globs: Vec::new() }
}

fn names<'a>(matches: &[SkillMatch<'a>]) -> Vec<&'a str> {
    matches.iter().map(|found| found.skill.name.as_str()).collect()
}

#[test]
fn a_message_finds_skills() {
    let skills = [
        skill("git-commit", "Create conventional commit messages for git"),
        skill("react-refactor", "Refactor React components and hooks"),
        skill("postgres-migrate", "Write Postgres SQL migrations safely"),
    ];
    assert_eq!(names(&rank("Please help me refactor this React component", &skills, 0.18))[0], "react-refactor");
    assert!(rank("what time is lunch today", &skills, 0.3).is_empty());
    let hint = matched_hint(&rank("git commit message please", &skills, 0.1));
    assert_eq!(
        hint,
        "## Suggested Skills\nThese skills look relevant. Load full instructions with builtin_skill when needed:\n- `git-commit`: Create conventional commit messages for git"
    );
    assert!(picked_hint(&skills[1]).contains("request: react-refactor."));
    assert!(no_skill_hint().contains("No skill in the roster appears relevant"));

    let long = skill("long", &format!("\n  {}", "é".repeat(121)));
    assert!(matched_hint(&[SkillMatch { skill: &long, score: 1.0 }]).ends_with(&format!(": {}…", "é".repeat(119))));
}

#[test]
fn a_turn_gets_few_skills() {
    let linux = skill("linux-kernel", "Linux kernel development");
    let react = Skill { globs: vec!["**/*.tsx".into()], ..skill("react-refactor", "Refactor React components") };
    let rust = skill("rust", "Cargo / rustc loop");
    let kbuild = skill("kbuild", "Kbuild / Make / Ninja");
    let commit = skill("git-commit", "Create conventional commit messages for git");

    let active = ["src/App.tsx".to_string()];
    let input = TurnInput { message: "please help", active: &active, ..TurnInput::default() };
    assert_eq!(names(&select_for_turn([&linux, &react, &rust], input)), ["react-refactor"]);

    let active = ["package.json".to_string(), "src/index.ts".to_string()];
    let input = TurnInput { message: "add a React button to the settings card", active: &active, workspace: Some(WorkspaceKind::Node), ..TurnInput::default() };
    let selected = select_for_turn([&linux, &react, &rust, &kbuild], input);
    assert!(selected.len() <= 3 && !names(&selected).contains(&"linux-kernel"));

    let input = TurnInput {
        message: "git commit message please",
        workspace: Some(WorkspaceKind::Kernel),
        profile: Some(AgentProfile::Systems),
        ..TurnInput::default()
    };
    assert_eq!(names(&select_for_turn([&linux, &rust, &kbuild, &commit], input)), ["kbuild", "git-commit"]);
    let input = TurnInput { message: "x", picked: Some("linux-kernel"), workspace: Some(WorkspaceKind::Cargo), ..TurnInput::default() };
    assert_eq!(names(&select_for_turn([&linux, &rust], input)), ["rust", "linux-kernel"]);
}

#[test]
fn shipped_skills() {
    let global = GlobalDir::new();
    let none = Sources { config: SkillsConfig { disable_external_skills: Some(true), ..SkillsConfig::default() }, ..Sources::default() };
    let skills = Skills::load(&none);
    let mut found: Vec<&str> = skills.all().map(|skill| skill.name.as_str()).collect();
    found.sort_unstable();
    assert_eq!(found, ["gdb", "kbuild", "linux-kernel", "qemu", "rust"]);
    let has = |name: &str, text: &str| skills.get(name).unwrap().content.contains(text);
    assert!(has("linux-kernel", "mrproper") && has("qemu", "-s -S") && has("rust", "cargo check"));
    assert_eq!(names(&rank("boot panic in mm", skills.all(), 0.12))[0], "linux-kernel");
    assert_eq!(names(&rank("fix E0502 in src/lib.rs", skills.all(), 0.12))[0], "rust");

    let script = global.path().join("cache/bundled-skills/rust/scripts/pre-commit.sh");
    std::fs::write(&script, "changed").unwrap();
    bundled().unwrap();
    assert!(std::fs::read_to_string(&script).unwrap().starts_with("#!"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755);
    }
}

fn write_skill(folder: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("SKILL.md"), format!("---\nname: {name}\ndescription: About {name}\n---\n{body}")).unwrap();
}

#[test]
fn skills_come_from_many_folders() {
    let (_global, home, work) = (GlobalDir::new(), TempDir::new("home"), TempDir::new("work"));
    let project = work.path().join("repo/packages/app");
    std::fs::create_dir_all(work.path().join("repo/.git")).unwrap();
    write_skill(&work.path().join(".claude/skills/outside"), "outside", "");
    write_skill(&home.path().join(".claude/skills/shared"), "shared", "from home");
    write_skill(&home.path().join("extra/one"), "extra", "");
    write_skill(&work.path().join("repo/.claude/skills/claude"), "claude-compat", "");
    write_skill(&work.path().join("repo/.agents/skills/shared"), "shared", "from project");
    write_skill(&project.join(".opencode/skills/a"), "opencode-compat", "");
    write_skill(&project.join(".opencode/skill/b"), "opencode-singular", "");
    write_skill(&project.join("skills/test"), "test-skill", "Run !`npm test`.");
    write_skill(&project.join("skills/node_modules/no"), "dependency", "");
    write_skill(&project.join("skills/.hidden/no"), "hidden", "");
    std::fs::create_dir_all(project.join("skills/nameless")).unwrap();
    std::fs::write(project.join("skills/nameless/SKILL.md"), "---\ndescription: no name\n---\n").unwrap();
    #[cfg(unix)]
    {
        write_skill(&work.path().join("elsewhere"), "linked", "");
        std::os::unix::fs::symlink(work.path().join("elsewhere"), project.join("skills/link")).unwrap();
        std::os::unix::fs::symlink(project.join("skills"), project.join("skills/loop")).unwrap();
    }

    let found = |config: SkillsConfig| {
        let sources = Sources::new(&[uri::from_path(&project)], Some(config));
        let skills = Skills::load_from(&sources, home.path());
        let shipped = ["gdb", "kbuild", "linux-kernel", "qemu", "rust"];
        let mut names: Vec<String> = skills.all().map(|skill| skill.name.clone()).filter(|name| !shipped.contains(&name.as_str())).collect();
        names.sort();
        (names, skills)
    };
    let (names, skills) = found(SkillsConfig { paths: Some(vec!["~/extra".into(), "missing".into()]), ..SkillsConfig::default() });
    let mut expected = vec!["claude-compat", "extra", "opencode-compat", "opencode-singular", "shared", "test-skill"];
    if cfg!(unix) {
        expected.insert(2, "linked");
    }
    assert_eq!(names, expected);
    assert_eq!(skills.get("shared").unwrap().content, "from project");
    assert_eq!(shell_refs(&skills.get("test-skill").unwrap().content), ["npm test"]);
    let own = found(SkillsConfig { disable_external_skills: Some(true), ..SkillsConfig::default() }).0;
    assert!(own.contains(&"test-skill".to_string()) && !own.contains(&"claude-compat".to_string()));
}

#[test]
fn only_a_change_loads_again() {
    let sources = |dirs: &[&str], path: &str, pin: &str| {
        let pins = [("rust".to_string(), pin.to_string())].into_iter().collect();
        let config = SkillsConfig { paths: Some(vec![path.into()]), pins: Some(pins), ..SkillsConfig::default() };
        Sources { workspace_dirs: dirs.iter().map(PathBuf::from).collect(), config }
    };
    assert_eq!(sources(&["/b", "/a"], "skills", "1"), sources(&["/a", "/b"], "skills", "1"));
    assert_ne!(sources(&["/a"], "skills", "1"), sources(&["/a"], "other", "1"));
    assert_ne!(sources(&["/a"], "skills", "1"), sources(&["/a"], "skills", "2"));
    assert_eq!(Sources::default(), Sources { config: SkillsConfig { disable_external_skills: Some(false), ..Default::default() }, ..Default::default() });
}

#[test]
fn the_tool_lists_the_skills() {
    assert!(tool_description([]).ends_with("No skills are currently available."));
    let skills = [skill("test-skill", "A test skill"), skill("deploy-skill", "Deploy automation")];
    let text = tool_description(&skills);
    assert!(text.contains("tasks (e.g., 'test-skill', 'deploy-skill', ...).\nInvoke"));
    let entry = "  <skill>\n    <name>test-skill</name>\n    <description>A test skill</description>\n    <location>file:///tmp/test-skill/SKILL.md</location>\n  </skill>";
    assert!(text.contains(&format!("<available_skills>\n{entry}\n")));
}

struct Server {
    files: HashMap<String, String>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Fetch for Server {
    async fn fetch(&self, request: Request) -> Result<Response, anyhow::Error> {
        self.asked.lock().unwrap().push(request.url.clone());
        let body = self.files.get(&request.url).cloned();
        Ok(Response { status: if body.is_some() { 200 } else { 404 }, body: body.unwrap_or_default() })
    }
}

#[tokio::test]
async fn remote_skills() {
    let global = GlobalDir::new();
    let text = "---\nname: far\ndescription: From a server\n---\nbody";
    let index = serde_json::json!({ "skills": [
        { "name": "far", "files": ["SKILL.md", "scripts/run.sh", "../../../evil", "missing.md"], "sha256": sha256_hex(text) },
        { "name": "../evil", "files": ["SKILL.md"] },
        { "name": "wrong", "files": ["SKILL.md"] },
        { "name": "no-files" },
    ] });
    let files = [("index.json", index.to_string()), ("far/SKILL.md", text.into()), ("far/scripts/run.sh", "echo".into()), ("wrong/SKILL.md", text.into())];
    let files = files.into_iter().map(|(name, body)| (format!("https://example.com/s/{name}"), body)).collect();
    let server = Server { files, asked: Mutex::default() };
    let pins: IndexMap<String, String> = [("wrong".to_string(), "00".to_string())].into_iter().collect();

    let config = SkillsConfig { urls: Some(vec!["https://example.com/s".into()]), pins: Some(pins.clone()), ..SkillsConfig::default() };
    let mut skills = Skills::default();
    skills.add_remote(&Sources { config, ..Sources::default() }, &server).await;
    assert_eq!(skills.all().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), ["far"]);
    let cache = global.path().join("cache/skills");
    assert!(cache.join("far/scripts/run.sh").exists() && !cache.join("wrong").exists() && !global.path().join("evil").exists());
    assert!(!server.asked.lock().unwrap().iter().any(|url| url.contains("evil")));

    // The cache is used until its hash is wrong.
    server.asked.lock().unwrap().clear();
    std::fs::write(cache.join("far/SKILL.md"), "old").unwrap();
    pull("https://example.com/s/", Some(&pins), &server).await.unwrap();
    assert!(std::fs::read_to_string(cache.join("far/SKILL.md")).unwrap() == text);
    assert!(!server.asked.lock().unwrap().iter().any(|url| url.ends_with("run.sh")));
}
