// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What waits for the user: decisions, designs to approve, budgets, and landed tickets to accept (`widget/org/inbox.ts`,
//! ORG-043), and reviews by a person who holds a seat (ORG-145).

use knox_types::protocol::org::{OrgCeoAction, OrgDecisionOption, OrgInboxItem};
use knox_util::js;

use super::{Look, format_time};
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxKind {
    Decision,
    Rfc,
    Budget,
    Acceptance,
    Review,
}

impl InboxKind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "decision" => Self::Decision,
            "rfc" => Self::Rfc,
            "budget" => Self::Budget,
            "acceptance" => Self::Acceptance,
            "review" => Self::Review,
            _ => return None,
        })
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Decision => "orgInboxKind_decision",
            Self::Rfc => "orgInboxKind_rfc",
            Self::Budget => "orgInboxKind_budget",
            Self::Acceptance => "orgInboxKind_acceptance",
            Self::Review => "orgInboxKind_review",
        }
    }

    /// The name of its Lucide icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Decision => "message-circle-question",
            Self::Rfc | Self::Review => "file-text",
            Self::Budget => "alert-triangle",
            Self::Acceptance => "check-square",
        }
    }
}

/// What a button does.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    /// One action at a time: the button waits while another one runs.
    Act(OrgCeoAction),
    /// Shows an artifact.
    Open(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrgButton {
    pub label: Text,
    pub hint: Option<String>,
    pub look: Look,
    pub press: Press,
}

impl OrgButton {
    pub(super) fn act(label: Text, action: OrgCeoAction) -> Self {
        Self { label, hint: None, look: Look::Plain, press: Press::Act(action) }
    }

    pub(super) fn primary(label: Text, action: OrgCeoAction) -> Self {
        Self { look: Look::Primary, ..Self::act(label, action) }
    }

    fn view(id: &str) -> Self {
        Self { label: Text::key("orgView"), hint: None, look: Look::Plain, press: Press::Open(id.into()) }
    }
}

/// The head that a person in a seat reviews. The verdict is bound to it (contract I-5).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
    seat: String,
    change_request_id: String,
    diff_hash: String,
}

impl Head {
    fn verdict(&self, verdict: &str, summary: Option<String>) -> OrgCeoAction {
        OrgCeoAction::SubmitReview {
            seat: self.seat.clone(),
            change_request_id: self.change_request_id.clone(),
            diff_hash: self.diff_hash.clone(),
            verdict: verdict.into(),
            summary,
            findings: None,
        }
    }
}

/// A text field with a button, for an answer in the user's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Words {
    pub placeholder_key: &'static str,
    pub button_key: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InboxItem {
    pub id: String,
    pub kind: InboxKind,
    pub title: String,
    pub from: Text,
    pub deadline: Option<Text>,
    /// The tickets that wait for it. Each can be opened.
    pub blocking: Vec<String>,
    pub buttons: Vec<OrgButton>,
    pub words: Option<Words>,
    head: Option<Head>,
}

impl InboxItem {
    /// `None` for a kind that this version does not know.
    pub(super) fn new(item: OrgInboxItem) -> Option<Self> {
        let kind = InboxKind::parse(&item.kind)?;
        let id = item.id;
        let set = |text: Option<String>| text.filter(|text| !text.is_empty());
        let head = match (set(item.seat), set(item.change_request_id), set(item.diff_hash)) {
            (Some(seat), Some(change_request_id), Some(diff_hash)) if kind == InboxKind::Review => Some(Head { seat, change_request_id, diff_hash }),
            _ => None,
        };
        let buttons = match kind {
            InboxKind::Decision | InboxKind::Budget => {
                let option = |option: OrgDecisionOption| {
                    let is_recommended = item.recommendation.as_ref() == Some(&option.id);
                    let label = if option.label.is_empty() { option.id.clone() } else { option.label };
                    let label = if is_recommended { Text::with("orgRecommendedOption", &[("label", &label)]) } else { label.into() };
                    let action = OrgCeoAction::AnswerDecision { id: id.clone(), option_id: Some(option.id), text: None };
                    let look = if is_recommended { Look::Primary } else { Look::Plain };
                    OrgButton { hint: set(option.consequence), look, ..OrgButton::act(label, action) }
                };
                item.options.unwrap_or_default().into_iter().map(option).collect()
            }
            InboxKind::Rfc => vec![
                OrgButton::primary(Text::key("orgApproveRfc"), OrgCeoAction::ApproveRfc { id: id.clone() }),
                OrgButton::act(Text::key("orgRejectRfc"), OrgCeoAction::RejectRfc { id: id.clone() }),
                OrgButton::view(&id),
            ],
            InboxKind::Acceptance => {
                vec![OrgButton::primary(Text::key("orgCeoAccept"), OrgCeoAction::Accept { ticket_id: id.clone() }), OrgButton::view(&id)]
            }
            InboxKind::Review => head
                .iter()
                .flat_map(|head| {
                    let approve = Text::with("orgReviewApprove", &[("seat", &head.seat)]);
                    [OrgButton::primary(approve, head.verdict("approve", None)), OrgButton::view(item.blocking.first().unwrap_or(&id))]
                })
                .collect(),
        };
        let words = match kind {
            InboxKind::Decision | InboxKind::Budget => Some(Words { placeholder_key: "orgAnswerPlaceholder", button_key: "orgAnswer" }),
            InboxKind::Review if head.is_some() => Some(Words { placeholder_key: "orgReviewChangesPlaceholder", button_key: "orgReviewRequestChanges" }),
            _ => None,
        };
        Some(Self {
            kind,
            title: if item.title.is_empty() { id.clone() } else { item.title },
            from: Text::with("orgFrom", &[("seat", &item.from)]),
            deadline: item.deadline.filter(|time| *time != 0).map(|time| Text::with("orgDeadline", &[("at", &format_time(time))])),
            blocking: item.blocking,
            buttons,
            words,
            head,
            id,
        })
    }

    /// The answer in the user's words. Nothing is sent without words.
    pub fn answer(&self, text: &str) -> Option<OrgCeoAction> {
        let text = Some(js::trim(text)).filter(|text| !text.is_empty())?.to_string();
        self.words?;
        Some(match &self.head {
            Some(head) => head.verdict("request_changes", Some(text)),
            None => OrgCeoAction::AnswerDecision { id: self.id.clone(), option_id: None, text: Some(text) },
        })
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::{Value, json};

    use super::*;
    use crate::text::assert_translated;

    fn item(value: Value) -> InboxItem {
        InboxItem::new(serde_json::from_value(value).unwrap()).unwrap()
    }

    /// The labels of the buttons, and what they send.
    fn buttons(item: &InboxItem) -> Vec<(String, Value)> {
        let press = |button: &OrgButton| match &button.press {
            Press::Act(action) => json!(action),
            Press::Open(id) => json!(id),
        };
        item.buttons.iter().map(|button| (button.label.show(Language::English), press(button))).collect()
    }

    #[test]
    fn a_decision_has_a_button_for_each_option() {
        let options = json!([{ "id": "a", "label": "--verbose", "consequence": "long" }, { "id": "b" }]);
        let item = item(json!({ "id": "DR-1", "kind": "decision", "from": "engineering-manager", "options": options, "recommendation": "a", "deadline": 0 }));
        let answer = |option: &str| json!({ "action": "answerDecision", "id": "DR-1", "optionId": option, "text": null });
        assert_eq!(buttons(&item), [("--verbose (recommended)".into(), answer("a")), ("b".into(), answer("b"))]);
        assert_eq!((item.buttons[0].look, item.buttons[0].hint.as_deref(), item.buttons[1].look), (Look::Primary, Some("long"), Look::Plain));
        assert_eq!((item.title.as_str(), item.from.show(Language::English), &item.deadline), ("DR-1", "from engineering-manager".into(), &None));
        assert_eq!(item.answer("  "), None);
        assert_eq!(item.answer(" both "), Some(OrgCeoAction::AnswerDecision { id: "DR-1".into(), option_id: None, text: Some("both".into()) }));
    }

    /// ORG-145.
    #[test]
    fn a_review_is_bound_to_the_head() {
        let hash = "b".repeat(64);
        let review = json!({ "id": "CR-1", "kind": "review", "blocking": ["KX-1"], "seat": "tech-lead", "changeRequestId": "CR-1", "diffHash": hash });
        let shown = item(review.clone());
        let verdict = |verdict: &str, summary: Value| json!({ "action": "submitReview", "seat": "tech-lead", "changeRequestId": "CR-1", "diffHash": hash, "verdict": verdict, "summary": summary, "findings": null });
        assert_eq!(buttons(&shown), [("Approve as tech-lead".into(), verdict("approve", Value::Null)), ("View".into(), json!("KX-1"))]);
        assert_eq!(json!(shown.answer("  null check missing  ").unwrap()), verdict("request_changes", json!("null check missing")));
        assert_eq!(shown.answer(""), None, "a reason is needed");
        let mut unbound = review;
        unbound["diffHash"] = json!("");
        let unbound = item(unbound);
        assert!(unbound.buttons.is_empty() && unbound.answer("no").is_none());
    }

    #[test]
    fn designs_and_tickets_are_decided_with_a_button() {
        let rfc = item(json!({ "id": "RFC-1", "kind": "rfc" }));
        let act = |action: &str| json!({ "action": action, "id": "RFC-1" });
        assert_eq!(buttons(&rfc), [("Approve RFC".into(), act("approveRfc")), ("Reject".into(), act("rejectRfc")), ("View".into(), json!("RFC-1"))]);
        assert_eq!(rfc.answer("yes"), None);
        let ticket = item(json!({ "id": "KX-1", "kind": "acceptance" }));
        assert_eq!(buttons(&ticket), [("Accept as CEO".into(), json!({ "action": "accept", "ticketId": "KX-1" })), ("View".into(), json!("KX-1"))]);
        use InboxKind::*;
        assert_translated([Decision, Rfc, Budget, Acceptance, Review].map(InboxKind::label_key));
        assert_translated(["orgAnswerPlaceholder", "orgAnswer", "orgReviewChangesPlaceholder", "orgReviewRequestChanges", "orgView", "orgDeadline", "orgFrom"]);
    }
}
