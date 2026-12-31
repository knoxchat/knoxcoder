// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the seats spent, by epic, seat and model (`widget/org/ledger.ts`, ORG-047).

use knox_types::protocol::org::{OrgLedgerGroup, OrgLedgerRow, OrgLedgerSummary};

use super::{format_cost, format_duration, format_time, format_tokens};
use crate::text::Text;

const NO_COST: &str = "—";

/// The columns of a table, after the one that names the epic, the seat or the model.
pub const COLUMNS: [&str; 7] = ["orgTokensIn", "orgTokensOut", "orgCost", "orgWallTime", "orgSteps", "orgSessions", "orgRedOracles"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    /// In the order of [`COLUMNS`].
    pub cells: [String; COLUMNS.len()],
    /// A check failed: the last cell is red.
    pub has_red: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub title_key: &'static str,
    /// The heading of the first column.
    pub key_label: &'static str,
    pub rows: Vec<Row>,
}

/// A session of a seat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub at: String,
    pub seat: String,
    pub ticket_id: Option<String>,
    pub model: String,
    /// `1.2k · 2m 5s · green`
    pub detail: Text,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ledger {
    /// Names and values.
    pub totals: [(&'static str, String); 5],
    /// No seat has run yet: only the totals show.
    pub is_empty: bool,
    pub tables: [Table; 3],
    pub recent: Vec<Session>,
}

pub(super) fn spent(row: &OrgLedgerRow) -> Text {
    format_tokens(row.tokens_in + row.tokens_out).into()
}

fn cost(group: &OrgLedgerGroup) -> String {
    group.cost_usd.map_or(NO_COST.into(), format_cost)
}

impl From<OrgLedgerGroup> for Row {
    fn from(group: OrgLedgerGroup) -> Self {
        Self {
            cells: [
                format_tokens(group.tokens_in),
                format_tokens(group.tokens_out),
                cost(&group),
                format_duration(group.wall_ms),
                group.steps.to_string(),
                group.sessions.to_string(),
                group.red_oracles.to_string(),
            ],
            has_red: group.red_oracles > 0,
            key: group.key,
        }
    }
}

impl From<OrgLedgerRow> for Session {
    fn from(row: OrgLedgerRow) -> Self {
        let oracle = row.oracle.as_deref().filter(|oracle| !oracle.is_empty()).map(|oracle| Text::of("orgLedgerOracle_", oracle));
        Self {
            at: format_time(row.at),
            detail: Text::line([spent(&row), format_duration(row.wall_ms).into()].into_iter().chain(oracle)),
            seat: row.seat,
            ticket_id: row.ticket_id.filter(|id| !id.is_empty()),
            model: row.model,
        }
    }
}

impl From<OrgLedgerSummary> for Ledger {
    fn from(ledger: OrgLedgerSummary) -> Self {
        let total = ledger.total;
        let table = |title_key, key_label, groups: Vec<OrgLedgerGroup>| Table { title_key, key_label, rows: groups.into_iter().map(Row::from).collect() };
        Self {
            totals: [
                ("orgTokens", format_tokens(total.tokens_in + total.tokens_out)),
                ("orgCost", cost(&total)),
                ("orgWallTime", format_duration(total.wall_ms)),
                ("orgSessions", total.sessions.to_string()),
                ("orgRedOracles", total.red_oracles.to_string()),
            ],
            is_empty: total.sessions == 0,
            tables: [
                table("orgByEpic", "orgEpic", ledger.by_epic),
                table("orgBySeat", "orgSeat", ledger.by_seat),
                table("orgByModel", "orgModel", ledger.by_model),
            ],
            recent: ledger.recent.into_iter().map(Session::from).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::json;

    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn totals_and_groups() {
        let group = |key: &str, wall: u64, cost: Option<f64>| json!({ "key": key, "tokensIn": 1000, "tokensOut": 500, "costUsd": cost, "wallMs": wall, "steps": 9, "sessions": 3, "redOracles": 1 });
        let recent = json!([{ "id": "LG-1", "seat": "engineer-1", "ticketId": "KX-1", "model": "m", "tokensIn": 1000, "tokensOut": 200, "wallMs": 125_000, "oracle": "pass" }]);
        let answer = json!({ "total": group("total", 60_000, Some(0.25)), "bySeat": [group("engineer-1", 1, None)], "recent": recent });
        let ledger = Ledger::from(serde_json::from_value::<OrgLedgerSummary>(answer).unwrap());
        assert_eq!(ledger.totals.each_ref().map(|(_, value)| value.as_str()), ["1.5k", "$0.25", "1m 0s", "3", "1"]);
        let row = &ledger.tables[1].rows[0];
        assert_eq!((row.key.as_str(), row.cells.each_ref().map(String::as_str), row.has_red), ("engineer-1", ["1.0k", "500", "—", "0s", "9", "3", "1"], true));
        assert_eq!((ledger.recent[0].detail.show(Language::English), ledger.recent[0].ticket_id.as_deref()), ("1.2k · 2m 5s · green".into(), Some("KX-1")));
        assert!(!ledger.is_empty && Ledger::from(OrgLedgerSummary::default()).is_empty);
        assert_translated(ledger.totals.each_ref().map(|(key, _)| *key).into_iter().chain(COLUMNS));
        assert_translated(ledger.tables.iter().flat_map(|table| [table.title_key, table.key_label]));
    }
}
