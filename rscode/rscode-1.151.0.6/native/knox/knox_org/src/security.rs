// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a change needs the sign-off of security (ORG-100): the ticket is L3, a changed path is about security or risky, or an
//! added line has a secret, a dependency, a process, evaluated code or a raw connection.
//!
//! Rules decide, never a model (contract I-1). Only `+` lines count, so taking something away triggers nothing.

use crate::outputs::{SecurityFinding, SecurityReview, SecurityVerdict};
use crate::ownership::path_matches;
use crate::patch::{added_lines, diff_hash};
use crate::types::{ChangeRequest, Finding, RiskLevel, Severity, Ticket};
use indexmap::IndexMap;
use knox_util::js;
use knox_util::redact::{contains_secret, is_sensitive_secret_file};
use parking_lot::Mutex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// Compared in lower case.
const PATH_RULES: &[(&str, &str)] = &[
    ("**/auth/**", "authentication code"),
    ("**/*auth*.*", "authentication code"),
    ("**/*login*.*", "authentication code"),
    ("**/sandbox/**", "sandbox"),
    ("**/*sandbox*.*", "sandbox"),
    ("**/*commandguard*.*", "command guard"),
    ("**/*toolpolicy*.*", "tool policy"),
    ("**/*networkpolicy*.*", "network policy"),
    ("**/*permission*.*", "permission code"),
    ("**/*secret*.*", "secrets handling"),
    ("**/*credential*.*", "credentials handling"),
    ("**/*crypto*.*", "cryptography"),
    ("**/hooks/**", "hooks"),
    ("**/hooks.json", "hooks"),
    (".github/**", "CI configuration"),
    (".gitlab-ci.yml", "CI configuration"),
    ("**/.circleci/**", "CI configuration"),
    ("**/jenkinsfile", "CI configuration"),
    ("package.json", "dependency manifest"),
    ("**/package.json", "dependency manifest"),
    ("**/package-lock.json", "dependency lockfile"),
    ("**/yarn.lock", "dependency lockfile"),
    ("**/pnpm-lock.yaml", "dependency lockfile"),
    ("**/cargo.toml", "dependency manifest"),
    ("**/cargo.lock", "dependency lockfile"),
    ("**/go.mod", "dependency manifest"),
    ("**/go.sum", "dependency lockfile"),
    ("**/requirements*.txt", "dependency manifest"),
    ("**/pyproject.toml", "dependency manifest"),
    ("**/dockerfile", "container image"),
];

fn is_manifest(file: &str) -> bool {
    re!(r"(?i)(?:^|\/)(?:package\.json|cargo\.toml|go\.mod|requirements[^/]*\.txt|pyproject\.toml)$").is_match(file)
}

/// Whether an added line of a manifest names a dependency and its version.
fn names_dependency(line: &str) -> bool {
    // package.json; Cargo.toml and pyproject.toml; go.mod; requirements.txt.
    re!(r#"^\s*"(?:@[\w.-]+\/)?[\w.-]+"\s*:\s*"[~^<>=*]?\s*(?:\d|workspace:|npm:|git|https?:|file:|latest)"#).is_match(line)
        || re!(r#"^\s*[\w-]+\s*=\s*(?:"[~^<>=*]?\d|\{\s*(?:version|git|path)\s*=)"#).is_match(line)
        || re!(r"^\s*(?:require\s+)?[\w.-]+\.[\w.-]+\/[\w./-]+\s+v\d").is_match(line)
        || re!(r"^\s*[A-Za-z0-9][\w.-]*\s*(?:\[[\w,.-]+\])?\s*(?:==|>=|<=|~=|!=|>|<)\s*\d").is_match(line)
}

/// What an added line of code does that security looks at.
fn code_triggers(line: &str) -> impl Iterator<Item = &'static str> {
    // `spawn(` as a function, not as a method such as `regex.exec(`.
    let runs = re!(r"\b(?:child_process|execSync|execFileSync|spawnSync|os\.system\s*\(|subprocess\.|Command::new\s*\(|std::process::)").is_match(line)
        || re!(r"(?:^|[^.\w])(?:execFile|spawn|exec)\s*\(").is_match(line);
    let evaluates = re!(r"\b(?:eval\s*\(|new\s+Function\s*\(|vm\.runIn\w*\s*\()").is_match(line);
    let connects = re!(r"\b(?:net\.connect|net\.createConnection|dgram\.createSocket|tls\.connect|TcpStream::connect|socket\.socket\s*\()").is_match(line);
    [(runs, "adds process execution"), (evaluates, "adds dynamic code evaluation"), (connects, "adds a raw network connection")]
        .into_iter()
        .filter_map(|(is_found, why)| is_found.then_some(why))
}

fn sorted(reasons: BTreeSet<String>) -> Vec<String> {
    let mut reasons: Vec<String> = reasons.into_iter().collect();
    reasons.sort_by(|a, b| js::compare(a, b));
    reasons
}

/// Why the added lines of a patch need a review by security.
pub fn patch_triggers(patch: &str) -> Vec<String> {
    let mut reasons = BTreeSet::new();
    for (file, lines) in added_lines(patch) {
        if is_sensitive_secret_file(file) {
            reasons.insert(format!("{file} is a secrets file"));
        }
        if lines.iter().any(|line| contains_secret(line)) {
            reasons.insert(format!("{file} adds a line that looks like a secret"));
        }
        reasons.extend(lines.iter().flat_map(|line| code_triggers(line)).map(|why| format!("{file} {why}")));
        let dependencies = if is_manifest(file) { lines.iter().filter(|line| names_dependency(line)).count() } else { 0 };
        if dependencies > 0 {
            reasons.insert(format!("{file} adds or changes {dependencies} dependenc{}", if dependencies == 1 { "y" } else { "ies" }));
        }
    }
    sorted(reasons)
}

/// Why changes of these paths need one.
pub fn path_triggers<'a>(paths: impl IntoIterator<Item = &'a str>, risky_paths: &[String]) -> Vec<String> {
    let mut reasons = BTreeSet::new();
    for path in paths {
        let lower = path.to_lowercase();
        reasons.extend(PATH_RULES.iter().find(|(glob, _)| path_matches(&lower, glob)).map(|(_, why)| format!("{path}: {why}")));
        reasons.extend(risky_paths.iter().find(|glob| path_matches(path, glob)).map(|glob| format!("{path}: risky path {glob}")));
    }
    sorted(reasons)
}

/// Kept by the hash of the diff, because every guard of the workflow asks.
static CACHE: LazyLock<Mutex<IndexMap<String, Vec<String>>>> = LazyLock::new(Mutex::default);
const MAX_CACHED: usize = 256;

/// The triggers in the patch of a change request. Nothing when its file is missing or is not its head; the paths still count.
pub fn change_patch_triggers(head_diff_hash: &str, patch_path: Option<&str>) -> Vec<String> {
    if let Some(reasons) = CACHE.lock().get(head_diff_hash) {
        return reasons.clone();
    }
    let patch = patch_path.and_then(|path| std::fs::read_to_string(path).ok()).filter(|patch| diff_hash(patch) == head_diff_hash);
    let Some(patch) = patch else { return Vec::new() };
    let reasons = patch_triggers(&patch);
    let mut cache = CACHE.lock();
    if cache.len() >= MAX_CACHED {
        cache.shift_remove_index(0);
    }
    cache.insert(head_diff_hash.into(), reasons.clone());
    reasons
}

/// Why a ticket with this change needs the sign-off of security; nothing when it does not.
pub fn change_security_triggers(ticket: &Ticket, change: Option<&ChangeRequest>, risky_paths: &[String]) -> Vec<String> {
    let mut reasons = Vec::new();
    if ticket.risk == RiskLevel::L3 {
        reasons.push("ticket is L3".to_string());
    }
    if let Some(change) = change {
        reasons.extend(path_triggers(change.diffstat.keys().map(String::as_str), risky_paths));
        reasons.extend(change_patch_triggers(&change.head_diff_hash, change.patch_path.as_deref()));
    }
    reasons
}

impl SecurityReview {
    /// Its findings on the scale of the reviews (`normaliseSecurityFindings`).
    pub fn review_findings(&self) -> Vec<Finding> {
        let finding = |found: &SecurityFinding| Finding {
            file: found.file.clone(),
            line: found.line,
            severity: found.severity.to_review(),
            message: found.message.clone(),
        };
        self.findings.iter().map(finding).collect()
    }

    /// What the verdict means (`securityVerdict`): a blocker or a major finding blocks, whatever the seat said. `findings` are its own and
    /// those of the code about dependencies.
    pub fn verdict_on(&self, findings: &[Finding]) -> SecurityVerdict {
        let is_grave = |finding: &Finding| matches!(finding.severity, Severity::Blocker | Severity::Major);
        if findings.iter().any(is_grave) { SecurityVerdict::Block } else { self.verdict }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outputs::{OutputKind, SeatOutput};
    use crate::patch;
    use crate::testing::ticket;
    use knox_util::testing::TempDir;

    #[test]
    fn paths_about_security_trigger_in_any_case() {
        let triggers = |paths: &[&str], risky: &[&str]| {
            let risky: Vec<String> = risky.iter().map(ToString::to_string).collect();
            path_triggers(paths.iter().copied(), &risky)
        };
        assert_eq!(triggers(&["src/core/tools/commandGuard.ts"], &[]), ["src/core/tools/commandGuard.ts: command guard"]);
        assert_eq!(
            triggers(&["src/net/NetworkPolicy.ts", ".github/workflows/ci.yml", "Cargo.lock"], &[]),
            [".github/workflows/ci.yml: CI configuration", "Cargo.lock: dependency lockfile", "src/net/NetworkPolicy.ts: network policy"]
        );
        assert_eq!(triggers(&["src/billing/charge.ts"], &["src/billing/**"]), ["src/billing/charge.ts: risky path src/billing/**"]);
        assert!(triggers(&["src/cli.ts", "docs/guide.md", "test/cli.test.ts"], &[]).is_empty());
    }

    #[test]
    fn added_lines_trigger_and_removed_ones_and_look_alikes_do_not() {
        let key = format!("const key = \"sk-ant-api03-{}\";", "fake0".repeat(8));
        for (file, added, reason) in [
            ("src/a.ts", &["import { execSync } from \"node:child_process\";"][..], "src/a.ts adds process execution"),
            ("src/a.ts", &["  spawn (cmd)"], "src/a.ts adds process execution"),
            ("src/a.ts", &["const f = new Function(code);"], "src/a.ts adds dynamic code evaluation"),
            ("src/a.ts", &["const s = net.connect(80, host);"], "src/a.ts adds a raw network connection"),
            ("package.json", &["    \"left-pad\": \"^1.3.0\","], "package.json adds or changes 1 dependency"),
            ("Cargo.toml", &["serde = \"1.0\"", "tokio = { version = \"1\", features = [\"full\"] }"], "Cargo.toml adds or changes 2 dependencies"),
            ("requirements.txt", &["requests==2.31.0"], "requirements.txt adds or changes 1 dependency"),
            ("src/config.ts", &[&key], "src/config.ts adds a line that looks like a secret"),
        ] {
            assert_eq!(patch_triggers(&patch::of(file, added, &[])), [reason]);
            assert!(patch_triggers(&patch::of(file, &[], added)).is_empty(), "{reason}");
        }
        for (file, added) in [
            ("src/a.ts", &["const m = /x/.exec(text);", "const v = retrieval(x);", "evaluate(score);"][..]),
            ("package.json", &["  \"name\": \"knox\",", "  \"description\": \"an editor\","]),
        ] {
            assert!(patch_triggers(&patch::of(file, added, &[])).is_empty(), "{file}");
        }
    }

    #[test]
    fn a_patch_counts_only_when_it_is_the_head() {
        let dir = TempDir::new("org-security");
        let body = patch::of("src/a.ts", &["eval(input);"], &[]);
        let file = dir.path().join("p.patch");
        std::fs::write(&file, &body).unwrap();
        let path = file.to_str();
        assert!(change_patch_triggers(&"0".repeat(64), path).is_empty());
        assert!(change_patch_triggers(&diff_hash("other"), Some("/tmp/knox-fixture/missing")).is_empty());
        // The first time it cannot be read, so nothing is kept.
        assert!(change_patch_triggers(&diff_hash(&body), None).is_empty());
        assert_eq!(change_patch_triggers(&diff_hash(&body), path), ["src/a.ts adds dynamic code evaluation"]);
    }

    #[test]
    fn a_ticket_at_l3_always_needs_security() {
        assert_eq!(change_security_triggers(&Ticket { risk: RiskLevel::L3, ..ticket(1) }, None, &[]), ["ticket is L3"]);
        assert!(change_security_triggers(&ticket(1), None, &[]).is_empty());
    }

    #[test]
    fn a_grave_finding_blocks_whatever_the_seat_said() {
        let review = |findings: serde_json::Value| match SeatOutput::parse(
            OutputKind::SecurityReview,
            &serde_json::json!({ "verdict": "approve", "findings": findings }).to_string(),
        ) {
            Ok(SeatOutput::SecurityReview(review)) => (review.verdict_on(&review.review_findings()), review.review_findings()),
            other => panic!("{other:?}"),
        };
        let (verdict, findings) = review(serde_json::json!([
            { "file": "src/a.ts", "severity": "high", "message": "x" },
            { "file": "src/b.ts", "line": 2, "severity": "low", "message": "y" },
        ]));
        assert_eq!(
            (verdict, findings.iter().map(|finding| finding.severity).collect::<Vec<_>>()),
            (SecurityVerdict::Block, vec![Severity::Major, Severity::Nit])
        );
        assert_eq!(review(serde_json::json!([{ "file": "src/b.ts", "severity": "medium", "message": "y" }])).0, SecurityVerdict::Approve);
    }
}
