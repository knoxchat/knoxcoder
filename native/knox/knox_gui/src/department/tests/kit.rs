// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use knox_types::protocol::org::OrgOracleBadge;
use knox_view::org::inbox::InboxKind;
use knox_view::org::oracle_look;

use crate::icons::Icon;

/// A name without a picture would leave a hole.
#[test]
fn every_icon_of_a_card_and_of_the_inbox_exists() {
    let checks = [OrgOracleBadge::Pass, OrgOracleBadge::Fail, OrgOracleBadge::Unverified].map(|badge| oracle_look(badge).1);
    let kinds = [InboxKind::Decision, InboxKind::Rfc, InboxKind::Budget, InboxKind::Acceptance, InboxKind::Review].map(InboxKind::icon);
    for name in checks.into_iter().chain(kinds) {
        assert!(Icon::lucide(name).is_some(), "{name}");
    }
}
