// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::testing::*;
use knox_util::fs_ide::FileSystemIde;
use knox_util::i18n::Language;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::json;

fn op(op: &str, path: Value, value: Value) -> OrgConfigOp {
    let op = json!({ "op": op, "path": path, "value": value });
    serde_json::from_value(op).unwrap()
}

fn edited(text: Option<&str>, op: OrgConfigOp) -> Result<String> {
    edit(text, &[op], &CharterSet::builtin(), OrgPreset::Standard)
}

fn set(text: &str, path: Value, value: Value) -> Result<String> {
    edited(Some(text), op("set", path, value))
}

#[test]
fn an_edit_keeps_comments_and_other_settings() {
    let text = "# ours\nversion: 1\nheadcount:\n  seatsInFlight: 3 # few\n  worktrees: 6\n";
    assert_eq!(set(text, json!(["headcount", "seatsInFlight"]), json!(4)).unwrap(), text.replace("3 # few", "4 # few"));
}

#[test]
fn a_missing_and_an_empty_file_are_started() {
    let start = op("set", json!(["budget", "epicTokens"]), json!(0));
    let texts = [None, Some(""), Some("# nothing yet\n")].map(|text| edited(text, start.clone()).unwrap());
    let started = "version: 1\nbudget:\n  epicTokens: 0\n";
    assert_eq!(texts, [started.to_string(), started.into(), format!("# nothing yet\n\n{started}")]);
    // An empty setting is not in the way of what comes into it.
    assert_eq!(edited(Some("version: 1\nbudget:\n"), start).unwrap(), started);
}

#[test]
fn the_first_edit_of_a_row_writes_the_preset_out() {
    let text = set("version: 1\n", json!(["seats", 0, "tier"]), json!("mid")).unwrap();
    assert!(text.starts_with("version: 1\npreset: standard\nseats:\n  - id: head-of-engineering\n    charter: head-of-engineering\n    tier: mid\n"));
    assert!(text.contains("\n  - id: librarian\n    charter: librarian\n    background: true\n"));
    assert_eq!(edited(Some(&text), op("unset", json!(["seats"]), Value::Null)).unwrap(), "version: 1\npreset: standard\n");
    let solo = set("version: 1\npreset: solo\n", json!(["teams", 0, "name"]), json!("Main")).unwrap();
    assert_eq!(solo, "version: 1\npreset: solo\nteams:\n  - id: core\n    name: Main\n    lead: tech-lead\n    owns:\n      - \"**\"\n");
}

#[test]
fn rows_are_added_and_taken_away() {
    let text = edited(Some("version: 1\n"), op("add", json!(["riskyPaths"]), json!("db/**"))).unwrap();
    let text = edited(Some(&text), op("add", json!(["riskyPaths"]), json!("infra/**"))).unwrap();
    assert_eq!(text, "version: 1\nriskyPaths:\n  - db/**\n  - infra/**\n");
    assert_eq!(edited(Some(&text), op("unset", json!(["riskyPaths", 0]), Value::Null)).unwrap(), "version: 1\nriskyPaths:\n  - infra/**\n");
    // What is not there is gone already.
    assert_eq!(edited(Some("version: 1\n"), op("unset", json!(["models", "low"]), Value::Null)).unwrap(), "version: 1\n");
    let seat = json!({ "id": "eve", "charter": "engineer", "team": "core" });
    assert!(edited(None, op("add", json!(["seats"]), seat)).unwrap().ends_with("  - id: eve\n    charter: engineer\n    team: core\n"));
}

#[test]
fn an_edit_that_breaks_the_organisation_is_refused() {
    let error = |result: Result<String>| result.unwrap_err().to_string();
    assert!(error(edited(Some("version: 1\n"), op("unset", json!(["seats", 8]), Value::Null))).contains("release"));
    let refused = [
        set("version: 1\n", json!(["headcount", "seatsInFlight"]), json!(99)),
        edited(Some("version: 1\n"), op("add", json!(["riskyPaths"]), json!("../outside/**"))),
        set("version: 1\n", json!(["worktree", "link"]), json!(["../x"])),
        set("version: 1\nheadcount: 3\n", json!(["headcount", "worktrees"]), json!(3)),
        set("version: 1\n", json!(["riskyPaths", 3]), json!("a/**")),
    ];
    assert!(refused.iter().all(Result::is_err));
    assert!(error(set("a: [", json!(["seats"]), json!([]))).contains("is not valid YAML"));
    assert!(error(set("- 1\n", json!(["seats"]), json!([]))).contains("is not a map"));
    let many = vec![op("unset", json!(["seats"]), Value::Null); 51];
    assert_eq!(error(edit(None, &many, &CharterSet::builtin(), OrgPreset::Standard)), "too many changes at once");
}

#[test]
fn only_known_settings_can_be_edited() {
    for path in [
        json!(["version"]),
        json!(["__proto__", "x"]),
        json!(["seats", -1]),
        json!(["seats", 0.5]),
        json!(["teams", "constructor!"]),
        json!(["seats", 0, "a", "b", "c"]),
        json!([]),
    ] {
        assert_eq!(set("version: 1\n", path.clone(), json!(1)).unwrap_err().to_string(), "not an editable org.yaml setting", "{path}");
    }
}

/// An empty workspace and an empty `~/.knoxcoder`.
struct Page {
    dir: TempDir,
    ide: FileSystemIde,
    _global: GlobalDir,
}

impl Page {
    fn new() -> Self {
        let dir = TempDir::new("org-config");
        let ide = FileSystemIde::new(uri::from_path(dir.path()));
        Self { dir, ide, _global: GlobalDir::new() }
    }

    fn config(&self) -> OrgConfig<'_> {
        OrgConfig { ide: &self.ide, preset: PresetSetting::Preset(OrgPreset::Standard), agents: Vec::new() }
    }

    fn files(&self) -> OrgFiles {
        OrgFiles::new(self.dir.path())
    }
}

#[tokio::test]
async fn the_page_shows_the_preset_and_opens_no_store() {
    let page = Page::new();
    let config = page.config().read().await;
    assert_eq!((config.preset.as_str(), config.errors.len(), config.seats_from_file, config.teams_from_file), ("standard", 0, false, false));
    assert_eq!((config.file.exists, config.file.hash.as_str()), (false, ""));
    assert!(config.problem.unwrap().contains("not a git repository"));
    let engineer = config.charters.iter().find(|charter| charter.name == "engineer").unwrap();
    assert_eq!((engineer.seats.clone(), engineer.origin.as_str()), (strings(&["engineer-1", "engineer-2"]), "builtin"));
    assert_eq!(config.seats.iter().find(|seat| seat.charter == "engineer").unwrap().count, Some(2));
    assert_eq!((config.headcount.seats_in_flight, config.headcount_caps.seats_in_flight, config.epic_tokens), (3, 8, 2_000_000));
    assert!(!org_root().exists() && page.files().read_org_yaml().unwrap().is_none());
}

#[tokio::test]
async fn an_edit_on_an_older_text_is_refused() {
    let page = Page::new();
    let seats = |count: u32| [op("set", json!(["headcount", "seatsInFlight"]), json!(count))];
    let first = page.config().write("", &seats(2)).await;
    assert_eq!((first.ok, first.config.unwrap().headcount.seats_in_flight), (true, 2));
    let stale = page.config().write("", &seats(5)).await;
    assert_eq!((stale.ok, stale.config.unwrap().headcount.seats_in_flight), (false, 2));
    assert!(stale.error.unwrap().contains("changed since this page read it"));
    assert!(page.files().read_org_yaml().unwrap().unwrap().contains("seatsInFlight: 2"));
}

#[tokio::test]
async fn a_file_stays_when_the_edit_would_break_it() {
    let page = Page::new();
    let text = "version: 1 # keep\n";
    page.files().write_org_yaml(text).unwrap();
    assert!(!page.config().write(&text_hash(Some(text)), &[op("set", json!(["seats"]), json!([]))]).await.ok);
    assert_eq!(page.files().read_org_yaml().unwrap().as_deref(), Some(text));
}

#[tokio::test]
async fn the_page_says_why_a_file_does_not_load() {
    let page = Page::new();
    page.files().write_org_yaml("version: 1\nseats: [").unwrap();
    assert!(!page.config().read().await.errors.is_empty());
    page.files().write_org_yaml("version: 2\n").unwrap();
    assert!(page.config().read().await.errors[0].contains("version"));
    page.files().write_org_yaml("version: 1\nheadcount: { seatsInFlight: 6, worktrees: 2 }\n").unwrap();
    let config = page.config().read().await;
    assert_eq!((config.headcount.worktrees, config.errors.len()), (2, 1));
}

#[tokio::test]
async fn a_charter_is_copied_into_the_workspace_once() {
    let page = Page::new();
    let copied = page.config().customize("engineer").await;
    let origin = |result: &OrgCharterResult| result.config.as_ref().unwrap().charters.iter().find(|charter| charter.name == "engineer").unwrap().origin.clone();
    assert_eq!((copied.ok, origin(&copied)), (true, "workspace".into()));
    let text = page.files().read_charter("engineer").unwrap().unwrap();
    assert_eq!(Some(text.as_str()), shipped_text("builtin/engineer.md"));
    page.files().write_charter("engineer", &format!("{text}\nmine\n")).unwrap();
    assert!(page.config().customize("engineer").await.ok);
    assert!(page.files().read_charter("engineer").unwrap().unwrap().ends_with("mine\n"));
    assert_eq!(page.config().customize("../../x").await.error.as_deref(), Some("No such role."));
}

#[test]
fn insights_show_the_roadmap_and_the_seats() {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    let item = |n: u32, epic: Option<&str>, skipped| RoadmapItem {
        id: format!("it-{n}"),
        title: format!("Item {n}"),
        intent: "x".into(),
        milestone: "ms-1".into(),
        deps: Vec::new(),
        epic_id: epic.map(str::to_string),
        skipped,
    };
    let roadmap = Roadmap {
        schema_version: SCHEMA_VERSION,
        id: "RM-1".into(),
        title: "Quarter".into(),
        goal: "Ship".into(),
        period: Period { start: T, end: T + 1 },
        budget: Some(Budget { tokens: Some(500), cost_usd: None }),
        milestones: vec![Milestone { id: "ms-1".into(), title: "First".into(), due: None }],
        items: vec![item(1, Some("EP-1"), None), item(2, None, None), item(3, None, Some(ItemSkipped::FastPath))],
        state: RoadmapState::Active,
        author: "head-of-engineering".into(),
        last_weekly_report_at: None,
        created_at: T,
        updated_at: T,
    };
    store.put(&epic(1), PM).unwrap();
    store.put(&Ticket { epic_id: Some("EP-1".into()), ..ticket(1) }, PM).unwrap();
    store.put(&session_row(1, "engineer-1", Some("KX-1"), 40), PM).unwrap();
    store.put(&session_row(2, "engineer-1", Some("KX-2"), 5), PM).unwrap();
    assert!(insights(&office).unwrap().roadmap.is_none());
    store.put(&roadmap, PM).unwrap();
    let OrgInsights { roadmap, scorecards } = insights(&office).unwrap();
    let roadmap = roadmap.unwrap();
    assert_eq!((roadmap.spent_tokens, roadmap.budget_tokens), (40, Some(500)));
    let items: Vec<_> = roadmap.items.iter().map(|item| (item.milestone.as_str(), item.state.as_str())).collect();
    assert_eq!(items, [("First", "open"), ("First", "planned"), ("First", "fast_path")]);
    assert_eq!(scorecards.iter().map(|card| (card.seat.as_str(), card.role.as_str(), card.tokens)).collect::<Vec<_>>(), [("engineer-1", "engineer", 45)]);
}

#[test]
fn both_languages_have_every_text() {
    assert_eq!(TEXTS.untranslated(), Vec::<&str>::new());
    assert_eq!(TEXTS.translate(Language::Chinese, "org.noSuchRole", &[]), "没有这个角色。");
}
