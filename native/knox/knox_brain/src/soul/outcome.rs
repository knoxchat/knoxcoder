// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the checks of a turn say about it (FIX-40). Only builds and tests count: a clean file parses, which does not say that
//! the change works, and a verdict of the user belongs to the next turn. The last one decides, so fail, fix, pass is a pass.

use super::{EventKind, Recorded};
use crate::recipes::OracleKind;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// `None` without a verdict, which is not a pass.
    pub succeeded: Option<bool>,
    /// The user corrected the agent during the turn.
    pub is_corrected: bool,
}

/// `after` is the episodic id of the last event before the turn, 0 to take all.
pub fn of_turn(events: &[Recorded], after: i64) -> Outcome {
    let mut out = Outcome::default();
    for event in events.iter().filter(|event| after <= 0 || event.episodic_id > after) {
        match (event.kind, &event.oracle) {
            (EventKind::UserCorrection, _) => out.is_corrected = true,
            (EventKind::BuildPass, _) => out.succeeded = Some(true),
            (EventKind::BuildFail, _) => out.succeeded = Some(false),
            (_, Some(verdict)) if matches!(verdict.kind, OracleKind::Build | OracleKind::Test) => out.succeeded = Some(verdict.passed),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soul::Event;
    use crate::soul::oracle::Verdict;

    fn event(episodic_id: i64, kind: EventKind, oracle: Option<(OracleKind, bool)>) -> Recorded {
        let oracle = oracle.map(|(kind, passed)| Verdict { kind, passed, command: None, signature: None });
        Recorded { event: Event { kind, oracle, ..Event::default() }, episodic_id }
    }

    #[test]
    fn nothing_is_known_without_a_build_or_a_test() {
        let checked = event(3, EventKind::ToolSuccess, Some((OracleKind::Lsp, true)));
        assert_eq!(of_turn(&[], 0), Outcome::default());
        assert_eq!(of_turn(&[event(1, EventKind::ToolSuccess, None), event(2, EventKind::ToolError, None), checked], 0), Outcome::default());
    }

    #[test]
    fn the_last_verdict_decides() {
        let test = |id, passed| event(id, EventKind::ToolSuccess, Some((OracleKind::Test, passed)));
        let mut events = vec![test(1, false), event(2, EventKind::ToolSuccess, None), test(3, true)];
        assert_eq!(of_turn(&events, 0).succeeded, Some(true));
        events.push(event(4, EventKind::BuildFail, None));
        assert_eq!(of_turn(&events, 0).succeeded, Some(false));
    }

    #[test]
    fn earlier_turns_do_not_count() {
        let events = [event(5, EventKind::ToolSuccess, Some((OracleKind::Build, false))), event(9, EventKind::UserCorrection, None)];
        assert_eq!(of_turn(&events, 5), Outcome { succeeded: None, is_corrected: true });
        assert_eq!(of_turn(&events, 4), Outcome { succeeded: Some(false), is_corrected: true });
    }
}
