// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The board: tickets by state, with a lane for each team (`widget/org/board.ts`, `page.ts`, ORG-041).

use std::collections::HashMap;

use knox_types::protocol::org::{OrgBoardCard, OrgBoardColumn, OrgBoardSnapshot, OrgOracleBadge};
use knox_util::js;

use super::chart::Chart;
use super::inbox::InboxItem;
use super::{Budget, Priority, Risk, oracle_look};
use crate::text::{Text, Tone};

/// Warnings of org.yaml that show above the page.
const WARNINGS: usize = 3;

pub fn column_key(column: OrgBoardColumn) -> &'static str {
    match column {
        OrgBoardColumn::Triaged => "orgColumn_triaged",
        OrgBoardColumn::NeedsDesign => "orgColumn_needs_design",
        OrgBoardColumn::Ready => "orgColumn_ready",
        OrgBoardColumn::InProgress => "orgColumn_in_progress",
        OrgBoardColumn::InReview => "orgColumn_in_review",
        OrgBoardColumn::Approved => "orgColumn_approved",
        OrgBoardColumn::Queued => "orgColumn_queued",
        OrgBoardColumn::Landed => "orgColumn_landed",
        OrgBoardColumn::Done => "orgColumn_done",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Blocked,
    Escalated,
    ChangesRequested,
}

impl Flag {
    fn parse(flag: &str) -> Option<Self> {
        Some(match flag {
            "blocked" => Self::Blocked,
            "escalated" => Self::Escalated,
            "changes_requested" => Self::ChangesRequested,
            _ => return None,
        })
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Blocked => "orgState_blocked",
            Self::Escalated => "orgState_escalated",
            Self::ChangesRequested => "orgState_changes_requested",
        }
    }

    pub fn tone(self) -> Tone {
        if self == Self::ChangesRequested { Tone::Yellow } else { Tone::Red }
    }
}

pub(super) fn assigned(seat: Option<&String>) -> Text {
    seat.map_or(Text::key("orgUnassigned"), |seat| Text::with("orgAssignedTo", &[("seat", seat)]))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: String,
    pub title: String,
    state: String,
    pub column: OrgBoardColumn,
    pub priority: Priority,
    pub risk: Risk,
    /// `2 pt`
    pub points: Option<Text>,
    pub assignee: Option<String>,
    team: Option<String>,
    epic_id: Option<String>,
    pub budget: Budget,
    pub oracle: OrgOracleBadge,
    /// How many of its acceptance criteria are met, and how many there are.
    pub criteria: (u32, u32),
    pub flag: Option<Flag>,
}

impl From<OrgBoardCard> for Card {
    fn from(card: OrgBoardCard) -> Self {
        let set = |text: Option<String>| text.filter(|text| !text.is_empty());
        Self {
            title: if card.title.is_empty() { card.id.clone() } else { card.title },
            id: card.id,
            state: card.state,
            column: card.column,
            priority: Priority::from(card.priority.as_str()),
            risk: Risk::from(card.risk.as_str()),
            points: card.estimate.filter(|points| *points != 0.0).map(|points| Text::with("orgPoints", &[("n", &js::number_to_string(points))])),
            assignee: set(card.assignee),
            team: set(card.team),
            epic_id: set(card.epic_id),
            budget: Budget::from(&card.budget),
            oracle: card.oracle,
            criteria: (card.ac_met, card.ac_total),
            flag: card.flag.as_deref().and_then(Flag::parse),
        }
    }
}

impl Card {
    pub fn criteria_label(&self) -> Text {
        Text::with("orgCriteriaMet", &[("met", &self.criteria.0), ("total", &self.criteria.1)])
    }

    /// For a screen reader: all that the colours say too (K-102).
    pub fn label(&self) -> Text {
        let parts = [
            Text::Plain(format!("{}: {}", self.id, self.title)),
            Text::of("orgState_", &self.state),
            self.priority.name().into(),
            self.risk.label(),
            assigned(self.assignee.as_ref()),
            Text::key(oracle_look(self.oracle).0),
            self.criteria_label(),
            self.budget.label(),
        ];
        Text::Joined(", ", parts.into_iter().chain(self.flag.map(|flag| Text::key(flag.label_key()))).collect())
    }
}

/// The tickets of a team.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lane {
    /// The name of the team. `None` for the tickets of no team, which come last.
    pub team: Option<String>,
    pub count: usize,
    /// Indexes in [`Board::cards`].
    columns: [Vec<usize>; OrgBoardColumn::ALL.len()],
}

impl Lane {
    fn name(&self) -> Text {
        self.team.clone().map_or(Text::key("orgNoTeam"), Text::Plain)
    }

    pub fn title(&self) -> Text {
        Text::line([self.name(), Text::Plain(self.count.to_string())])
    }

    pub fn cards(&self, column: OrgBoardColumn) -> &[usize] {
        &self.columns[column as usize]
    }

    /// For a screen reader.
    pub fn column_label(&self, column: OrgBoardColumn) -> Text {
        let count = Text::Plain(self.cards(column).len().to_string());
        Text::Key("orgColumnLabel", vec![("lane", self.name()), ("column", Text::key(column_key(column))), ("count", count)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EpicState {
    Open,
    Paused,
    /// Done or cancelled.
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Epic {
    pub id: String,
    pub title: String,
    state: EpicState,
}

/// Whether there is something to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BoardStatus {
    /// `knoxchat.org.enabled` is off.
    #[default]
    Off,
    /// The page has only the reason, and a button to try again.
    Failed(Text),
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    pub status: BoardStatus,
    pub preset: Option<String>,
    pub warnings: Vec<String>,
    pub is_paused: bool,
    pub columns: Vec<OrgBoardColumn>,
    pub cards: Vec<Card>,
    /// More than one can be chosen from.
    pub epics: Vec<Epic>,
    pub chart: Chart,
    pub inbox: Vec<InboxItem>,
    /// Ids and names, as org.yaml orders them.
    teams: Vec<(String, String)>,
}

impl From<OrgBoardSnapshot> for Board {
    fn from(board: OrgBoardSnapshot) -> Self {
        let status = match (board.enabled, board.ok) {
            (false, _) => BoardStatus::Off,
            (true, false) => BoardStatus::Failed(board.error.filter(|error| !error.is_empty()).map_or(Text::key("orgLoadFailed"), Text::Plain)),
            (true, true) => BoardStatus::Ready,
        };
        let named = |id: &str, name: String| if name.is_empty() { id.to_string() } else { name };
        let teams: Vec<(String, String)> = board.teams.into_iter().map(|team| (team.id.clone(), named(&team.id, team.name))).collect();
        let epics = board.epics.into_iter().map(|epic| Epic {
            title: named(&epic.id, epic.title),
            id: epic.id,
            state: match epic.state.as_str() {
                "open" => EpicState::Open,
                "paused" => EpicState::Paused,
                _ => EpicState::Closed,
            },
        });
        Self {
            status,
            preset: board.preset.filter(|preset| !preset.is_empty()),
            warnings: board.warnings.into_iter().take(WARNINGS).collect(),
            is_paused: board.paused,
            columns: if board.columns.is_empty() { OrgBoardColumn::ALL.to_vec() } else { board.columns },
            cards: board.cards.into_iter().map(Card::from).collect(),
            epics: epics.collect(),
            chart: Chart::new(board.seats, &teams),
            inbox: board.inbox.into_iter().filter_map(InboxItem::new).collect(),
            teams,
        }
    }
}

impl Board {
    pub(crate) fn failed(reason: String) -> Self {
        Self { status: BoardStatus::Failed(reason.into()), ..Self::default() }
    }

    pub fn is_on(&self) -> bool {
        self.status != BoardStatus::Off
    }

    /// The badge on Knox's icon and on the tab: what waits for the user (ORG-043).
    pub fn inbox_count(&self) -> usize {
        if self.is_on() { self.inbox.len() } else { 0 }
    }

    pub fn open_epics(&self) -> usize {
        self.epics.iter().filter(|epic| epic.state == EpicState::Open).count()
    }

    /// Pause and Resume show while there is an epic.
    pub fn can_pause(&self) -> bool {
        self.epics.iter().any(|epic| epic.state != EpicState::Closed)
    }

    /// Interrupted epics and tickets that are ready can go on (ORG-160). The core decides what really moves.
    pub fn can_continue(&self) -> bool {
        let is_open = |id: &str| self.epics.iter().any(|epic| epic.id == id && epic.state == EpicState::Open);
        let waits = |card: &Card| match &card.epic_id {
            Some(epic) => is_open(epic) && card.column != OrgBoardColumn::Done,
            None => card.state == "ready",
        };
        !self.is_paused && self.cards.iter().any(waits)
    }

    /// The tickets of one epic, or all. A lane without tickets is left out, but one lane always stays.
    pub(crate) fn lanes(&self, epic: Option<&str>) -> Vec<Lane> {
        let mut lanes: Vec<Lane> = self.teams.iter().map(|(_, name)| Lane { team: Some(name.clone()), ..Lane::default() }).collect();
        lanes.push(Lane::default());
        let by_team: HashMap<&str, usize> = self.teams.iter().enumerate().map(|(index, (id, _))| (id.as_str(), index)).collect();
        for (index, card) in self.cards.iter().enumerate().filter(|(_, card)| epic.is_none() || card.epic_id.as_deref() == epic) {
            let lane = card.team.as_deref().and_then(|team| by_team.get(team)).copied().unwrap_or(self.teams.len());
            lanes[lane].columns[card.column as usize].push(index);
            lanes[lane].count += 1;
        }
        lanes.retain(|lane| lane.count > 0);
        if lanes.is_empty() { vec![Lane::default()] } else { lanes }
    }

    /// What the settings show of the board. Only a change of it repaints them.
    pub(crate) fn summary(&self) -> impl PartialEq {
        (self.status.clone(), self.is_paused, self.inbox.len(), self.cards.len(), self.open_epics(), self.chart.working)
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::json;

    use super::*;
    use crate::text::assert_translated;

    fn board(value: serde_json::Value) -> Board {
        Board::from(serde_json::from_value::<OrgBoardSnapshot>(value).unwrap())
    }

    fn lanes(board: &Board, epic: Option<&str>) -> Vec<(Option<String>, usize)> {
        board.lanes(epic).into_iter().map(|lane| (lane.team, lane.count)).collect()
    }

    #[test]
    fn missing_values_have_defaults() {
        let shown = board(json!({
            "enabled": true, "ok": true, "seats": [{ "id": "s" }],
            "cards": [{ "id": "KX-1", "column": "ready", "oracle": "pass", "budget": { "usedTokens": 5 } }],
            "inbox": [{ "id": "DR-1", "kind": "decision", "options": [{ "id": "a" }] }, { "id": "X", "kind": "spam" }],
        }));
        let card = &shown.cards[0];
        assert_eq!((card.title.as_str(), card.priority, card.risk, card.oracle), ("KX-1", Priority::P2, Risk::L1, OrgOracleBadge::Pass));
        assert_eq!((shown.columns.len(), shown.inbox.len(), shown.inbox_count()), (9, 1, 1));
        let off = board(json!({ "enabled": false, "inbox": [{ "id": "DR-1", "kind": "decision" }] }));
        assert_eq!((off.status.clone(), off.inbox_count()), (BoardStatus::Off, 0));
        assert_eq!(board(json!({ "enabled": true })).status, BoardStatus::Failed(Text::key("orgLoadFailed")));
        assert_eq!(board(json!({ "enabled": true, "error": "no git" })).status, BoardStatus::Failed("no git".into()));
    }

    #[test]
    fn lanes_follow_the_teams() {
        let shown = board(json!({
            "enabled": true, "ok": true,
            "teams": [{ "id": "web", "name": "Web" }, { "id": "core", "name": "Core" }, { "id": "empty", "name": "Empty" }],
            "cards": [
                { "id": "KX-1", "column": "ready", "team": "core", "epicId": "EP-1" },
                { "id": "KX-2", "column": "done", "team": "web", "epicId": "EP-2" },
                { "id": "KX-3", "column": "ready", "epicId": "EP-1" },
            ],
        }));
        let (web, core) = (Some("Web".to_string()), Some("Core".to_string()));
        assert_eq!(lanes(&shown, None), [(web, 1), (core.clone(), 1), (None, 1)]);
        assert_eq!(lanes(&shown, Some("EP-1")), [(core, 1), (None, 1)]);
        assert_eq!(lanes(&shown, Some("EP-9")), [(None, 0)], "an empty board keeps one lane");
        let lane = &shown.lanes(None)[1];
        assert_eq!((lane.cards(OrgBoardColumn::Ready), lane.cards(OrgBoardColumn::Done)), (&[0][..], &[][..]));
        assert_eq!(lane.column_label(OrgBoardColumn::Ready).show(Language::English), "Core, Ready, 1 tickets");
        assert_eq!(shown.lanes(None)[2].title().show(Language::English), "No team · 1");
    }

    /// K-102.
    #[test]
    fn a_card_says_what_its_colours_say() {
        let shown = board(json!({ "enabled": true, "ok": true, "cards": [{
            "id": "KX-4", "title": "T", "column": "in_progress", "state": "changes_requested", "priority": "P0", "risk": "L3", "oracle": "fail",
            "acMet": 0, "acTotal": 3, "flag": "changes_requested", "budget": { "usedTokens": 900, "allowanceTokens": 1000 },
        }] }));
        let label = shown.cards[0].label().show(Language::English);
        assert_eq!(label, "KX-4: T, Changes requested, P0, Risk L3, Unassigned, Oracle failed, 0 of 3 criteria met, 90% of budget used, Changes requested");
    }

    /// ORG-160.
    #[test]
    fn work_that_waits_can_go_on() {
        let with = |epic: &str, card: serde_json::Value, paused: bool| {
            let epics = json!([{ "id": "EP-1", "title": "Flag", "state": epic }]);
            board(json!({ "enabled": true, "ok": true, "paused": paused, "epics": epics, "cards": [card] }))
        };
        let in_epic = json!({ "id": "KX-1", "state": "in_review", "column": "in_review", "epicId": "EP-1" });
        let ready = json!({ "id": "KX-2", "state": "ready", "column": "ready" });
        assert!(with("open", in_epic.clone(), false).can_continue());
        assert!(!with("open", in_epic.clone(), true).can_continue(), "Resume is the way on");
        assert!(!with("done", in_epic.clone(), false).can_continue());
        assert!(with("done", ready, false).can_continue(), "a ready ticket outside an epic");
        assert_eq!([with("paused", in_epic.clone(), true).can_pause(), with("done", in_epic, false).can_pause()], [true, false]);
    }

    #[test]
    fn everything_has_a_text() {
        assert_translated(OrgBoardColumn::ALL.map(column_key));
        assert_translated([Flag::Blocked, Flag::Escalated, Flag::ChangesRequested].map(Flag::label_key));
        let states = "intake triaged needs_design design_review ready in_progress in_review changes_requested approved qa security_review queued landing \
            landed accepted done blocked cancelled escalated";
        for state in states.split_whitespace() {
            assert!(matches!(Text::of("orgState_", state), Text::Key(..)), "{state}");
        }
    }
}
