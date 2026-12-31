// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The seats by team, with what they work on (`widget/org/chart.ts`, ORG-042).

use knox_types::protocol::org::{OrgBoardSeat, OrgHolder, OrgSeatStatus};
use knox_util::js;

use crate::text::{Text, Tone};

/// From the top of the chart to its bottom: who leads, who builds, and the shared services.
const ROLES: [&str; 13] = [
    "head-of-engineering",
    "product-manager",
    "architect",
    "engineering-manager",
    "qa",
    "security",
    "tech-lead",
    "engineer",
    "release",
    "sre",
    "writer",
    "librarian",
    "scout",
];

pub(super) fn tier_label(tier: Text) -> Text {
    Text::Key("orgTier", vec![("tier", tier)])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub id: String,
    pub role: Text,
    pub tier: Text,
    pub is_human: bool,
    pub status: OrgSeatStatus,
    pub ticket_id: Option<String>,
    pub model: Option<String>,
    pub is_on_demand: bool,
    pub is_background: bool,
}

impl Seat {
    pub fn status_key(&self) -> &'static str {
        match self.status {
            OrgSeatStatus::Idle => "orgSeatStatus_idle",
            OrgSeatStatus::Working => "orgSeatStatus_working",
            OrgSeatStatus::Waiting => "orgSeatStatus_waiting",
            OrgSeatStatus::Parked => "orgSeatStatus_parked",
        }
    }

    pub fn status_tone(&self) -> Tone {
        match self.status {
            OrgSeatStatus::Idle => Tone::Muted,
            OrgSeatStatus::Working => Tone::Green,
            OrgSeatStatus::Waiting => Tone::Yellow,
            OrgSeatStatus::Parked => Tone::Red,
        }
    }

    /// For a screen reader.
    pub fn label(&self) -> Text {
        let mut parts = vec![Text::Plain(self.id.clone()), self.role.clone(), Text::key(self.status_key()), self.tier.clone()];
        parts.extend(self.ticket_id.as_ref().map(|id| Text::with("orgWorkingOn", &[("id", id)])));
        parts.extend(self.is_human.then(|| Text::key("orgHumanSeat")));
        Text::Joined(", ", parts)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Team {
    /// `None` for leadership and shared services, which come first.
    pub name: Option<String>,
    pub seats: Vec<Seat>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chart {
    pub teams: Vec<Team>,
    seats: usize,
    pub(super) working: usize,
}

impl Chart {
    /// `teams` are ids and names.
    pub(super) fn new(mut seats: Vec<OrgBoardSeat>, teams: &[(String, String)]) -> Self {
        let rank = |seat: &OrgBoardSeat| ROLES.iter().position(|role| *role == seat.role).unwrap_or(ROLES.len());
        seats.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| js::locale_compare(&a.id, &b.id)));
        let of_team = |team: &str| seats.iter().filter(|seat| seat.team.as_deref().unwrap_or_default() == team).map(Seat::from).collect::<Vec<_>>();
        let leaders = Team { name: None, seats: of_team("") };
        let teams = teams.iter().map(|(id, name)| Team { name: Some(name.clone()), seats: of_team(id) });
        Self {
            teams: std::iter::once(leaders).chain(teams).filter(|team| !team.seats.is_empty()).collect(),
            working: seats.iter().filter(|seat| seat.status == OrgSeatStatus::Working).count(),
            seats: seats.len(),
        }
    }

    pub fn summary(&self) -> Text {
        Text::with("orgChartSummary", &[("seats", &self.seats), ("working", &self.working)])
    }
}

impl From<&OrgBoardSeat> for Seat {
    fn from(seat: &OrgBoardSeat) -> Self {
        let set = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        Self {
            id: seat.id.clone(),
            role: Text::of("orgRole_", &seat.role),
            tier: tier_label(if seat.tier.is_empty() { "mid" } else { &seat.tier }.into()),
            is_human: seat.holder == OrgHolder::Human,
            status: seat.status,
            ticket_id: set(&seat.ticket_id),
            model: set(&seat.model),
            is_on_demand: seat.on_demand,
            is_background: seat.background,
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::json;

    use super::*;

    #[test]
    fn leaders_come_first() {
        let seats = json!([
            { "id": "engineer-2", "role": "engineer", "team": "core" },
            { "id": "engineer-1", "role": "engineer", "team": "core", "status": "working", "ticketId": "KX-1" },
            { "id": "lead", "role": "tech-lead", "team": "core", "tier": "top", "holder": "human", "status": "waiting", "ticketId": "KX-4" },
            { "id": "scout", "role": "scout" },
            { "id": "hoe", "role": "head-of-engineering" },
            { "id": "lost", "role": "engineer", "team": "gone" },
        ]);
        let chart = Chart::new(serde_json::from_value(seats).unwrap(), &[("web".into(), "Web".into()), ("core".into(), "Core".into())]);
        let shown: Vec<(Option<&str>, Vec<&str>)> =
            chart.teams.iter().map(|team| (team.name.as_deref(), team.seats.iter().map(|seat| seat.id.as_str()).collect())).collect();
        assert_eq!(shown, [(None, vec!["hoe", "scout"]), (Some("Core"), vec!["lead", "engineer-1", "engineer-2"])]);
        assert_eq!(chart.summary().show(Language::English), "6 seats, 1 working");
        let label = chart.teams[1].seats[0].label().show(Language::English);
        assert_eq!(label, "lead, Tech Lead, Waiting, Tier top, Working on KX-4, Held by a person");
        assert!(ROLES.iter().all(|role| matches!(Text::of("orgRole_", role), Text::Key(..))));
    }
}
