// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Bundles of checkpoints for others, and the log of what was done with them (`checkpoints/share.ts`).

use knox_types::protocol::host::{AuditRecord, SharedBundle};
use knox_util::js;

use super::Tone;
use crate::session_list::parse_time;
use crate::text::Text;

const SHORT_ID: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Fail,
    Partial,
}

impl Outcome {
    fn parse(outcome: &str) -> Self {
        match outcome {
            _ if outcome == "success" || outcome.contains("Success") => Self::Ok,
            _ if outcome == "failure" || outcome.contains("Failure") => Self::Fail,
            _ => Self::Partial,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Fail => "FAIL",
            Self::Partial => "PARTIAL",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub title: Text,
    /// The start of the machine's id, when it is known.
    pub machine: Option<String>,
    pub shared: Option<i64>,
    pub path: String,
    pub count: u32,
    /// The file is there still: it can be imported and shown.
    pub exists: bool,
}

impl From<SharedBundle> for Bundle {
    fn from(bundle: SharedBundle) -> Self {
        let is_known = !bundle.machine_id.is_empty() && bundle.machine_id != "unknown";
        Self {
            title: if bundle.description.is_empty() { Text::key("checkpointShare.untitled") } else { Text::Plain(bundle.description) },
            machine: is_known.then(|| js::truncate(&bundle.machine_id, SHORT_ID).into()),
            shared: parse_time(&bundle.shared_at),
            path: bundle.file_path,
            count: bundle.checkpoint_count,
            exists: bundle.exists,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRow {
    pub id: String,
    pub action: String,
    pub tone: Tone,
    /// `checkpoint/1a2b3c4d...`
    pub resource: String,
    /// `checkpoint / 1a2b3c4d5e6f`, in the open row.
    pub full_resource: String,
    pub outcome: Outcome,
    /// As the log has it.
    pub outcome_text: String,
    pub time: Option<i64>,
    pub machine: String,
    pub details: Option<String>,
}

fn tone(action: &str) -> Tone {
    let is = |words: [&str; 2]| words.iter().any(|word| action.contains(word));
    match () {
        () if is(["create", "share"]) => Tone::Green,
        () if is(["delete", "remove"]) => Tone::Red,
        () if is(["restore", "rollback"]) => Tone::Orange,
        () => Tone::Blue,
    }
}

impl From<AuditRecord> for AuditRow {
    fn from(record: AuditRecord) -> Self {
        Self {
            tone: tone(&record.action),
            resource: format!("{}/{}...", record.resource_type, js::truncate(&record.resource_id, SHORT_ID)),
            full_resource: format!("{} / {}", record.resource_type, record.resource_id),
            outcome: Outcome::parse(&record.outcome),
            outcome_text: record.outcome,
            time: parse_time(&record.timestamp),
            machine: if record.machine_id.is_empty() { record.user_id } else { record.machine_id },
            details: Some(record.details).filter(|details| !details.is_empty() && details != "{}"),
            action: record.action,
            id: record.id,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ShareView {
    pub is_loading: bool,
    /// The log shows, not the bundles.
    pub shows_audit: bool,
    pub bundles: Vec<Bundle>,
    pub audit: Vec<AuditRow>,
    /// The open row of the log.
    pub expanded: Option<String>,
}

impl ShareView {
    pub(crate) fn toggle(&mut self, id: &str) {
        let was_open = self.expanded.take_if(|expanded| expanded == id).is_some();
        self.expanded = (!was_open).then(|| id.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn tones_and_outcomes() {
        let tones = ["checkpoint_created", "share_bundle", "delete", "remove_x", "restore", "rollback", "import"].map(tone);
        assert_eq!(tones, [Tone::Green, Tone::Green, Tone::Red, Tone::Red, Tone::Orange, Tone::Orange, Tone::Blue]);
        let outcomes = ["success", "PartialSuccess", "failure", "HardFailure", "", "partial"].map(|outcome| Outcome::parse(outcome).label());
        assert_eq!(outcomes, ["OK", "OK", "FAIL", "FAIL", "PARTIAL", "PARTIAL"]);
    }

    #[test]
    fn rows() {
        let bundle = Bundle::from(SharedBundle { machine_id: "unknown".into(), shared_at: "2026-01-02T00:00:00Z".into(), exists: true, ..Default::default() });
        assert_eq!((bundle.title, bundle.machine, bundle.shared), (Text::key("checkpointShare.untitled"), None, Some(1_767_312_000_000)));
        assert_translated(["checkpointShare.untitled"]);
        let named = Bundle::from(SharedBundle { machine_id: "0123456789".into(), description: "Mine".into(), ..Default::default() });
        assert_eq!((named.title, named.machine.as_deref()), (Text::Plain("Mine".into()), Some("01234567")));
        let record = AuditRecord {
            id: "r".into(),
            resource_type: "bundle".into(),
            resource_id: "0123456789".into(),
            user_id: "u".into(),
            details: "{}".into(),
            ..Default::default()
        };
        let row = AuditRow::from(record);
        assert_eq!(
            (row.resource.as_str(), row.full_resource.as_str(), row.machine.as_str(), row.details),
            ("bundle/01234567...", "bundle / 0123456789", "u", None)
        );
        let mut view = ShareView::default();
        view.toggle("r");
        view.toggle("s");
        assert_eq!(view.expanded.as_deref(), Some("s"));
        view.toggle("s");
        assert_eq!(view.expanded, None);
    }
}
