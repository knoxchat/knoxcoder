// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The docs follow the code (`docsFollow.ts`, ORG-114): after a landing, rules decide whether the docs need work, and file a ticket for
//! the Tech Writer. No model is asked whether docs are out of date.
//!
//! An exported name, a setting or a command that came or went counts when the change itself touched no doc. A reference in a doc to what
//! the change removed always counts, and only that, so nobody is blamed for a link that was broken before. The ticket goes to the
//! backlog, not to the epic, so that docs never hold an epic open. A docs ticket has no follow-up.

use crate::department::{LOG, Office};
use crate::patch::{self, ApiChanges};
use crate::policy::WriteKind;
use crate::store::By;
use crate::types::*;
use crate::workflow::{OrgActor, TransitionRequest, check_transition, current_change_request, load_workflow_facts};
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

crate::types::texts! {
    TriggerKind {
        Api = "api",
        /// A dotted key in a `package.json`.
        Setting = "setting",
        /// Of the editor, or a flag of a program.
        Command = "command",
        /// A doc points at a file that the change removed.
        StaleLink = "stale_link",
        /// A doc names an export that the change removed.
        StaleName = "stale_name",
    }
    TriggerChange { Added = "added", Removed = "removed", Changed = "changed", Stale = "stale" }
}

/// Why the docs need work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    /// The name, the id or the path.
    pub subject: String,
    pub change: TriggerChange,
    /// The docs that refer to it.
    pub docs: BTreeSet<String>,
}

impl Trigger {
    fn new(kind: TriggerKind, change: TriggerChange, subject: impl Into<String>) -> Self {
        Self { kind, subject: subject.into(), change, docs: BTreeSet::new() }
    }

    fn criterion(&self) -> String {
        let (subject, docs) = (&self.subject, self.docs.iter().map(String::as_str).collect::<Vec<_>>().join(", "));
        match (self.kind, self.change) {
            (TriggerKind::Api, TriggerChange::Added) => format!("The docs describe the new exported `{subject}`"),
            (TriggerKind::Api, TriggerChange::Changed) => format!("The docs match the current `{subject}`"),
            (TriggerKind::Api, _) => format!("No doc still documents the removed `{subject}`"),
            (TriggerKind::Setting, TriggerChange::Added) => format!("The setting `{subject}` is documented (purpose, default)"),
            (TriggerKind::Setting, _) => format!("No doc still lists the removed setting `{subject}`"),
            (TriggerKind::Command, TriggerChange::Added) => format!("The command `{subject}` is documented"),
            (TriggerKind::Command, _) => format!("No doc still mentions the removed command `{subject}`"),
            (TriggerKind::StaleLink, _) => format!("No link in {docs} points at the removed `{subject}`"),
            (TriggerKind::StaleName, _) => format!("{docs} no longer refers to the removed `{subject}`"),
        }
    }

    fn line(&self) -> String {
        let docs = self.docs.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
        let docs = if docs.is_empty() { docs } else { format!(" (in {docs})") };
        format!("- {} {}: {}{docs}", self.kind, self.change, self.subject)
    }
}

/// The patch without lines that a file loses and gains again, as when all of it was written anew.
fn without_moved_lines(patch: &str) -> String {
    let lines: Vec<&str> = patch.split('\n').collect();
    let mut dropped = HashSet::new();
    let starts = lines.iter().enumerate().filter(|(at, line)| *at > 0 && line.starts_with("diff --git ")).map(|(at, _)| at);
    let mut start = 0;
    for end in starts.chain([lines.len()]).collect::<Vec<_>>() {
        let mut removed: HashMap<&str, Vec<usize>> = HashMap::new();
        for at in (start..end).rev().filter(|at| !lines[*at].starts_with("--- ")) {
            if let Some(text) = lines[at].strip_prefix('-') {
                removed.entry(text).or_default().push(at);
            }
        }
        for at in (start..end).filter(|at| !lines[*at].starts_with("+++ ")) {
            let old = lines[at].strip_prefix('+').and_then(|text| removed.get_mut(text)?.pop());
            dropped.extend(old.into_iter().flat_map(|old| [old, at]));
        }
        start = end;
    }
    let kept = lines.iter().enumerate().filter(|(at, _)| !dropped.contains(at)).map(|(_, line)| *line);
    kept.collect::<Vec<_>>().join("\n")
}

/// The commands and settings in a changed line.
fn names_in(file: &str, text: &str) -> Vec<(TriggerKind, String)> {
    let name = |pattern: &regex::Regex| pattern.captures(text).map(|found| found[1].to_string());
    let found = if re!(r"(?:^|\/)package\.json$").is_match(file) {
        let setting = name(re!(r#"^\s*"([a-zA-Z][\w-]*(?:\.[\w-]+)+)"\s*:\s*\{"#));
        [setting.map(|name| (TriggerKind::Setting, name)), name(re!(r#""command"\s*:\s*"([\w.-]+)""#)).map(|name| (TriggerKind::Command, name))]
    } else {
        let registered = name(re!(r#"registerCommand\(\s*['"`]([\w.-]+)['"`]"#));
        let flag = name(re!(r#"\.option\(\s*['"`](--[\w-]+)"#));
        [registered, flag].map(|found| found.map(|name| (TriggerKind::Command, name)))
    };
    found.into_iter().flatten().collect()
}

/// What the patch alone says.
pub fn patch_triggers(patch: &str) -> Vec<Trigger> {
    let patch = without_moved_lines(patch);
    let ApiChanges { added, removed, redeclared } = patch::api_changes(&patch);
    let mut triggers: Vec<Trigger> = added
        .into_iter()
        .map(|name| Trigger::new(TriggerKind::Api, if redeclared.contains(&name) { TriggerChange::Changed } else { TriggerChange::Added }, name))
        .collect();
    triggers.extend(removed.into_iter().map(|name| Trigger::new(TriggerKind::Api, TriggerChange::Removed, name)));
    // Whether it was added, and whether it was removed.
    let mut seen: IndexMap<(TriggerKind, String), [bool; 2]> = IndexMap::new();
    for line in patch::changed_lines(&patch).into_iter().filter(|line| !patch::is_test_file(line.file)) {
        for name in names_in(line.file, line.text) {
            seen.entry(name).or_default()[usize::from(!line.is_added)] = true;
        }
    }
    for ((kind, name), sides) in seen {
        match sides {
            [true, false] => triggers.push(Trigger::new(kind, TriggerChange::Added, name)),
            [false, true] => triggers.push(Trigger::new(kind, TriggerChange::Removed, name)),
            // It moved.
            _ => {}
        }
    }
    triggers
}

const MAX_DOCS: usize = 400;

/// Adds the docs in a folder, by name. A folder that cannot be read, or is missing, has none.
fn walk(root: &Path, folder: &str, docs: &mut Vec<String>) {
    const SKIPPED: [&str; 8] = ["node_modules", ".git", ".knoxcoder", "dist", "out", "build", "target", "vendor"];
    let Ok(entries) = fs::read_dir(root.join(folder)) else { return };
    let mut entries: Vec<(String, fs::FileType)> =
        entries.flatten().filter_map(|entry| Some((entry.file_name().to_string_lossy().into_owned(), entry.file_type().ok()?))).collect();
    entries.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    for (name, kind) in entries {
        if docs.len() >= MAX_DOCS {
            break;
        }
        let path = format!("{folder}/{name}");
        if kind.is_dir() && !SKIPPED.contains(&name.as_str()) {
            walk(root, &path, docs);
        } else if kind.is_file() && re!(r"(?i)\.(?:md|mdx|rst)$").is_match(&name) {
            docs.push(path);
        }
    }
}

fn is_changelog(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|name| name.get(..9).is_some_and(|start| start.eq_ignore_ascii_case("changelog")))
}

/// The files in `docs` and the Markdown files at the root, without the changelog.
pub fn doc_files(root: &Path) -> io::Result<Vec<String>> {
    let mut docs = Vec::new();
    walk(root, "docs", &mut docs);
    for entry in fs::read_dir(root)? {
        let (entry, name) = entry.map(|entry| (entry.file_type(), entry.file_name().to_string_lossy().into_owned()))?;
        if entry?.is_file() && re!(r"(?i)\.mdx?$").is_match(&name) && !is_changelog(&name) {
            docs.push(name);
        }
    }
    docs.sort_by(|a, b| js::compare(a, b));
    Ok(docs)
}

/// A relative link as a path from the root; `None` when it leaves the root.
fn resolve(folder: &str, link: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in link.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The references of a doc to paths and names that are gone.
pub fn stale_references(doc: &str, text: &str, paths: &BTreeSet<String>, names: &BTreeSet<String>) -> Vec<Trigger> {
    let stale = |kind, subject: String| Trigger { docs: BTreeSet::from([doc.to_string()]), ..Trigger::new(kind, TriggerChange::Stale, subject) };
    let folder = doc.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut triggers = Vec::new();
    for link in re!(r"\]\(\s*<?([^)\s>#?]+)").captures_iter(text) {
        let target = &link[1];
        if re!(r"(?i)^[a-z][a-z0-9+.-]*:").is_match(target) || target.starts_with('/') {
            continue;
        }
        let target = js::decode_uri_component(target).unwrap_or_else(|| target.to_string());
        triggers.extend(resolve(folder, &target).filter(|path| paths.contains(path)).map(|path| stale(TriggerKind::StaleLink, path)));
    }
    for code in re!(r"`([^`\n]{2,200})`").captures_iter(text) {
        let code = js::trim(&code[1]);
        let code = code.strip_prefix("./").unwrap_or(code);
        if code.contains('/') && paths.contains(code) {
            triggers.push(stale(TriggerKind::StaleLink, code.into()));
        }
        let name = re!(r"^([A-Za-z_$][\w$]*)(?:\(\))?$").captures(code).map(|name| name[1].to_string());
        triggers.extend(name.filter(|name| names.contains(name)).map(|name| stale(TriggerKind::StaleName, name)));
    }
    triggers
}

/// Everything that a landed patch means for the docs, each thing once. Docs are read below `root` when there is one.
pub fn triggers(patch: &str, root: Option<&Path>) -> Vec<Trigger> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let edits_docs = patch::changed_lines(patch).iter().any(|line| WriteKind::of(line.file) == WriteKind::Docs && !is_changelog(line.file));
    let mut found = if edits_docs { Vec::new() } else { patch_triggers(patch) };
    let (paths, names) = (patch::removed_paths(patch), patch::api_changes(patch).removed);
    if let Some(root) = root.filter(|_| !paths.is_empty() || !names.is_empty()) {
        let docs = doc_files(root).unwrap_or_else(|error| {
            LOG.warn(format_args!("the docs cannot be listed: {error}"));
            Vec::new()
        });
        for doc in docs {
            let file = root.join(&doc);
            match fs::metadata(&file).and_then(|meta| if meta.len() > MAX_BYTES { Ok(Vec::new()) } else { fs::read(&file) }) {
                Ok(text) => found.extend(stale_references(&doc, &String::from_utf8_lossy(&text), &paths, &names)),
                Err(error) => LOG.warn(format_args!("{doc} cannot be read: {error}")),
            }
        }
    }
    let mut merged: IndexMap<(TriggerKind, String, TriggerChange), BTreeSet<String>> = IndexMap::new();
    for trigger in found {
        merged.entry((trigger.kind, trigger.subject, trigger.change)).or_default().extend(trigger.docs);
    }
    merged.into_iter().map(|((kind, subject, change), docs)| Trigger { kind, subject, change, docs }).collect()
}

/// What came of the rules for one landed ticket.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FollowUp {
    pub triggers: Vec<Trigger>,
    pub ticket: Option<Ticket>,
    /// Why no ticket was filed although the rules could apply.
    pub skipped: Option<String>,
}

/// Files the ticket for the Writer, once for each landed ticket. `root` is the workspace of its repo.
pub fn file_follow_up(office: &Office, root: Option<&Path>, ticket_id: &str) -> Result<FollowUp> {
    let store = &office.store;
    let skipped = |triggers, why: String| Ok(FollowUp { triggers, ticket: None, skipped: Some(why) });
    let Some(source) = store.get::<Ticket>(ticket_id)? else { return skipped(Vec::new(), format!("no ticket {ticket_id}")) };
    if source.kind == TicketType::Docs {
        return skipped(Vec::new(), "a docs ticket does not trigger another".into());
    }
    let Some(writer) = office.first_with_role(OrgRole::Writer) else { return skipped(Vec::new(), "no Writer seat".into()) };
    let change = current_change_request(store, ticket_id)?.filter(|change| change.state == ChangeRequestState::Landed);
    let Some(patch) = change.and_then(|change| change.read_patch()).filter(|patch| !patch.is_empty()) else {
        return skipped(Vec::new(), "no landed patch".into());
    };
    let triggers = triggers(&patch, root);
    if triggers.is_empty() {
        return Ok(FollowUp::default());
    }
    let marker = format!("Docs follow-up for {ticket_id}.");
    let existing = store.all::<Ticket>()?.into_iter().find(|ticket| ticket.kind == TicketType::Docs && ticket.description.starts_with(&marker));
    if let Some(existing) = existing {
        let why = Some(format!("{} already follows {ticket_id}", existing.id));
        return Ok(FollowUp { triggers, ticket: Some(existing), skipped: why });
    }
    let docs = triggers.iter().flat_map(|trigger| trigger.docs.iter().cloned());
    let scope: IndexSet<String> = docs.chain(["docs/**".into(), "README.md".into()]).collect();
    let kinds: IndexSet<String> = triggers.iter().map(|trigger| trigger.kind.as_str().replace('_', " ")).collect();
    let kinds = kinds.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    let epic = source.epic_id.as_ref().map(|epic| format!(" ({epic})")).unwrap_or_default();
    let lines = triggers.iter().map(Trigger::line).collect::<Vec<_>>().join("\n");
    let description = format!("{marker}\n\n{ticket_id}: {}{epic}\n\nWhat the rules saw:\n{lines}", source.title);
    let criterion = |(at, trigger): (usize, &Trigger)| AcceptanceCriterion {
        id: format!("ac-{}", at + 1),
        text: js::truncate(&trigger.criterion(), 500).into(),
        met: false,
        evidence: None,
    };
    let now = store.now();
    let draft = Ticket {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Ticket)?,
        epic_id: None,
        kind: TicketType::Docs,
        title: js::truncate(&format!("Docs: follow {ticket_id} ({kinds})"), 200).into(),
        description: js::truncate(&description, 16_000).into(),
        acceptance: triggers.iter().take(50).enumerate().map(criterion).collect(),
        scope: scope.into_iter().take(100).collect(),
        priority: Priority::P3,
        risk: RiskLevel::L1,
        estimate: Some(if triggers.len() > 6 { 2 } else { 1 }),
        state: TicketState::Triaged,
        reporter: writer.id().into(),
        assignee: Some(writer.id().into()),
        deps: Vec::new(),
        blocked_by: None,
        // 2.x left this out, so the docs of another repo were written in the wrong one.
        repo: source.repo,
        linked: None,
        created_at: now,
        updated_at: now,
    };
    let reason = format!("docs follow {ticket_id}");
    let mut ticket = store.put(&draft, By::because(writer.id(), &reason))?;
    if let Some(manager) = office.first_with_role(OrgRole::EngineeringManager) {
        let actor = OrgActor::seat(manager.id(), manager.role());
        let facts = load_workflow_facts(store, ticket.clone(), &*office.env)?;
        if check_transition(&facts, &TransitionRequest { to: TicketState::Ready, actor: &actor, blocked_by: &[] }).is_ok() {
            ticket = office.step(&ticket.id, TicketState::Ready, &actor, &reason)?;
        }
    }
    LOG.info(format_args!("{}: docs follow-up for {ticket_id} ({} trigger(s))", ticket.id, triggers.len()));
    Ok(FollowUp { triggers, ticket: Some(ticket), skipped: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::patch_path;
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, office, put_reviewed, strings, ticket};
    use knox_util::testing::TempDir;

    fn diff(file: &str, lines: &[&str], extra: &[&str]) -> String {
        let mut patch = vec![format!("diff --git a/{file} b/{file}")];
        patch.extend(extra.iter().map(ToString::to_string));
        patch.extend([format!("--- a/{file}"), format!("+++ b/{file}"), "@@ -1,1 +1,1 @@".into()]);
        patch.extend(lines.iter().map(ToString::to_string));
        patch.join("\n")
    }

    fn set(texts: &[&str]) -> BTreeSet<String> {
        texts.iter().map(ToString::to_string).collect()
    }

    fn lines(triggers: &[Trigger]) -> Vec<String> {
        let mut lines: Vec<String> = triggers.iter().map(|trigger| format!("{} {} {}", trigger.kind, trigger.change, trigger.subject)).collect();
        lines.sort();
        lines
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_hides_no_other_docs() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = TempDir::new("docs");
        for file in ["docs/a.md", "docs/locked/b.md", "docs/z/c.md", "README.md"] {
            let file = root.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x").unwrap();
        }
        symlink("nowhere", root.path().join("docs/gone")).unwrap();
        let locked = root.path().join("docs/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it all the same.
        let is_locked = fs::read_dir(&locked).is_err();
        let docs = doc_files(root.path());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        let expected = ["README.md", "docs/a.md", "docs/locked/b.md", "docs/z/c.md"];
        assert_eq!(docs.unwrap(), expected.into_iter().filter(|doc| !is_locked || !doc.contains("locked")).collect::<Vec<_>>());
    }

    #[test]
    fn a_patch_tells_what_came_and_went() {
        let package =
            ["+        \"knoxchat.org.canary\": {", "-        \"knoxchat.old.flag\": {", "+      { \"command\": \"knox.org.oncall\", \"title\": \"x\" }"];
        let code = [
            "+  vscode.commands.registerCommand(\"knox.org.bisect\", run);",
            "+export function bisect() {}",
            "-program.option(\"--old\")",
            "+  program.option(\"--canary\")",
        ];
        let moved = ["-  registerCommand(\"knox.same\", f);", "+    registerCommand(\"knox.same\", f);"];
        let test = diff("src/a.test.ts", &["+export function helper() {}"], &[]);
        let patch = [diff("package.json", &package, &[]), diff("src/ext.ts", &code, &[]), diff("src/moved.ts", &moved, &[]), test].join("\n");
        let expected = [
            "api added bisect",
            "command added --canary",
            "command added knox.org.bisect",
            "command added knox.org.oncall",
            "command removed --old",
            "setting added knoxchat.org.canary",
            "setting removed knoxchat.old.flag",
        ];
        assert_eq!(lines(&patch_triggers(&patch)), expected);
    }

    #[test]
    fn a_new_signature_is_a_change_and_the_same_line_is_none() {
        let code = ["-export function parse(a: string) {", "+export function parse(a: string, b = 1) {", "-export const NAME = 1;", "+export const NAME = 1;"];
        assert_eq!(patch_triggers(&diff("src/cli.ts", &code, &[])), [Trigger::new(TriggerKind::Api, TriggerChange::Changed, "parse")]);
    }

    #[test]
    fn only_what_this_change_removed_is_stale() {
        let gone = diff("src/gone.ts", &["-x"], &["deleted file mode 100644"]);
        let patch = gone + "\ndiff --git a/src/old.ts b/src/new.ts\nrename from src/old.ts\nrename to src/new.ts";
        assert_eq!(patch::removed_paths(&patch), set(&["src/gone.ts", "src/old.ts"]));
        let text = "See [the guide](../src/gone.ts#L1), [ok](../src/kept.ts), [web](https://x.y/src/gone.ts), `src/gone.ts`, and `oldApi()`; `other`.";
        let stale = stale_references("docs/guide.md", text, &set(&["src/gone.ts"]), &set(&["oldApi"]));
        assert_eq!(lines(&stale), ["stale_link stale src/gone.ts", "stale_link stale src/gone.ts", "stale_name stale oldApi"]);
    }

    #[test]
    fn a_change_with_docs_still_answers_for_links_that_it_broke() {
        let dir = TempDir::new("docs");
        fs::create_dir(dir.path().join("docs")).unwrap();
        fs::write(dir.path().join("docs/api.md"), "Use `src/gone.ts`.\n").unwrap();
        fs::write(dir.path().join("CHANGELOG.md"), "`src/gone.ts`\n").unwrap();
        let gone = diff("src/gone.ts", &["-x"], &["deleted file mode 100644"]);
        let patch = [diff("src/x.ts", &["+export const added = 1;"], &[]), diff("README.md", &["+docs"], &[]), gone].join("\n");
        let stale = Trigger { docs: set(&["docs/api.md"]), ..Trigger::new(TriggerKind::StaleLink, TriggerChange::Stale, "src/gone.ts") };
        assert_eq!(triggers(&patch, Some(dir.path())), [stale]);
        // The changelog alone is no doc work.
        let patch = [diff("src/x.ts", &["+export const added = 1;"], &[]), diff("CHANGELOG.md", &["+docs"], &[])].join("\n");
        assert_eq!(lines(&triggers(&patch, None)), ["api added added"]);
    }

    fn landed(office: &Office, n: i64, patch: &str, kind: TicketType) {
        let change = put_reviewed(office, n, TicketState::Landed, &["package.json"]);
        let ticket = Ticket { kind, epic_id: Some("EP-1".into()), state: TicketState::Landed, repo: Some("api".into()), ..ticket(n) };
        office.store.put(&ticket, PM).unwrap();
        let head_diff_hash = patch::diff_hash(patch);
        let file = patch_path(&office.store, &change.id, &head_diff_hash);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, patch).unwrap();
        let landed = ChangeRequest { state: ChangeRequestState::Landed, patch_path: Some(file.to_string_lossy().into_owned()), head_diff_hash, ..change };
        office.store.put(&landed, By::new("release")).unwrap();
    }

    const SETTING: &str = "+        \"knoxchat.org.canary\": {";

    #[test]
    fn a_landed_ticket_has_one_follow_up_in_the_backlog() {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        landed(&office, 1, &diff("package.json", &[SETTING], &[]), TicketType::Feature);
        let ticket = file_follow_up(&office, None, "KX-1").unwrap().ticket.unwrap();
        assert_eq!((ticket.kind, ticket.state, ticket.reporter.as_str()), (TicketType::Docs, TicketState::Ready, "writer"));
        assert_eq!((ticket.assignee.as_deref(), ticket.epic_id, ticket.repo.as_deref()), (Some("writer"), None, Some("api")));
        assert_eq!(ticket.scope, strings(&["docs/**", "README.md"]));
        assert_eq!(ticket.title, "Docs: follow KX-1 (setting)");
        let description = "Docs follow-up for KX-1.\n\nKX-1: Ticket 1 (EP-1)\n\nWhat the rules saw:\n- setting added: knoxchat.org.canary";
        assert_eq!(ticket.description, description);
        assert_eq!(ticket.acceptance[0].text, "The setting `knoxchat.org.canary` is documented (purpose, default)");
        let again = file_follow_up(&office, None, "KX-1").unwrap();
        assert_eq!((again.skipped, again.ticket.unwrap().id), (Some(format!("{} already follows KX-1", ticket.id)), ticket.id));
        assert_eq!(store.all::<Ticket>().unwrap().len(), 2);
    }

    #[test]
    fn nothing_is_filed_without_a_reason_or_a_writer() {
        let store = TestStore::new();
        let standard = office(&store, OrgPreset::Standard);
        landed(&standard, 1, &diff("src/x.ts", &["+const local = 1;"], &[]), TicketType::Feature);
        assert_eq!(file_follow_up(&standard, None, "KX-1").unwrap(), FollowUp::default());
        landed(&standard, 2, &diff("package.json", &[SETTING], &[]), TicketType::Docs);
        assert_eq!(file_follow_up(&standard, None, "KX-2").unwrap().skipped.unwrap(), "a docs ticket does not trigger another");
        landed(&standard, 3, &diff("package.json", &[SETTING], &[]), TicketType::Feature);
        let solo = office(&store, OrgPreset::Solo);
        assert_eq!(file_follow_up(&solo, None, "KX-3").unwrap().skipped.unwrap(), "no Writer seat");
        assert_eq!(file_follow_up(&standard, None, "KX-9").unwrap().skipped.unwrap(), "no ticket KX-9");
    }
}
