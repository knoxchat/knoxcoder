// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's Department as its pages show it (`common/knoxGuiOrg.ts`, ORG-040 to ORG-048). Nothing here decides what may
//! happen to a ticket: the core offers the moves, and its guards check every action again (contract I-2).

pub mod board;
pub mod chart;
pub mod detail;
pub mod inbox;
pub mod ledger;
pub mod settings;

use indexmap::IndexSet;
use knox_types::protocol::org::{OrgBudgetBar, OrgOracleBadge};
use knox_util::js;

use crate::input::keys::Key;
use crate::session_list::local;
use crate::text::{Text, Tone};

/// The command that opens the Department's editor, with a ticket when it has an argument.
pub const OPEN_DEPARTMENT: &str = "workbench.action.knox.openDepartment";

/// How a button looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Plain,
    Primary,
    Danger,
}

/// The pages of the Department.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OrgTab {
    #[default]
    Board,
    Chart,
    Inbox,
    Ledger,
}

impl OrgTab {
    pub const ALL: [Self; 4] = [Self::Board, Self::Chart, Self::Inbox, Self::Ledger];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Board => "orgTabBoard",
            Self::Chart => "orgTabChart",
            Self::Inbox => "orgTabInbox",
            Self::Ledger => "orgTabLedger",
        }
    }

    /// The page that an arrow, Home or End goes to in the row of tabs.
    pub fn after(self, key: Key) -> Option<Self> {
        key.next_tab(self as usize, Self::ALL.len()).map(|next| Self::ALL[next])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    P0,
    P1,
    #[default]
    P2,
    P3,
}

impl Priority {
    pub const ALL: [Self; 4] = [Self::P0, Self::P1, Self::P2, Self::P3];

    pub fn name(self) -> &'static str {
        ["P0", "P1", "P2", "P3"][self as usize]
    }

    pub fn tone(self) -> Tone {
        [Tone::Red, Tone::Yellow, Tone::Muted, Tone::Muted][self as usize]
    }
}

impl From<&str> for Priority {
    fn from(name: &str) -> Self {
        Self::ALL.into_iter().find(|priority| priority.name() == name).unwrap_or_default()
    }
}

/// How dangerous a change is, by the rules of the core.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Risk {
    L0,
    #[default]
    L1,
    L2,
    L3,
}

impl Risk {
    const ALL: [Self; 4] = [Self::L0, Self::L1, Self::L2, Self::L3];

    pub fn name(self) -> &'static str {
        ["L0", "L1", "L2", "L3"][self as usize]
    }

    pub fn tone(self) -> Tone {
        [Tone::Muted, Tone::Muted, Tone::Yellow, Tone::Red][self as usize]
    }

    pub fn label(self) -> Text {
        Text::with("orgRiskLevel", &[("level", &self.name())])
    }
}

impl From<&str> for Risk {
    fn from(name: &str) -> Self {
        Self::ALL.into_iter().find(|risk| risk.name() == name).unwrap_or_default()
    }
}

/// How the last check of a change went: its text, its Lucide icon and its colour.
pub fn oracle_look(oracle: OrgOracleBadge) -> (&'static str, &'static str, Tone) {
    match oracle {
        OrgOracleBadge::Pass => ("orgOracle_pass", "circle-check", Tone::Green),
        OrgOracleBadge::Fail => ("orgOracle_fail", "circle-x", Tone::Red),
        OrgOracleBadge::Unverified => ("orgOracle_unverified", "alert-circle", Tone::Yellow),
        OrgOracleBadge::None => ("orgOracle_none", "minus", Tone::Muted),
    }
}

/// At 80% a seat writes a handoff, at 100% the ticket is parked (contract I-8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BudgetLevel {
    /// There is no allowance, so there is no bar.
    #[default]
    None,
    Ok,
    Warn,
    Over,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    /// 0 to 100 of the allowance.
    pub percent: Option<u8>,
    pub level: BudgetLevel,
    /// `8.0k / 10k · $0.25`
    pub amounts: String,
    used: u64,
}

impl From<&OrgBudgetBar> for Budget {
    fn from(budget: &OrgBudgetBar) -> Self {
        let allowance = budget.allowance_tokens.filter(|allowance| *allowance > 0);
        let percent = allowance.map(|allowance| js::round(budget.used_tokens as f64 / allowance as f64 * 100.0).min(100.0) as u8);
        let level = match percent {
            None => BudgetLevel::None,
            Some(100..) => BudgetLevel::Over,
            Some(80..) => BudgetLevel::Warn,
            Some(_) => BudgetLevel::Ok,
        };
        let mut amounts = format_tokens(budget.used_tokens);
        if let Some(allowance) = allowance {
            amounts += &format!(" / {}", format_tokens(allowance));
        }
        if let Some(cost) = budget.cost_usd {
            amounts += &format!(" · {}", format_cost(cost));
        }
        Self { percent, level, amounts, used: budget.used_tokens }
    }
}

impl Budget {
    /// For a screen reader.
    pub fn label(&self) -> Text {
        match self.percent {
            Some(percent) => Text::with("orgBudgetUsed", &[("percent", &percent)]),
            None => Text::with("orgBudgetSpent", &[("tokens", &format_tokens(self.used))]),
        }
    }
}

/// `1.2k`
pub fn format_tokens(tokens: u64) -> String {
    let count = tokens as f64;
    match tokens {
        1_000_000.. => format!("{}M", js::to_fixed(count / 1_000_000.0, 1)),
        10_000.. => format!("{}k", js::round(count / 1_000.0)),
        1_000.. => format!("{}k", js::to_fixed(count / 1_000.0, 1)),
        _ => tokens.to_string(),
    }
}

/// `$0.25`
pub fn format_cost(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 { "<$0.01".into() } else { format!("${}", js::to_fixed(usd, 2)) }
}

/// `2m 5s`
pub fn format_duration(ms: u64) -> String {
    let seconds = js::round(ms as f64 / 1_000.0) as u64;
    match seconds / 60 {
        0 => format!("{seconds}s"),
        minutes @ 1..60 => format!("{minutes}m {}s", seconds % 60),
        minutes => format!("{}h {}m", minutes / 60, minutes % 60),
    }
}

/// `2026-01-05 16:30`, and nothing for a time that was not recorded.
pub fn format_time(time: i64) -> String {
    local(time).filter(|_| time != 0).map(|time| time.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// The tickets (`KX-12`) that a reply names, each once. The chat links them (ORG-045).
pub fn ticket_ids(text: &str) -> IndexSet<&str> {
    re!(r"\bKX-[1-9]\d{0,8}\b").find_iter(text).map(|id| id.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_list::when_local;
    use crate::text::assert_translated;

    fn budget(used: u64, allowance: Option<u64>) -> Budget {
        Budget::from(&OrgBudgetBar { used_tokens: used, allowance_tokens: allowance, cost_usd: None })
    }

    #[test]
    fn budgets_warn_at_80_and_100_percent() {
        for (used, allowance, percent, level) in [
            (50, None, None, BudgetLevel::None),
            (50, Some(0), None, BudgetLevel::None),
            (79, Some(100), Some(79), BudgetLevel::Ok),
            (80, Some(100), Some(80), BudgetLevel::Warn),
            (130, Some(100), Some(100), BudgetLevel::Over),
        ] {
            let budget = budget(used, allowance);
            assert_eq!((budget.percent, budget.level), (percent, level), "{used} of {allowance:?}");
        }
        let with_cost = OrgBudgetBar { used_tokens: 8_000, allowance_tokens: Some(10_000), cost_usd: Some(0.25) };
        assert_eq!(Budget::from(&with_cost).amounts, "8.0k / 10k · $0.25");
        assert_eq!(budget(900, None).label(), Text::with("orgBudgetSpent", &[("tokens", &"900")]));
    }

    /// The values are those of 2.x (`fixtures/org_formats.json`).
    #[test]
    fn numbers_as_in_2x() {
        let cases: serde_json::Value = serde_json::from_str(include_str!("../fixtures/org_formats.json")).unwrap();
        let check = |name: &str, format: &dyn Fn(f64) -> String| {
            for (value, expected) in cases[name].as_array().unwrap().iter().map(|case| (case[0].as_f64().unwrap(), &case[1])) {
                assert_eq!(format(value), *expected, "{name} {value}");
            }
        };
        check("tokens", &|value| format_tokens(value as u64));
        check("cost", &format_cost);
        check("duration", &|value| format_duration(value as u64));
        let time = when_local("2026-01-05T09:03:00");
        assert_eq!((format_time(time).as_str(), format_time(0).as_str()), ("2026-01-05 09:03", ""));
    }

    #[test]
    fn a_reply_names_tickets() {
        let ids = ticket_ids("Filed KX-12, KX-3 and KX-12 again; not KX-0 or XKX-4.");
        assert_eq!(ids.into_iter().collect::<Vec<_>>(), ["KX-12", "KX-3"]);
    }

    #[test]
    fn tabs_and_levels() {
        assert_translated(OrgTab::ALL.map(OrgTab::label_key));
        assert_eq!(
            (OrgTab::Board.after(Key::Right), OrgTab::Board.after(Key::Left), OrgTab::Inbox.after(Key::Up)),
            (Some(OrgTab::Chart), Some(OrgTab::Ledger), None)
        );
        assert_eq!([Priority::from("P0"), Priority::from("?")], [Priority::P0, Priority::P2]);
        assert_eq!([Risk::from("L3"), Risk::from("")], [Risk::L3, Risk::L1]);
        let oracles = [OrgOracleBadge::Pass, OrgOracleBadge::Fail, OrgOracleBadge::Unverified, OrgOracleBadge::None];
        assert_translated(oracles.map(|oracle| oracle_look(oracle).0));
    }
}
