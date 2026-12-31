// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The codebase card (HL-28, RL-09, P1.1, `context/codebaseCard.ts`): a few lines about the project for the first turn, so that the model
//! builds and searches it as people do. It never contains a `.config` or a lock file as such.

use super::cargo_card::{msrv_line, pinned_crates_line, toolchain_channel};
use knox_config::agent_profile::{RUST_VERIFY_COMMAND, WorkspaceKind};
use knox_config::rules::verify::NodePackageManager;
use knox_types::{FileType, Ide};
use knox_util::log::Logger;
use knox_util::{js, uri};
use serde_json::Value;

const LOG: Logger = Logger("CodebaseCard");

const MAX_DIRS: usize = 24;
/// Enough of a kernel's `.config` to find its architecture.
const CONFIG_LINES: usize = 400;
const CONFIG_CHARS: usize = 32_000;

/// The first that is set names the architecture; 64-bit ones also set the option of their 32-bit sibling.
const ARCHITECTURES: [(&str, &str); 11] = [
    ("CONFIG_X86_64=y", "x86_64"),
    ("CONFIG_ARM64=y", "arm64"),
    ("CONFIG_RISCV=y", "riscv"),
    ("CONFIG_LOONGARCH=y", "loongarch"),
    ("CONFIG_PPC64=y", "powerpc"),
    ("CONFIG_SPARC64=y", "sparc"),
    ("CONFIG_S390=y", "s390"),
    ("CONFIG_MIPS=y", "mips"),
    ("CONFIG_ARC=y", "arc"),
    ("CONFIG_X86=y", "x86"),
    ("CONFIG_ARM=y", "arm"),
];

/// The root folder of the project, and the text of its files that the card is made from. A missing file is empty.
#[derive(Default)]
struct Project {
    names: Vec<String>,
    dirs: Vec<String>,
    config: String,
    cargo_toml: String,
    cargo_lock: String,
    toolchain: String,
    has_clippy_toml: bool,
    has_rustfmt_toml: bool,
    package_json: String,
    pyproject: String,
}

/// A table of a TOML file, up to the next one.
fn toml_table<'a>(text: &'a str, header: &str) -> &'a str {
    let headers = re!(r"(?m)^\[([^\]]+)\]\s*$");
    let Some(start) = headers.captures_iter(text).find(|found| found[1].eq_ignore_ascii_case(header)).and_then(|found| found.get(0)) else {
        return "";
    };
    let rest = &text[start.end()..];
    headers.find(rest).map_or(rest, |next| &rest[..next.start()])
}

fn toml_text(table: &str, key: &str) -> Option<String> {
    let mut values = re!(r#"(?m)^\s*([\w-]+)\s*=\s*"([^"]+)""#).captures_iter(table);
    values.find(|value| &value[1] == key).map(|value| value[2].to_string())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Manifest {
    name: Option<String>,
    edition: Option<String>,
    rust_version: Option<String>,
    /// The last part of each path.
    members: Vec<String>,
}

/// `parseCargoManifest`.
fn cargo_manifest(text: &str) -> Manifest {
    let (package, shared) = (toml_table(text, "package"), toml_table(text, "workspace.package"));
    let member = |path: &str| path.replace('\\', "/").trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string();
    let list = re!(r"(?m)^\s*members\s*=\s*\[([^\]]*)\]").captures(toml_table(text, "workspace"));
    let members = list.map(|list| re!(r#""([^"]+)""#).captures_iter(&list[1]).map(|path| member(&path[1])).filter(|name| !name.is_empty()).collect());
    Manifest {
        name: toml_text(package, "name"),
        edition: toml_text(package, "edition").or_else(|| toml_text(shared, "edition")),
        rust_version: toml_text(package, "rust-version").or_else(|| toml_text(shared, "rust-version")),
        members: members.unwrap_or_default(),
    }
}

/// `inferArchFromConfig`.
fn architecture(config: &str) -> Option<&'static str> {
    let config = js::truncate(config, CONFIG_CHARS);
    ARCHITECTURES.into_iter().find(|(option, _)| config.split('\n').any(|line| line.starts_with(option))).map(|(_, name)| name)
}

impl Project {
    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|entry| entry == name)
    }

    fn dirs_line(&self) -> String {
        let dirs: Vec<String> = self.dirs.iter().filter(|dir| !dir.is_empty() && !dir.starts_with('.')).take(MAX_DIRS).map(|dir| format!("{dir}/")).collect();
        format!("Top-level dirs: {}", if dirs.is_empty() { "(unknown)".into() } else { dirs.join(" ") })
    }

    fn cargo_lines(&self) -> Vec<String> {
        let manifest = cargo_manifest(&self.cargo_toml);
        let name = match (&manifest.name, &manifest.edition) {
            (Some(name), Some(edition)) => format!("{name} (edition {edition})"),
            (Some(name), None) => name.clone(),
            (None, Some(edition)) => format!("edition {edition}"),
            (None, None) => "Cargo crate".into(),
        };
        let members = if manifest.members.is_empty() { "none (single crate)".into() } else { manifest.members.join(", ") };
        let has_toolchain = !self.toolchain.is_empty();
        let files = [(has_toolchain, "rust-toolchain.toml"), (self.has_clippy_toml, "clippy.toml"), (self.has_rustfmt_toml, "rustfmt.toml")];
        let files: Vec<&str> = files.into_iter().filter(|(exists, _)| *exists).map(|(_, name)| name).collect();
        let mut lines = vec![
            format!("This workspace looks like a Cargo crate / workspace: {name}."),
            format!("Workspace members: {members}."),
            format!("Toolchain files: {}", if files.is_empty() { "none at repo root".into() } else { files.join(", ") }),
        ];
        lines.extend(msrv_line(manifest.rust_version.as_deref(), toolchain_channel(&self.toolchain).as_deref(), has_toolchain));
        lines.extend([
            pinned_crates_line(&self.cargo_toml, &self.cargo_lock),
            format!("Oracle: builtin_build → `{RUST_VERIFY_COMMAND}`. Do not cargo clean."),
            "Search with builtin_exact_search: fileType rust and path src/ (or a crate member).".into(),
            "Prefer rust-analyzer hover / go-to-definition over guessing method names.".into(),
        ]);
        lines
    }

    fn node_lines(&self) -> Vec<String> {
        // A broken package.json is one without a name and scripts.
        let package: Value = serde_json::from_str(&self.package_json).unwrap_or_default();
        let manager = NodePackageManager::of(&self.names);
        let name = package["name"].as_str().filter(|name| !name.is_empty()).unwrap_or("Node project");
        let scripts = ["test", "lint", "build"].into_iter().filter(|script| package["scripts"][script].is_string());
        let scripts: Vec<String> = scripts.map(|script| format!("{script}: `{}`", manager.run_command(script))).collect();
        let scripts =
            if scripts.is_empty() { "Scripts: none of test/lint/build at package.json root.".into() } else { format!("Scripts: {}.", scripts.join("; ")) };
        vec![
            format!("This workspace looks like a Node/JS app: {name} ({}).", manager.name()),
            scripts,
            self.dirs_line(),
            "Search with builtin_exact_search (narrow path/fileType). Prefer builtin_lsp definition/references before inventing APIs.".into(),
            "Do not dump lockfiles into context.".into(),
        ]
    }

    fn python_lines(&self) -> Vec<String> {
        let tools = [
            ("pytest", self.has("pytest.ini") || re!(r"\[tool\.pytest\b").is_match(&self.pyproject)),
            ("ruff", self.has("ruff.toml") || re!(r"\[tool\.ruff\b").is_match(&self.pyproject)),
            ("mypy", self.has("mypy.ini") || re!(r"\[tool\.mypy\b").is_match(&self.pyproject)),
        ];
        let tools: Vec<&str> = tools.into_iter().filter(|(_, is_used)| *is_used).map(|(tool, _)| tool).collect();
        vec![
            "This workspace looks like a Python project.".into(),
            if tools.is_empty() {
                "Oracle: `python -m pytest -q` if tests exist.".into()
            } else {
                format!("Tools: {}. Oracle: `python -m pytest -q`.", tools.join(", "))
            },
            self.dirs_line(),
            "Search with builtin_exact_search fileType py. Prefer builtin_lsp.".into(),
        ]
    }

    /// `buildCodebaseCard`.
    fn card(&self, kind: WorkspaceKind) -> String {
        let dirs = self.dirs_line();
        let lines: Vec<String> = match kind {
            WorkspaceKind::Cargo => self.cargo_lines(),
            WorkspaceKind::Node => self.node_lines(),
            WorkspaceKind::Python => self.python_lines(),
            WorkspaceKind::Editor => vec![
                "This workspace looks like KnoxCoder (src/vs + extensions/knox).".into(),
                "Build the Knox extension: `gulp compile-extension:knox`. Refresh natives: `gulp compile-extension-knox-native`. Launch: `scripts/code.sh`."
                    .into(),
                dirs,
                "Search with builtin_exact_search path (extensions/knox or src/vs/workbench/contrib/knox) and fileType ts.".into(),
                "Prefer builtin_lsp go-to-definition over guessing. Do not dump lockfiles.".into(),
            ],
            WorkspaceKind::Go => vec![
                "This workspace looks like a Go module (`go.mod`).".into(),
                "Oracle: `go test ./...`. Prefer builtin_lsp for definitions.".into(),
                dirs,
                "Search with builtin_exact_search fileType go.".into(),
            ],
            WorkspaceKind::Cmake => vec![
                "This workspace looks like a CMake project (CMakeLists.txt, not a kernel tree).".into(),
                "Build: `cmake -S . -B build && cmake --build build`. Prefer builtin_build.".into(),
                dirs,
                "Search with builtin_exact_search fileType c / cpp.".into(),
            ],
            WorkspaceKind::Qemu => vec![
                "This workspace looks like QEMU (meson.build + target/accel/hw).".into(),
                "Build: `ninja -C build` or `meson compile -C build`. Prefer builtin_build.".into(),
                dirs,
                "Search with builtin_exact_search path (e.g. target/i386/) and fileType c.".into(),
                "Who owns a path: builtin_maintainers lookup. Do not dump pc-bios/ blobs into context. Use builtin_pty_* for qemu-system serial.".into(),
            ],
            WorkspaceKind::Kernel => vec![
                "This workspace looks like a Linux kernel (Kconfig + Makefile/arch).".into(),
                format!(
                    "Build: `make ARCH={}` (or knoxchat.verifyCommand). Prefer builtin_build. Do not run make mrproper/clean unless asked.",
                    architecture(&self.config).unwrap_or("x86_64")
                ),
                dirs,
                "Search with builtin_exact_search: prefer path (e.g. \"mm/\") and fileType \"c\".".into(),
                "Who owns a path: builtin_maintainers lookup (do not dump MAINTAINERS).".into(),
                "clangd needs compile_commands.json (bear -- make, or scripts/clang-tools). If missing, use tags (`make tags`) or grep.".into(),
            ],
        };
        format!("## Codebase Card\n{}", lines.join("\n"))
    }
}

async fn exists(ide: &dyn Ide, root: &str, name: &str) -> bool {
    let check = async { ide.file_exists(&uri::join(root, &[name])?).await };
    check.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("{name} cannot be looked up: {error}"));
        false
    })
}

/// Empty when the file is missing. The card does without one that cannot be read.
async fn read(ide: &dyn Ide, root: &str, name: &str) -> String {
    let read = async {
        let uri = uri::join(root, &[name])?;
        anyhow::Ok(if ide.file_exists(&uri).await? { ide.read_file(&uri).await? } else { String::new() })
    };
    read.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("{name} cannot be read: {error}"));
        String::new()
    })
}

/// `loadCodebaseCard`: the card of the first workspace folder; `None` when it is no known kind of project. Only the files that this kind
/// needs are read.
pub async fn load(ide: &dyn Ide) -> Option<String> {
    let list = async {
        let Some(root) = ide.workspace_dirs().await?.into_iter().next() else { return anyhow::Ok(None) };
        let entries = ide.list_dir(&root).await?;
        Ok(Some((root, entries)))
    };
    let (root, entries) = list.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("The workspace cannot be listed: {error}"));
        None
    })?;
    let dirs = entries.iter().filter(|(_, kind)| *kind == FileType::Directory).map(|(name, _)| name.clone()).collect();
    let mut project = Project { names: entries.into_iter().map(|(name, _)| name).collect(), dirs, ..Project::default() };
    let kind = WorkspaceKind::detect(&project.names)?;
    match kind {
        WorkspaceKind::Kernel => {
            let config = read(ide, &root, ".config").await;
            project.config = config.split('\n').take(CONFIG_LINES).collect::<Vec<_>>().join("\n");
        }
        WorkspaceKind::Cargo => {
            project.cargo_toml = read(ide, &root, "Cargo.toml").await;
            project.cargo_lock = read(ide, &root, "Cargo.lock").await;
            project.toolchain = read(ide, &root, "rust-toolchain.toml").await;
            if project.toolchain.is_empty() {
                project.toolchain = read(ide, &root, "rust-toolchain").await;
            }
            project.has_clippy_toml = exists(ide, &root, "clippy.toml").await;
            project.has_rustfmt_toml = exists(ide, &root, "rustfmt.toml").await;
        }
        WorkspaceKind::Node => project.package_json = read(ide, &root, "package.json").await,
        WorkspaceKind::Python => project.pyproject = read(ide, &root, "pyproject.toml").await,
        WorkspaceKind::Editor | WorkspaceKind::Go | WorkspaceKind::Cmake | WorkspaceKind::Qemu => {}
    }
    Some(project.card(kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::World;
    use crate::testing::fixture;

    #[tokio::test]
    async fn cards_are_those_of_2_x() {
        let cases = fixture::<Value>("context_cards.json");
        for case in cases["cards"].as_array().unwrap() {
            let card = load(&*World::of_files(&case["files"]).ide()).await;
            assert_eq!(card.unwrap_or_default(), case["card"].as_str().unwrap(), "{}", case["files"]);
        }
    }

    #[test]
    fn manifests() {
        let manifest =
            cargo_manifest("\n[package]\nname = \"demo\"\nedition = \"2024\"\n\n[workspace]\nmembers = [\n  \"crates/alpha\",\n  \"crates/beta\",\n]\n");
        assert_eq!((manifest.name.as_deref(), manifest.edition.as_deref()), (Some("demo"), Some("2024")));
        assert_eq!(manifest.members, ["alpha", "beta"]);
        assert_eq!(architecture("CONFIG_ARM64=y\n"), Some("arm64"));
        assert_eq!(architecture("# comment\n"), None);
    }

    #[tokio::test]
    async fn only_the_files_of_its_kind_are_read() {
        let world = World::of_files(&serde_json::json!({
            "Kconfig": "", "Makefile": "", "arch/x": "", "mm/x": "", ".config": "CONFIG_X86_64=y\n", "Cargo.lock": "", "package.json": ""
        }));
        let ide = world.ide();
        let card = load(&*ide).await.unwrap();
        assert!(card.contains("make ARCH=x86_64") && !card.contains("CONFIG_X86_64"), "{card}");
        assert_eq!(ide.0.read_files(), [".config"]);
    }
}
