// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::store::By;
use crate::testing::{TestStore, chart, strings, ticket};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::TempDir;

fn build(file: &Value) -> ChartResult {
    OrgChart::build(Some(file), &CharterSet::builtin(), &BuildOptions::default())
}

fn messages(result: ChartResult) -> String {
    let errors = result.expect_err("the file is broken");
    assert!(errors.iter().all(|error| error.fatal));
    errors.into_iter().map(|error| error.message).collect::<Vec<_>>().join("\n")
}

fn seat_ids(chart: &OrgChart) -> Vec<&str> {
    chart.seats.iter().map(StaffedSeat::id).collect()
}

#[test]
fn every_preset_is_a_valid_chart() {
    for preset in OrgPreset::ALL {
        let chart = chart(*preset);
        assert!(chart.preset == *preset && !chart.from_file);
        assert_eq!(chart.seats.iter().filter(|seat| seat.role() == OrgRole::HeadOfEngineering).count(), 1);
        assert!(chart.seats.iter().any(|seat| seat.role() == OrgRole::Release));
        assert_eq!(chart.headcount, Headcount { seats_in_flight: 3, worktrees: 6, background: 2 });
        assert!(chart.risky_paths.iter().any(|glob| glob == ".github/**"));
        assert_eq!(chart.models, Models::default());
    }
}

#[test]
fn solo_is_small_and_standard_has_every_role() {
    assert_eq!(chart(OrgPreset::Solo).seats.len(), 4);
    let standard = chart(OrgPreset::Standard);
    for id in ["engineer-1", "engineer-2", "scout-2"] {
        assert!(standard.seat(id).is_some(), "{id}");
    }
    assert!(standard.seat("security").unwrap().on_demand && standard.seat("librarian").unwrap().background);
    let core = standard.teams.iter().find(|team| team.id == "core").unwrap();
    assert!(core.lead.as_deref() == Some("tech-lead") && core.seats.iter().any(|seat| seat == "engineer-1"));
    let engineer = &standard.seat("engineer-1").unwrap().seat;
    assert_eq!(engineer.memory_scope, ["project", "role:engineer", "team:core"]);
    assert_eq!(engineer.status, SeatStatus::Idle);
    assert_eq!(standard.staffed_seat("nobody").unwrap_err().to_string(), "no seat nobody in the org chart");
}

#[test]
fn rust_and_systems_need_their_own_charters() {
    let options = BuildOptions { preset: Some(OrgPreset::Rust), source: None };
    assert!(OrgChart::build(None, &CharterSet::builtin(), &options).is_err());
    let rust = chart(OrgPreset::Rust);
    assert_eq!(rust.teams[0].lead.as_deref(), Some("rust-reviewer"));
    assert!(seat_ids(&rust).contains(&"borrowck-specialist"));
    assert!(chart(OrgPreset::Systems).risky_paths.iter().any(|glob| glob == "**/Kconfig"));
}

#[test]
fn auto_follows_the_workspace() {
    let hints = |systems, cargo| WorkspaceHints { systems, cargo, ..WorkspaceHints::default() };
    for (setting, hints, preset) in [
        ("auto", hints(true, true), OrgPreset::Systems),
        ("auto", hints(false, true), OrgPreset::Rust),
        ("auto", hints(false, false), OrgPreset::Standard),
        ("solo", hints(true, true), OrgPreset::Solo),
        ("nonsense", hints(false, false), OrgPreset::Standard),
    ] {
        assert_eq!(PresetSetting::parse(setting).unwrap_or_default().resolve(hints), preset, "{setting}");
    }
}

fn good() -> Value {
    json!({
        "version": 1,
        "headcount": {"seatsInFlight": 4, "worktrees": 8},
        "riskyPaths": ["src/billing/**"],
        "teams": [
            {"id": "backend", "name": "Backend", "lead": "be-lead", "owns": ["src/server/**"]},
            {"id": "web", "name": "Web", "lead": "web-lead", "owns": ["src/web/**"]},
        ],
        "seats": [
            {"id": "hoe", "charter": "head-of-engineering"},
            {"id": "be-lead", "charter": "tech-lead", "team": "backend"},
            {"id": "web-lead", "charter": "tech-lead", "team": "web"},
            {"id": "be", "charter": "engineer", "team": "backend", "count": 2, "tier": "top"},
            {"id": "rel", "charter": "release"},
            {"id": "alice", "charter": "tech-lead", "team": "web", "holder": "human"},
        ],
    })
}

#[test]
fn a_file_describes_its_own_organisation() {
    let (chart, warnings) = build(&good()).unwrap();
    assert!(chart.from_file && warnings.is_empty());
    assert_eq!(chart.headcount, Headcount { seats_in_flight: 4, worktrees: 8, background: 2 });
    for glob in ["src/billing/**", ".github/**"] {
        assert!(chart.risky_paths.iter().any(|risky| risky == glob));
    }
    assert_eq!(chart.seat("be-2").unwrap().seat.tier, SeatTier::Top);
    assert_eq!(chart.seat("alice").unwrap().seat.holder, Holder::Human);
    assert_eq!(chart.teams.iter().find(|team| team.id == "web").unwrap().seats, ["web-lead", "alice"]);
    // A person is no agent to staff.
    assert_eq!(chart.seats_with_role(OrgRole::TechLead).map(StaffedSeat::id).collect::<Vec<_>>(), ["be-lead", "web-lead"]);
}

#[test]
fn a_broken_file_gives_no_chart() {
    type Change = fn(&mut Value);
    let changes: &[(&str, Change)] = &[
        ("extra", |file| file["extra"] = json!(1)),
        ("version", |file| file["version"] = json!(2)),
        ("unknown charter \"wizard\"", |file| add(file, json!({"charter": "wizard"}))),
        ("unknown team", |file| add(file, json!({"id": "x", "charter": "qa", "team": "nope"}))),
        ("duplicate seat", |file| add(file, json!({"id": "rel", "charter": "release"}))),
        ("reserved", |file| add(file, json!({"id": "ceo", "charter": "qa"}))),
        ("release seat", |file| drop(file["seats"].as_array_mut().unwrap().remove(4))),
        ("exactly one head-of-engineering", |file| add(file, json!({"id": "hoe2", "charter": "head-of-engineering"}))),
        ("not on the team", |file| file["teams"][0]["lead"] = json!("web-lead")),
        ("tech-lead charter", |file| file["teams"][0]["lead"] = json!("be-1")),
        ("seatsInFlight", |file| file["headcount"] = json!({"seatsInFlight": 9})),
        ("worktrees", |file| file["headcount"] = json!({"seatsInFlight": 6, "worktrees": 2})),
        ("workspace-relative", |file| file["teams"][0]["owns"] = json!(["../x/**"])),
        ("workspace-relative", |file| file["riskyPaths"] = json!(["/etc/**"])),
        ("models", |file| file["models"] = json!({"pins": {"wizard": "x"}})),
    ];
    for (expected, change) in changes {
        let mut file = good();
        change(&mut file);
        let found = messages(build(&file));
        assert!(found.contains(expected), "{expected}: {found}");
    }

    fn add(file: &mut Value, seat: Value) {
        file["seats"].as_array_mut().unwrap().push(seat);
    }
}

#[test]
fn yaml_has_one_value_or_an_error() {
    assert!(parse_org_yaml("version: 1\nseats: [\n", "org.yaml").unwrap_err()[0].message.starts_with("org.yaml: "));
    assert!(parse_org_yaml("version: 1\nversion: 1\n", "org.yaml").is_err());
    assert_eq!(parse_org_yaml("version: 1\npreset: solo\n", "org.yaml").unwrap(), json!({"version": 1, "preset": "solo"}));
}

#[test]
fn models_have_tiers_and_pins() {
    let models = json!({"low": ["haiku"], "top": ["opus"], "pins": {"tech-lead": "opus"}});
    let (chart, _) = build(&json!({"version": 1, "models": models})).unwrap();
    let pins = [(OrgRole::TechLead, "opus".to_string())].into_iter().collect();
    assert_eq!(chart.models, Models { low: strings(&["haiku"]), mid: Vec::new(), top: strings(&["opus"]), pins });
    assert_eq!(chart.models.of_tier(SeatTier::Top), ["opus"]);
}

#[tokio::test]
async fn the_file_of_the_workspace_comes_before_the_preset() {
    let dir = TempDir::new("org-yaml");
    let ide = FileSystemIde::new(uri::from_path(dir.path()));
    let load = async |setting| OrgChart::load(&ide, &CharterSet::builtin(), setting).await;
    std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
    let (auto, _) = load(PresetSetting::Auto).await.unwrap();
    assert!(auto.preset == OrgPreset::Rust && !auto.from_file);
    let file = dir.path().join(WORKSPACE_ORG_YAML);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "version: 1\npreset: solo\n").unwrap();
    let (solo, _) = load(PresetSetting::Preset(OrgPreset::Standard)).await.unwrap();
    assert!(solo.preset == OrgPreset::Solo && solo.from_file);
    std::fs::write(&file, "version: 1\nseats: 3\n").unwrap();
    assert!(load(PresetSetting::Auto).await.is_err());
}

#[test]
fn work_goes_to_the_seat_with_the_least_of_it() {
    let store = TestStore::new();
    let chart = chart(OrgPreset::Standard);
    let pick = |exclude: &[&str], prefer: &[&str]| {
        let seat = chart.pick_seat(&store, OrgRole::Engineer, exclude, prefer).unwrap();
        seat.map(|seat| seat.id().to_string())
    };
    assert_eq!(pick(&[], &[]).as_deref(), Some("engineer-1"));
    let busy = Ticket { assignee: Some("engineer-1".into()), state: TicketState::InProgress, ..ticket(1) };
    store.put(&busy, By::new("engineering-manager")).unwrap();
    assert_eq!(pick(&[], &[]).as_deref(), Some("engineer-2"));
    assert_eq!(pick(&["engineer-2"], &[]).as_deref(), Some("engineer-1"));
    assert_eq!(pick(&[], &["qa", "engineer-1"]).as_deref(), Some("engineer-1"));
    assert_eq!(pick(&["engineer-1", "engineer-2"], &["engineer-1"]), None);
}
