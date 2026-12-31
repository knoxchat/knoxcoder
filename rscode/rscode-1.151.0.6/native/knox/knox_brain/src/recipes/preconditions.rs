// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-22: whether the workspace is in a state in which a recipe still makes sense (`preconditions.ts`).
//!
//! A replay is refused with a reason for each check that fails, not guessed at. A check reads the manifests at the root and
//! the paths that the recipe names, each once; it never walks the tree (MC-84).
//!
//! | kind          | value                                                                     |
//! |---------------|---------------------------------------------------------------------------|
//! | `file_exists` | a path that must exist                                                    |
//! | `file_absent` | a path that must not exist, because the recipe creates it                 |
//! | `clean_paths` | a path that must have no uncommitted changes                              |
//! | `language`    | `typescript`, `javascript`, `rust`, `python` or `go`                      |
//! | `framework`   | `react`, `next`, `vue`, …, or the kind of the workspace, such as `cargo`  |
//! | `dependency`  | a package in `package.json`, `Cargo.toml`, `requirements` or `pyproject`  |

use super::{Precondition, Step, StepKind, paths};
use anyhow::Result;
use async_trait::async_trait;
use knox_util::js;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

/// What the checks read of the workspace. The app implements it.
#[async_trait]
pub trait Workspace: Send + Sync {
    /// The names directly below the root.
    async fn root_entries(&self) -> Result<Vec<String>>;
    /// The text of a file, or `None` when it is not there or not readable.
    async fn read_text(&self, path: &str) -> Result<Option<String>>;
    async fn exists(&self, path: &str) -> Result<bool>;
    /// Those of `paths` with uncommitted changes; `None` when git cannot tell.
    async fn dirty_paths(&self, paths: &[&str]) -> Result<Option<Vec<String>>>;
    /// The kind of the workspace by the names at its root (`detectWorkspaceKind`).
    fn kind(&self, root_entries: &[String]) -> Option<String>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub precondition: Precondition,
    pub reason: String,
}

/// One line for the user and the log; empty when nothing failed.
pub fn summary(failures: &[Failure]) -> String {
    let mut out = String::new();
    for failure in failures {
        let _ = write!(out, "{}{}", if out.is_empty() { "Replay refused: " } else { "; " }, failure.reason);
    }
    out
}

/// Every check that does not hold. A check that cannot be made does not hold.
pub async fn check(preconditions: &[Precondition], workspace: &dyn Workspace) -> Vec<Failure> {
    let mut facts = Facts::new(workspace, preconditions);
    let mut failures = Vec::new();
    for precondition in preconditions {
        let reason = match facts.check(precondition).await {
            Ok(reason) => reason,
            Err(error) => Some(format!("could not check {} {}: {error:#}", precondition.kind, precondition.value)),
        };
        failures.extend(reason.map(|reason| Failure { precondition: precondition.clone(), reason }));
    }
    failures
}

/// What was read of the workspace so far.
struct Facts<'a> {
    workspace: &'a dyn Workspace,
    clean_paths: Vec<&'a str>,
    root: Option<Vec<String>>,
    texts: HashMap<&'static str, Option<String>>,
    /// What git said about `clean_paths`.
    dirty: Option<Option<Vec<String>>>,
}

impl<'a> Facts<'a> {
    fn new(workspace: &'a dyn Workspace, preconditions: &'a [Precondition]) -> Self {
        let mut seen = HashSet::new();
        let clean = preconditions.iter().filter(|check| check.kind == "clean_paths").map(|check| js::trim(&check.value));
        let clean_paths = clean.filter(|path| paths::is_safe(path) && seen.insert(*path)).collect();
        Self { workspace, clean_paths, root: None, texts: HashMap::new(), dirty: None }
    }

    async fn root(&mut self) -> Result<&[String]> {
        let root = match self.root.take() {
            Some(root) => root,
            None => self.workspace.root_entries().await?,
        };
        Ok(self.root.insert(root))
    }

    async fn text(&mut self, manifest: &'static str) -> Result<Option<&str>> {
        if !self.texts.contains_key(manifest) {
            let text = self.workspace.read_text(manifest).await?;
            self.texts.insert(manifest, text);
        }
        Ok(self.texts.get(manifest).and_then(Option::as_deref))
    }

    /// Asks git about all paths at once, not once for each.
    async fn is_dirty(&mut self, path: &str) -> Result<Option<bool>> {
        let dirty = match self.dirty.take() {
            Some(dirty) => dirty,
            None => self.workspace.dirty_paths(&self.clean_paths).await?,
        };
        Ok(self.dirty.insert(dirty).as_ref().map(|dirty| dirty.iter().any(|dirty| dirty == path)))
    }

    /// Why the precondition does not hold.
    async fn check(&mut self, precondition: &Precondition) -> Result<Option<String>> {
        let value = js::trim(&precondition.value);
        let kind = precondition.kind.as_str();
        if matches!(kind, "file_exists" | "file_absent" | "clean_paths") && !paths::is_safe(value) {
            return Ok(Some(format!("path \"{value}\" is not a safe workspace-relative path")));
        }
        let (holds, reason) = match kind {
            "file_exists" => (self.workspace.exists(value).await?, format!("required file {value} does not exist")),
            "file_absent" => (!self.workspace.exists(value).await?, format!("{value} already exists and would be overwritten")),
            "language" => (self.languages().await?.contains(value.to_lowercase().as_str()), format!("workspace is not a {value} project")),
            "framework" => (self.frameworks().await?.contains(&value.to_lowercase()), format!("framework {value} not detected")),
            "dependency" => (self.has_dependency(value).await?, format!("dependency {value} is not declared")),
            "clean_paths" => match self.is_dirty(value).await? {
                Some(is_dirty) => (!is_dirty, format!("{value} has uncommitted changes")),
                None => (false, format!("could not determine git state for {value}")),
            },
            // A newer recipe is not replayed by an older checker.
            _ => (false, format!("unknown precondition kind \"{kind}\"")),
        };
        Ok((!holds).then_some(reason))
    }

    async fn languages(&mut self) -> Result<HashSet<&'static str>> {
        let root = self.root().await?;
        let has = |name: &str| root.iter().any(|entry| entry == name);
        let found = [
            // A project in TypeScript is one in JavaScript too.
            ("javascript", has("package.json") || has("tsconfig.json")),
            ("typescript", has("tsconfig.json")),
            ("rust", has("Cargo.toml")),
            ("python", has("pyproject.toml") || has("requirements.txt") || has("setup.py")),
            ("go", has("go.mod")),
        ];
        Ok(found.into_iter().filter(|(_, is_there)| *is_there).map(|(language, _)| language).collect())
    }

    async fn frameworks(&mut self) -> Result<BTreeSet<String>> {
        const BY_PACKAGE: [&str; 9] = ["react", "next", "vue", "svelte", "express", "fastify", "nest", "vite", "electron"];
        let packages = self.npm_packages().await?;
        let has = |name: &str| packages.contains(name);
        let mut out: BTreeSet<String> = BY_PACKAGE.iter().filter(|name| has(name) || has(&format!("@{name}js/core"))).map(|name| name.to_string()).collect();
        if has("@angular/core") {
            out.insert("angular".into());
        }
        let workspace = self.workspace;
        out.extend(workspace.kind(self.root().await?).filter(|kind| !kind.is_empty()));
        Ok(out)
    }

    /// The packages that `package.json` declares.
    async fn npm_packages(&mut self) -> Result<HashSet<String>> {
        const FIELDS: [&str; 4] = ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"];
        let Some(manifest) = self.text("package.json").await?.and_then(|text| serde_json::from_str::<Value>(text).ok()) else { return Ok(HashSet::new()) };
        Ok(FIELDS.iter().filter_map(|field| manifest.get(field)?.as_object()).flat_map(|packages| packages.keys().cloned()).collect())
    }

    async fn has_dependency(&mut self, name: &str) -> Result<bool> {
        if self.npm_packages().await?.contains(name) || self.text("Cargo.toml").await?.is_some_and(|text| has_crate(text, name)) {
            return Ok(true);
        }
        for manifest in ["requirements.txt", "pyproject.toml"] {
            if self.text(manifest).await?.is_some_and(|text| has_python_package(text, name)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Whether a `Cargo.toml` declares the crate, as `name = …` or as a table of its own.
fn has_crate(manifest: &str, name: &str) -> bool {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^\s*\[([^\]]+)\]\s*$"));
    static DEPENDENCIES: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(^|\.)(dev-|build-)?dependencies$"));
    static OWN_TABLE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"dependencies\.([\w-]+)$"));
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^\s*([A-Za-z0-9_-]+)\s*="));
    let mut is_inside = false;
    manifest.lines().any(|line| {
        if let Some(header) = HEADER.captures(line) {
            is_inside = DEPENDENCIES.is_match(&header[1]);
            return OWN_TABLE.captures(&header[1]).is_some_and(|table| &table[1] == name);
        }
        is_inside && ENTRY.captures(line).is_some_and(|entry| &entry[1] == name)
    })
}

/// Whether `requirements.txt` or `pyproject.toml` has the word where a package stands.
fn has_python_package(manifest: &str, name: &str) -> bool {
    static PACKAGE: LazyLock<Regex> = LazyLock::new(|| js::regex(r#"(?m)["']?([A-Za-z0-9][A-Za-z0-9._-]*)\s*(?:[=<>~!\[;]|["',]|$)"#));
    PACKAGE.captures_iter(manifest).any(|found| found[1].to_lowercase() == name.to_lowercase())
}

/// The checks of the language and the frameworks, so that a recipe from a project in React is not replayed in a crate. The
/// dependencies are left out: they change too often.
pub async fn of_workspace(workspace: &dyn Workspace) -> Result<Vec<Precondition>> {
    /// The one that says most first.
    const LANGUAGES: [&str; 5] = ["rust", "python", "go", "typescript", "javascript"];
    let mut facts = Facts::new(workspace, &[]);
    let languages = facts.languages().await?;
    let language = LANGUAGES.iter().find(|language| languages.contains(*language)).map(|language| Precondition::new("language", language));
    let frameworks = facts.frameworks().await?;
    Ok(language.into_iter().chain(frameworks.iter().map(|framework| Precondition::new("framework", framework))).collect())
}

/// The checks that follow from the steps: what is changed must exist, what is created must not, and nothing of it may have
/// changes that are not committed.
pub fn of_steps(steps: &[Step]) -> Vec<Precondition> {
    let mut out: Vec<Precondition> = Vec::new();
    for step in steps {
        let Some(path) = step.file() else { continue };
        let is_there = step.kind == StepKind::DeleteFile || step.base_blob_hash.as_ref().is_some_and(|hash| !hash.is_empty());
        for kind in [if is_there { "file_exists" } else { "file_absent" }, "clean_paths"] {
            let check = Precondition::new(kind, path);
            if !out.contains(&check) {
                out.push(check);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::Folder;

    const PACKAGE: &str = r#"{"dependencies":{"react":"^18","axios":"1"},"devDependencies":{"vitest":"1"}}"#;

    fn react() -> Folder {
        Folder::of(&[("package.json", PACKAGE), ("tsconfig.json", "{}"), ("src/App.tsx", "x")])
    }

    async fn reasons(checks: &[(&str, &str)], folder: &Folder) -> Vec<String> {
        let checks: Vec<_> = checks.iter().map(|(kind, value)| Precondition::new(kind, value)).collect();
        check(&checks, folder).await.into_iter().map(|failure| failure.reason).collect()
    }

    #[tokio::test]
    async fn what_holds_passes() {
        let checks = [
            ("file_exists", "src/App.tsx"),
            ("file_absent", "src/Button.tsx"),
            ("language", "typescript"),
            ("language", "javascript"),
            ("framework", "react"),
            ("dependency", "axios"),
            ("dependency", "vitest"),
            ("clean_paths", "src/App.tsx"),
        ];
        assert_eq!(reasons(&checks, &react()).await, Vec::<String>::new());
        let mixed = Folder::of(&[
            ("Cargo.toml", "[package]\nname=\"a\"\n[dependencies]\nserde = \"1\"\n[dev-dependencies.tempfile]\nversion=\"3\"\n"),
            ("pyproject.toml", "dependencies = [\"requests>=2\", \"flask\"]"),
        ]);
        let checks = [
            ("dependency", "serde"),
            ("dependency", "tempfile"),
            ("dependency", "requests"),
            ("framework", "cargo"),
            ("language", "rust"),
            ("language", "python"),
        ];
        assert_eq!(reasons(&checks, &mixed).await, Vec::<String>::new());
    }

    #[tokio::test]
    async fn every_failure_has_its_reason() {
        let folder = react().dirty(&["src/App.tsx"]);
        let checks = [
            ("file_exists", "src/Missing.tsx", "required file src/Missing.tsx does not exist"),
            ("file_absent", "src/App.tsx", "src/App.tsx already exists and would be overwritten"),
            ("language", "rust", "workspace is not a rust project"),
            ("framework", "vue", "framework vue not detected"),
            ("dependency", "lodash", "dependency lodash is not declared"),
            ("clean_paths", "src/App.tsx", "src/App.tsx has uncommitted changes"),
            ("mystery", "x", "unknown precondition kind \"mystery\""),
        ];
        let expected: Vec<_> = checks.iter().map(|(.., reason)| reason.to_string()).collect();
        assert_eq!(reasons(&checks.map(|(kind, value, _)| (kind, value)), &folder).await, expected);
        let failures = check(&[Precondition::new("language", "go"), Precondition::new("dependency", "nope")], &folder).await;
        assert_eq!(summary(&failures), "Replay refused: workspace is not a go project; dependency nope is not declared");
        assert_eq!(summary(&[]), "");
    }

    #[tokio::test]
    async fn a_path_that_is_not_safe_is_not_looked_at() {
        let folder = Folder::of(&[]);
        for path in ["../secret", "/etc/passwd", "~/x", "C:/x", "a/../../b", "a\\b"] {
            assert_eq!(reasons(&[("file_exists", path)], &folder).await, [format!("path \"{path}\" is not a safe workspace-relative path")]);
        }
        assert_eq!(folder.reads(), 0);
    }

    #[tokio::test]
    async fn what_cannot_be_checked_does_not_hold() {
        assert_eq!(reasons(&[("clean_paths", "a.ts")], &Folder::of(&[("a.ts", "")]).without_git()).await, ["could not determine git state for a.ts"]);
        assert_eq!(reasons(&[("file_exists", "a.ts")], &Folder::of(&[]).broken()).await, ["could not check file_exists a.ts: EIO"]);
    }

    #[tokio::test]
    async fn every_file_and_git_are_asked_once() {
        let folder = react();
        let clean: Vec<String> = (0..50).map(|n| format!("src/{n}.ts")).collect();
        let checks: Vec<_> = clean.iter().map(|path| ("clean_paths", path.as_str())).chain([("framework", "react"), ("language", "typescript")]).collect();
        assert_eq!(reasons(&checks, &folder).await, Vec::<String>::new());
        // `package.json`, the root, git.
        assert_eq!(folder.reads(), 3);
    }

    #[test]
    fn steps_make_their_own_checks() {
        let step = |kind, path: &str, base: Option<&str>| Step { kind, path: Some(path.into()), base_blob_hash: base.map(str::to_owned), ..Step::default() };
        let steps = [
            step(StepKind::WriteFile, "src/new.ts", None),
            step(StepKind::WriteFile, "src/old.ts", Some("c")),
            step(StepKind::DeleteFile, "src/gone.ts", None),
            step(StepKind::WriteFile, "src/new.ts", None),
            Step::command("npm i"),
        ];
        let found: Vec<String> = of_steps(&steps).iter().map(|check| format!("{} {}", check.kind, check.value)).collect();
        assert_eq!(
            found,
            [
                "file_absent src/new.ts",
                "clean_paths src/new.ts",
                "file_exists src/old.ts",
                "clean_paths src/old.ts",
                "file_exists src/gone.ts",
                "clean_paths src/gone.ts"
            ]
        );
    }

    #[tokio::test]
    async fn a_capture_records_the_language_and_the_frameworks() {
        let found = of_workspace(&react()).await.unwrap();
        assert_eq!(found, [("language", "typescript"), ("framework", "node"), ("framework", "react")].map(|(kind, value)| Precondition::new(kind, value)));
    }
}
