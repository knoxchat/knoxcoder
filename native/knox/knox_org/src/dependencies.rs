// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A new or upgraded dependency gets a license check, an audit when a tool is there, and a review by security (ORG-101).
//!
//! - The changes are the manifest lines of the patch; a removed and an added line of one name are an upgrade.
//! - Licenses come from files on this machine. One that is not found is "unknown", never "allowed".
//! - `cargo audit --no-fetch` reads a local database. `npm audit` asks the registry, so it runs only when `org.yaml` allows it.
//!   What did not run is "not audited", never clean.
//!
//! A denied license and a high advisory become findings that block; an unknown license is a small one that a person weighs.

use crate::ports::CommandRunner;
use crate::types::{Finding, Severity};
use async_trait::async_trait;
use knox_config::policy::{self, PolicyInput};
use knox_config::tool_names::RUN_TERMINAL_COMMAND;
use knox_util::js;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

crate::types::texts! {
    Ecosystem { Npm = "npm", Cargo = "cargo", Go = "go", Pip = "pip" }
    LicenseVerdict { Allowed = "allowed", Denied = "denied", Unknown = "unknown" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyChange {
    pub ecosystem: Ecosystem,
    pub manifest: String,
    pub name: String,
    /// The version before; `None` for a new dependency.
    pub from: Option<String>,
    pub to: String,
}

impl DependencyChange {
    fn describe(&self) -> String {
        let from = self.from.as_ref().map(|from| format!("{from} → ")).unwrap_or_default();
        format!("{} {from}{}", self.name, self.to)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyPolicy {
    /// SPDX ids; one that ends in `*` is a prefix.
    pub allow_licenses: Vec<String>,
    pub deny_licenses: Vec<String>,
    pub audit_npm: bool,
    pub audit_cargo: bool,
}

impl Default for DependencyPolicy {
    /// Permissive licenses. A person must allow copyleft ones.
    fn default() -> Self {
        let allowed = [
            "MIT",
            "MIT-0",
            "ISC",
            "BSD-2-Clause",
            "BSD-3-Clause",
            "0BSD",
            "Apache-2.0",
            "Unlicense",
            "CC0-1.0",
            "Zlib",
            "BlueOak-1.0.0",
            "Python-2.0",
            "Unicode-3.0",
            "Unicode-DFS-2016",
        ];
        let denied = ["AGPL-*", "SSPL-*", "BUSL-*", "Elastic-*", "Commons-Clause", "UNLICENSED"];
        Self { allow_licenses: allowed.map(str::to_string).into(), deny_licenses: denied.map(str::to_string).into(), audit_npm: false, audit_cargo: true }
    }
}

// The changes in a patch

fn ecosystem_of(file: &str) -> Option<Ecosystem> {
    let name = file.rsplit('/').next().unwrap_or(file).to_lowercase();
    match name.as_str() {
        "package.json" => Some(Ecosystem::Npm),
        "cargo.toml" => Some(Ecosystem::Cargo),
        "go.mod" => Some(Ecosystem::Go),
        "pyproject.toml" => Some(Ecosystem::Pip),
        _ => (name.starts_with("requirements") && name.ends_with(".txt")).then_some(Ecosystem::Pip),
    }
}

/// Keys of a manifest whose value looks like a version.
fn is_metadata(name: &str) -> bool {
    const KEYS: &[&str] = &[
        "version",
        "edition",
        "rust-version",
        "name",
        "description",
        "license",
        "authors",
        "readme",
        "homepage",
        "repository",
        "go",
        "toolchain",
        "requires-python",
        "python",
    ];
    KEYS.contains(&name)
}

/// The name and the version in a manifest line.
fn parse_line(ecosystem: Ecosystem, line: &str) -> Option<(String, String)> {
    let line = js::trim(line);
    let line = line.strip_suffix(',').unwrap_or(line);
    let is_version = |version: &str| re!(r"^[~^<>=*]?\s*(?:\d|workspace:|npm:|git|https?:|file:|latest)").is_match(version);
    let (found, versions) = match ecosystem {
        Ecosystem::Npm => (re!(r#"^"((?:@[\w.-]+\/)?[\w.-]+)"\s*:\s*"([^"]+)"$"#).captures(line)?, 2..3),
        Ecosystem::Cargo => {
            let pattern = re!(r#"^([\w-]+)\s*=\s*(?:"([^"]+)"|\{.*?\bversion\s*=\s*"([^"]+)".*\}|\{.*\b(?:git|path)\s*=\s*"([^"]+)".*\})$"#);
            (pattern.captures(line)?, 2..5)
        }
        Ecosystem::Go => (re!(r"^(?:require\s+)?([\w.-]+\.[\w.-]+\/[\w./-]+)\s+(v[\w.+-]+)").captures(line)?, 2..3),
        Ecosystem::Pip => (re!(r#"^"?([A-Za-z0-9][\w.-]*)\s*(?:\[[\w,.-]+\])?\s*((?:==|>=|<=|~=|!=|>|<)\s*[\w.*+-]+)"#).captures(line)?, 2..3),
    };
    let name = found.get(1)?.as_str();
    let version = versions.filter_map(|group| found.get(group)).next()?.as_str();
    let is_dependency = match ecosystem {
        Ecosystem::Npm => is_version(version),
        Ecosystem::Cargo => !is_metadata(name),
        Ecosystem::Go => true,
        Ecosystem::Pip => !is_metadata(&name.to_lowercase()),
    };
    is_dependency.then(|| (name.to_string(), if ecosystem == Ecosystem::Pip { version.split(js::is_space).collect() } else { version.to_string() }))
}

/// Whether a line is in a list of dependencies; `Unknown` when the header is outside the hunk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Dependencies,
    Other,
    Unknown,
}

struct ManifestLine<'a> {
    sign: char,
    text: &'a str,
    section: Section,
}

fn section_of(is_dependencies: bool) -> Section {
    if is_dependencies { Section::Dependencies } else { Section::Other }
}

/// The section that begins or ends at this line.
fn header(ecosystem: Ecosystem, text: &str) -> Option<Section> {
    match ecosystem {
        Ecosystem::Npm => {
            if let Some(open) = re!(r#"^\s*"([^"]+)"\s*:\s*\{\s*$"#).captures(text) {
                let is_list = re!(r"^(?:dependencies|devDependencies|peerDependencies|optionalDependencies|bundleDependencies|bundledDependencies)$");
                return Some(section_of(is_list.is_match(&open[1])));
            }
            re!(r"^\s*\},?\s*$").is_match(text).then_some(Section::Other)
        }
        Ecosystem::Cargo | Ecosystem::Pip => {
            let name = re!(r"^\s*\[+([^\]]+)\]+\s*$").captures(text)?;
            let of_cargo = re!(r"^(?:(?:target\..+\.)?(?:dependencies|dev-dependencies|build-dependencies)(?:\..+)?|workspace\.dependencies)$");
            let of_pip = re!(r"^(?:project|project\.optional-dependencies|tool\.poetry\.(?:dev-)?dependencies|tool\.poetry\.group\..+\.dependencies)$");
            Some(section_of(if ecosystem == Ecosystem::Cargo { of_cargo } else { of_pip }.is_match(js::trim(&name[1]))))
        }
        Ecosystem::Go => None,
    }
}

/// The lines of each manifest in the patch.
fn manifest_lines(patch: &str) -> indexmap::IndexMap<&str, (Ecosystem, Vec<ManifestLine<'_>>)> {
    let mut manifests = indexmap::IndexMap::new();
    let mut current: Option<(&str, Ecosystem)> = None;
    let mut old_file = None;
    let mut section = Section::Unknown;
    let name_of = |target: &'_ str| js::trim(target) == "/dev/null";
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            (current, old_file) = (None, None);
        } else if let Some(source) = line.strip_prefix("--- ") {
            old_file = (!name_of(source)).then(|| js::trim(source)).map(|source| source.strip_prefix("a/").unwrap_or(source));
        } else if let Some(target) = line.strip_prefix("+++ ") {
            let file = if name_of(target) { old_file } else { Some(js::trim(target)).map(|target| target.strip_prefix("b/").unwrap_or(target)) };
            current = file.and_then(|file| Some((file, ecosystem_of(file)?)));
            section = Section::Unknown;
        } else if line.starts_with("@@") {
            section = Section::Unknown;
        } else if let Some((file, ecosystem)) = current {
            let (sign, text) = match line.chars().next() {
                Some(sign @ ('+' | '-' | ' ')) => (sign, &line[1..]),
                _ => (' ', line),
            };
            match header(ecosystem, text) {
                Some(next) => section = next,
                None => manifests.entry(file).or_insert_with(|| (ecosystem, Vec::new())).1.push(ManifestLine { sign, text, section }),
            }
        }
    }
    manifests
}

pub fn dependency_changes(patch: &str) -> Vec<DependencyChange> {
    let mut changes = Vec::new();
    for (file, (ecosystem, lines)) in manifest_lines(patch) {
        // The others have no sections.
        let has_sections = !(ecosystem == Ecosystem::Go || (ecosystem == Ecosystem::Pip && !file.to_lowercase().ends_with(".toml")));
        let of_sign = |sign: char| {
            let is_counted = move |line: &&ManifestLine| line.sign == sign && (line.section != Section::Other || !has_sections);
            lines.iter().filter(is_counted).filter_map(move |line| Some((parse_line(ecosystem, line.text)?, line.section)))
        };
        let before: HashMap<String, String> = of_sign('-').map(|(dependency, _)| dependency).collect();
        for ((name, to), section) in of_sign('+') {
            let from = before.get(&name).cloned();
            // Moved, or a key of the manifest itself.
            if from.as_ref() == Some(&to) || (section == Section::Unknown && is_metadata(&name.to_lowercase())) {
                continue;
            }
            changes.push(DependencyChange { ecosystem, manifest: file.into(), name, from, to });
        }
    }
    changes.sort_by(|a, b| js::locale_compare(&a.manifest, &b.manifest).then_with(|| js::locale_compare(&a.name, &b.name)));
    changes
}

// Licenses

impl DependencyPolicy {
    fn verdict_of_id(&self, id: &str) -> LicenseVerdict {
        let id = id.strip_suffix('+').unwrap_or(id);
        let id = re!(r"(?i)\s+WITH\s+.*$").replace(id, "");
        let id = js::trim(&id).to_lowercase();
        let is_on = |list: &[String]| {
            list.iter().any(|pattern| match pattern.to_lowercase().strip_suffix('*') {
                Some(prefix) => id.starts_with(prefix),
                None => id == pattern.to_lowercase(),
            })
        };
        if is_on(&self.deny_licenses) {
            LicenseVerdict::Denied
        } else if is_on(&self.allow_licenses) {
            LicenseVerdict::Allowed
        } else {
            LicenseVerdict::Unknown
        }
    }

    /// Judges an SPDX expression. `AND` needs every part, and one denied part denies; `OR` needs one allowed branch, and is denied
    /// only when every branch is. Parentheses are ignored.
    pub fn verdict(&self, expression: Option<&str>) -> LicenseVerdict {
        use LicenseVerdict::{Allowed, Denied, Unknown};
        let expression = expression.unwrap_or_default().replace(['(', ')'], " ");
        let expression = js::trim(&expression);
        if expression.is_empty() {
            return Unknown;
        }
        let of_branch = |branch: &str| {
            let parts: Vec<LicenseVerdict> = re!(r"(?i)\s+AND\s+").split(branch).map(|id| self.verdict_of_id(id)).collect();
            if parts.contains(&Denied) {
                Denied
            } else if parts.iter().all(|part| *part == Allowed) {
                Allowed
            } else {
                Unknown
            }
        };
        let branches: Vec<LicenseVerdict> = re!(r"(?i)\s+OR\s+|\s*\/\s*").split(expression).map(of_branch).collect();
        if branches.contains(&Allowed) {
            Allowed
        } else if branches.iter().all(|branch| *branch == Denied) {
            Denied
        } else {
            Unknown
        }
    }
}

fn npm_license(package: &Path) -> Option<String> {
    let package: Value = serde_json::from_str(&fs::read_to_string(package.join("package.json")).ok()?).ok()?;
    if let Some(license) = package["license"].as_str().or(package["license"]["type"].as_str()) {
        return Some(license.into());
    }
    let kinds: Vec<&str> = package["licenses"].as_array()?.iter().filter_map(|license| license["type"].as_str()).collect();
    (!kinds.is_empty()).then(|| kinds.join(" OR "))
}

fn cargo_license(name: &str, version: &str) -> Option<String> {
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(knox_config::policy::paths::home_dir()).join(".cargo")))?;
    let wanted = format!("{name}-{}", version.trim_start_matches(['=', '^', '~']));
    for index in fs::read_dir(home.join("registry/src")).ok()?.flatten() {
        let Ok(entries) = fs::read_dir(index.path()) else { continue };
        let mut folders: Vec<String> =
            entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter(|dir| dir.starts_with(&wanted)).collect();
        folders.sort_by(|a, b| (*b == wanted).cmp(&(*a == wanted)).then_with(|| js::compare(b, a)));
        let manifest = folders.first().and_then(|folder| fs::read_to_string(index.path().join(folder).join("Cargo.toml")).ok());
        if let Some(license) = manifest.and_then(|text| Some(re!(r#"(?m)^\s*license\s*=\s*"([^"]+)""#).captures(&text)?[1].to_string())) {
            return Some(license);
        }
    }
    None
}

/// The license of a dependency from the files on this machine.
pub fn local_license(root: &Path, change: &DependencyChange) -> Option<String> {
    match change.ecosystem {
        Ecosystem::Npm => {
            let beside = root.join(&change.manifest).parent()?.join("node_modules").join(&change.name);
            npm_license(&beside).or_else(|| npm_license(&root.join("node_modules").join(&change.name)))
        }
        Ecosystem::Cargo => cargo_license(&change.name, &change.to),
        Ecosystem::Go | Ecosystem::Pip => None,
    }
}

// Audits

/// How many advisories an audit found (`AuditSummary`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuditCounts {
    pub critical: i64,
    pub high: i64,
    pub moderate: i64,
    pub low: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvidence {
    /// `npm audit` or `cargo audit`.
    pub tool: &'static str,
    pub command: &'static str,
    /// `None`: not audited, which is never clean.
    pub counts: Option<AuditCounts>,
    pub note: String,
}

#[async_trait]
pub trait DependencyAuditor: Send + Sync {
    async fn audit(&self, root: &Path, ecosystems: &BTreeSet<Ecosystem>, policy: &DependencyPolicy) -> Vec<AuditEvidence>;
}

fn npm_counts(report: &Value) -> Option<AuditCounts> {
    let found = report["metadata"]["vulnerabilities"].as_object()?;
    let count = |level: &str| found.get(level).and_then(Value::as_i64).unwrap_or_default();
    Some(AuditCounts { critical: count("critical"), high: count("high"), moderate: count("moderate"), low: count("low") })
}

/// RustSec lists vulnerabilities and not notes, so each of them counts as high.
fn cargo_counts(report: &Value) -> Option<AuditCounts> {
    Some(AuditCounts { high: report["vulnerabilities"]["count"].as_i64()?, ..AuditCounts::default() })
}

/// Runs the audit tools as commands that the policy allows.
pub struct CommandAuditor {
    pub runner: Arc<dyn CommandRunner>,
    pub timeout: Duration,
}

impl CommandAuditor {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner, timeout: Duration::from_secs(5 * 60) }
    }

    async fn run(&self, tool: &'static str, command: &'static str, root: &Path, read: fn(&Value) -> Option<AuditCounts>) -> AuditEvidence {
        let dir = root.to_string_lossy().into_owned();
        let args = json!({"command": command, "cwd": dir});
        let input = PolicyInput { tool_name: RUN_TERMINAL_COMMAND, args: Some(&args), workspace_dirs: &[dir], ..PolicyInput::default() };
        let decision = policy::evaluate(&input);
        if decision.is_denied() {
            return AuditEvidence { tool, command, counts: None, note: format!("refused by policy: {}", decision.reason) };
        }
        let output = self.runner.run(command, root, self.timeout).await.output;
        // The tools print notes around the report.
        let report = output.find('{').zip(output.rfind('}')).and_then(|(start, end)| serde_json::from_str(output.get(start..=end)?).ok());
        let counts = report.as_ref().and_then(read);
        let note = if counts.is_some() { "ran" } else { "did not run or printed no report (tool missing?)" };
        AuditEvidence { tool, command, counts, note: note.into() }
    }
}

#[async_trait]
impl DependencyAuditor for CommandAuditor {
    async fn audit(&self, root: &Path, ecosystems: &BTreeSet<Ecosystem>, policy: &DependencyPolicy) -> Vec<AuditEvidence> {
        let skipped = |tool, command, note: &str| AuditEvidence { tool, command, counts: None, note: note.into() };
        let mut audits = Vec::new();
        if ecosystems.contains(&Ecosystem::Npm) {
            let (tool, command) = ("npm audit", "npm audit --json");
            audits.push(if policy.audit_npm {
                self.run(tool, command, root, npm_counts).await
            } else {
                skipped(tool, command, "not run: it contacts the registry; set dependencies.audit.npm: true in org.yaml to allow it")
            });
        }
        if ecosystems.contains(&Ecosystem::Cargo) {
            let (tool, command) = ("cargo audit", "cargo audit --no-fetch --json");
            audits.push(if policy.audit_cargo { self.run(tool, command, root, cargo_counts).await } else { skipped(tool, command, "disabled in org.yaml") });
        }
        audits
    }
}

// Evidence and findings

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseEvidence {
    pub change: DependencyChange,
    /// `None`: not found on this machine.
    pub license: Option<String>,
    pub verdict: LicenseVerdict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyEvidence {
    /// In the order of the changes; there is at least one.
    pub licenses: Vec<LicenseEvidence>,
    pub audits: Vec<AuditEvidence>,
}

/// What is known about the dependencies of a patch; `None` when it changes none.
pub async fn gather_evidence(
    root: &Path,
    patch: &str,
    policy: &DependencyPolicy,
    auditor: Option<&dyn DependencyAuditor>,
    license_of: impl Fn(&Path, &DependencyChange) -> Option<String>,
) -> Option<DependencyEvidence> {
    let changes = dependency_changes(patch);
    if changes.is_empty() {
        return None;
    }
    let ecosystems: BTreeSet<Ecosystem> = changes.iter().map(|change| change.ecosystem).collect();
    let judge = |change: DependencyChange| {
        let license = license_of(root, &change).filter(|license| !license.is_empty());
        LicenseEvidence { verdict: policy.verdict(license.as_deref()), license, change }
    };
    let licenses = changes.into_iter().map(judge).collect();
    let audits = match auditor {
        Some(auditor) => auditor.audit(root, &ecosystems, policy).await,
        None => Vec::new(),
    };
    Some(DependencyEvidence { licenses, audits })
}

impl DependencyEvidence {
    /// What the review of security starts from.
    pub fn findings(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        for LicenseEvidence { change, license, verdict } in &self.licenses {
            let (severity, problem) = match (verdict, license) {
                (LicenseVerdict::Allowed, _) => continue,
                (LicenseVerdict::Denied, license) => {
                    (Severity::Blocker, format!("license {} is on the org's deny list", license.as_deref().unwrap_or_default()))
                }
                (LicenseVerdict::Unknown, Some(license)) => (Severity::Minor, format!("license {license} is not on the allow list; confirm it before landing")),
                (LicenseVerdict::Unknown, None) => (Severity::Minor, "license could not be read locally; confirm it before landing".into()),
            };
            findings.push(Finding { file: change.manifest.clone(), line: None, severity, message: format!("{}: {problem}", change.describe()) });
        }
        for AuditEvidence { tool, counts, .. } in &self.audits {
            let Some(AuditCounts { critical, high, .. }) = counts.filter(|counts| counts.critical + counts.high > 0) else { continue };
            let ecosystem = if *tool == "npm audit" { Ecosystem::Npm } else { Ecosystem::Cargo };
            let evidence = self.licenses.iter().find(|evidence| evidence.change.ecosystem == ecosystem).or(self.licenses.first());
            let file = evidence.map(|evidence| evidence.change.manifest.clone()).unwrap_or_default();
            findings.push(Finding { file, line: None, severity: Severity::Blocker, message: format!("{tool}: {critical} critical, {high} high advisories") });
        }
        findings
    }
}

impl std::fmt::Display for DependencyEvidence {
    /// The section of the reviewer's prompt.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Changes:")?;
        for LicenseEvidence { change, .. } in &self.licenses {
            let kind = if change.from.is_some() { "upgraded" } else { "added" };
            write!(f, "\n- [{}] {}: {kind} {}", change.ecosystem, change.manifest, change.describe())?;
        }
        write!(f, "\n\nLicenses (local files only):")?;
        for LicenseEvidence { change, license, verdict } in &self.licenses {
            write!(f, "\n- {}: {} → {verdict}", change.name, license.as_deref().unwrap_or("not found locally"))?;
        }
        write!(f, "\n\nAudits:")?;
        for AuditEvidence { tool, counts, note, .. } in &self.audits {
            match counts {
                Some(AuditCounts { critical, high, moderate, low }) => {
                    write!(f, "\n- {tool}: {critical} critical, {high} high, {moderate} moderate, {low} low")?
                }
                None => write!(f, "\n- {tool}: not audited ({note})")?,
            }
        }
        if self.audits.is_empty() { write!(f, "\n- none available (not audited)") } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch;
    use crate::ports::CommandRun;
    use knox_util::testing::TempDir;
    use parking_lot::Mutex;

    fn described(patch: &str) -> Vec<String> {
        let describe = |change: &DependencyChange| {
            let DependencyChange { ecosystem, manifest, name, from, to } = change;
            format!("{ecosystem} {manifest} {name} {} {to}", from.as_deref().unwrap_or("-"))
        };
        dependency_changes(patch).iter().map(describe).collect()
    }

    #[test]
    fn a_patch_tells_new_and_upgraded_dependencies() {
        let added = &["    \"left-pad\": \"^1.3.0\",", "    \"zod\": \"^4.1.0\",", "    \"chalk\": \"^5.0.0\"", "  \"version\": \"2.0.0\","];
        let patch = patch::of("package.json", added, &["    \"zod\": \"^3.22.0\",", "    \"chalk\": \"^5.0.0\","])
            + &patch::of("Cargo.toml", &["serde = \"1.0.200\"", "tokio = { version = \"1.40\", features = [\"full\"] }", "edition = \"2024\""], &[])
            + &patch::of("go.mod", &["require golang.org/x/net v0.30.0"], &[])
            + &patch::of("requirements.txt", &["requests == 2.32.0"], &[]);
        assert_eq!(
            described(&patch),
            [
                "cargo Cargo.toml serde - 1.0.200",
                "cargo Cargo.toml tokio - 1.40",
                "go go.mod golang.org/x/net - v0.30.0",
                "npm package.json left-pad - ^1.3.0",
                "npm package.json zod ^3.22.0 ^4.1.0",
                "pip requirements.txt requests - ==2.32.0",
            ]
        );
        assert!(described(&patch::of("src/a.ts", &["\"x\": \"1.0\""], &[])).is_empty());
    }

    #[test]
    fn the_section_of_a_line_counts_when_the_hunk_shows_it() {
        let package = "+++ b/package.json\n@@ -1,8 +1,9 @@\n {\n   \"engines\": {\n+    \"node\": \">=20\"\n   },\n   \"dependencies\": {\n+    \"yaml\": \"^2.5.0\",\n     \"zod\": \"^4.1.0\"\n   }\n }\n";
        assert_eq!(described(package), ["npm package.json yaml - ^2.5.0"]);
        let cargo = "+++ b/Cargo.toml\n@@ -1,5 +1,6 @@\n [package]\n+version = \"0.2.0\"\n [dev-dependencies]\n+proptest = \"1.5\"\n";
        assert_eq!(described(cargo), ["cargo Cargo.toml proptest - 1.5"]);
    }

    #[test]
    fn licenses_are_judged_with_care() {
        use LicenseVerdict::{Allowed, Denied, Unknown};
        let mut policy = DependencyPolicy::default();
        for (expression, verdict) in [
            ("MIT", Allowed),
            ("MIT OR Apache-2.0", Allowed),
            ("MIT/Apache-2.0", Allowed),
            ("(MIT AND AGPL-3.0-only)", Denied),
            ("AGPL-3.0-only OR SSPL-1.0", Denied),
            ("AGPL-3.0-only OR MIT", Allowed),
            ("GPL-3.0-only", Unknown),
            ("Apache-2.0 WITH LLVM-exception", Allowed),
            ("", Unknown),
        ] {
            assert_eq!(policy.verdict(Some(expression)), verdict, "{expression}");
        }
        assert_eq!(policy.verdict(None), Unknown);
        policy.allow_licenses.push("GPL-3.0-*".into());
        assert_eq!(policy.verdict(Some("GPL-3.0-only")), Allowed);
    }

    #[test]
    fn licenses_of_npm_packages_come_from_disk() {
        let root = TempDir::new("org-licenses");
        let install = |dir: &str, package: Value| {
            let dir = root.path().join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("package.json"), package.to_string()).unwrap();
        };
        install("node_modules/@scope/pkg", json!({"license": "ISC"}));
        install("node_modules/old", json!({"licenses": [{"type": "MIT"}, {"type": "GPL-2.0"}]}));
        install("web/node_modules/@scope/pkg", json!({"license": {"type": "0BSD"}}));
        for (manifest, name, license) in [
            ("package.json", "@scope/pkg", Some("ISC")),
            ("web/package.json", "@scope/pkg", Some("0BSD")),
            ("web/package.json", "old", Some("MIT OR GPL-2.0")),
            ("package.json", "missing", None),
        ] {
            let change = DependencyChange { ecosystem: Ecosystem::Npm, manifest: manifest.into(), name: name.into(), from: None, to: "1".into() };
            assert_eq!(local_license(root.path(), &change).as_deref(), license, "{manifest} {name}");
        }
    }

    #[derive(Default)]
    struct Runner(Mutex<Vec<String>>);

    #[async_trait]
    impl CommandRunner for Runner {
        async fn run(&self, command: &str, _cwd: &Path, _timeout: Duration) -> CommandRun {
            self.0.lock().push(command.into());
            let npm = "note {\"metadata\":{\"vulnerabilities\":{\"critical\":1,\"high\":0,\"moderate\":2,\"low\":0}}}\n";
            CommandRun {
                exit_code: Some(1),
                output: if command.starts_with("npm") { npm } else { "error: no such command: `audit`" }.into(),
                ..CommandRun::default()
            }
        }
    }

    #[tokio::test]
    async fn npm_audit_runs_only_when_allowed_and_silence_is_not_clean() {
        let runner = Arc::new(Runner::default());
        let auditor = CommandAuditor::new(runner.clone());
        let root = Path::new("/tmp/knox-fixture/ws");
        let policy = DependencyPolicy::default();
        let off = auditor.audit(root, &[Ecosystem::Npm, Ecosystem::Cargo].into(), &policy).await;
        assert_eq!(*runner.0.lock(), ["cargo audit --no-fetch --json"]);
        assert!(off.len() == 2 && off.iter().all(|audit| audit.counts.is_none()));
        let on = auditor.audit(root, &[Ecosystem::Npm].into(), &DependencyPolicy { audit_npm: true, ..policy }).await;
        assert_eq!(on[0].counts, Some(AuditCounts { critical: 1, high: 0, moderate: 2, low: 0 }));
        assert_eq!(cargo_counts(&json!({"vulnerabilities": {"found": true, "count": 2, "list": []}})), Some(AuditCounts { high: 2, ..AuditCounts::default() }));
    }

    #[tokio::test]
    async fn evidence_becomes_findings() {
        let patch = patch::of("package.json", &["    \"bad\": \"^1.0.0\",", "    \"odd\": \"^1.0.0\",", "    \"fine\": \"^1.0.0\","], &[]);
        let license_of = |_: &Path, change: &DependencyChange| match change.name.as_str() {
            "bad" => Some("AGPL-3.0-only".to_string()),
            "fine" => Some("MIT".into()),
            _ => None,
        };
        let root = Path::new("/tmp/knox-fixture/ws");
        let policy = DependencyPolicy::default();
        let mut evidence = gather_evidence(root, &patch, &policy, None, license_of).await.unwrap();
        assert!(evidence.to_string().ends_with("- none available (not audited)"));
        let counts = Some(AuditCounts { high: 1, ..AuditCounts::default() });
        evidence.audits.push(AuditEvidence { tool: "npm audit", command: "npm audit --json", counts, note: "ran".into() });
        let findings: Vec<String> = evidence.findings().iter().map(|finding| format!("{} {}", finding.severity, finding.message)).collect();
        assert_eq!(
            findings,
            [
                "blocker bad ^1.0.0: license AGPL-3.0-only is on the org's deny list",
                "minor odd ^1.0.0: license could not be read locally; confirm it before landing",
                "blocker npm audit: 0 critical, 1 high advisories",
            ]
        );
        assert!(evidence.to_string().contains("- [npm] package.json: added bad ^1.0.0\n") && evidence.to_string().contains("- fine: MIT → allowed\n"));
        assert_eq!(gather_evidence(root, &patch::of("src/a.ts", &["x"], &[]), &policy, None, license_of).await, None);
    }
}
