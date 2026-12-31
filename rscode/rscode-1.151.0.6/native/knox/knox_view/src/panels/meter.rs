// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The meter of the turn: what the agent does, its steps, tokens and time, and the `/autonomous` loop.

use knox_types::AgentProfile;
use knox_util::js;

use crate::State;
use crate::activity::{self, LoadingPattern, Step};
use crate::memory::format;
use crate::state::chat::{Autonomous, AutonomousStatus};
use crate::text::Text;
use crate::transcript::last_user;

/// The part of a limit that is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// From 0 to 100.
    pub percent: u32,
    /// Four fifths are used: shown as a warning.
    pub is_near_limit: bool,
}

impl Progress {
    /// `None` without a limit.
    fn new(used: u32, limit: u32) -> Option<Self> {
        let share = f64::from(used) / f64::from(limit);
        (limit > 0).then(|| Self { percent: js::round(share * 100.).min(100.) as u32, is_near_limit: share >= 0.8 })
    }
}

/// The `/autonomous` loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutonomousBanner {
    /// Running, completed or cancelled.
    pub status: AutonomousStatus,
    pub label: Text,
    pub goal: Option<String>,
    pub progress: Option<Progress>,
}

impl AutonomousBanner {
    fn new(run: &Autonomous) -> Option<Self> {
        let max = run.max.unwrap_or(0);
        let key = match (run.status, max) {
            (AutonomousStatus::Idle, _) => return None,
            (AutonomousStatus::Running, 0) => "autonomousBannerRunningUnlimited",
            (AutonomousStatus::Running, _) => "autonomousBannerRunning",
            (AutonomousStatus::Completed, 0) => "autonomousBannerCompletedUnlimited",
            (AutonomousStatus::Completed, _) => "autonomousBannerCompleted",
            (AutonomousStatus::Cancelled, 0) => "autonomousBannerCancelledUnlimited",
            (AutonomousStatus::Cancelled, _) => "autonomousBannerCancelled",
        };
        Some(Self {
            status: run.status,
            label: Text::with(key, &[("iteration", &run.iteration), ("max", &max)]),
            goal: run.goal.clone().filter(|goal| !goal.is_empty()),
            progress: Progress::new(run.iteration, max),
        })
    }
}

/// The row with moving dots and a clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loading {
    pub label_key: &'static str,
    pub pattern: LoadingPattern,
    /// When the turn began, for [`activity::format_elapsed`]. Draw it anew ten times a second.
    pub started_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meter {
    pub banner: Option<AutonomousBanner>,
    /// While the agent works.
    pub loading: Option<Loading>,
    /// `12/50 steps`, a warning near the limit.
    pub used: Text,
    /// The bar below.
    pub progress: Option<Progress>,
    pub profile_key: Option<&'static str>,
    /// What Jev chose for the turn.
    pub choice: Option<Text>,
    pub autonomous: Option<Text>,
    /// `~4.2k tok`, and the whole number for the tooltip with `activityTokensEstimate`.
    pub tokens: Option<(Text, String)>,
    /// How long the turn took, once it is over.
    pub elapsed: Option<String>,
    /// `3 rows`. `None`: there is no list to open.
    pub count: Option<Text>,
    pub is_open: bool,
    pub steps: Vec<Step>,
}

impl Meter {
    /// For a view that [shows it](crate::chrome::shows_agent_meter). `now`: [`knox_util::clock::now_ms`].
    pub fn new(state: &State, now: i64) -> Option<Self> {
        let (chat, settings) = (&state.chat, &state.settings);
        let user = last_user(&chat.history);
        let is_live = activity::is_live(chat);
        let banner = chat.autonomous.as_ref().and_then(AutonomousBanner::new);
        let steps = user.map(|user| activity::steps(&chat.history, user, chat.is_streaming)).unwrap_or_default();
        let finished = user.map_or(0, |user| activity::finished_rounds(&chat.history, user));
        let used = chat.tool_loop_steps.max(u32::try_from(finished).unwrap_or(u32::MAX));
        let has_turn = user.is_some() && (!steps.is_empty() || used > 0);
        if !has_turn && !is_live && banner.is_none() {
            return None;
        }
        let current = activity::current_step(&steps).map(|step| step.kind);
        let started_at = user.and_then(|user| chat.history[user].created_at.as_deref()).and_then(js::parse_date);
        let tokens = user.map_or(0, |user| activity::tokens(activity::prompt_logs(&chat.history, user)));
        let choice = user.and_then(|user| activity::jev_choice(activity::prompt_logs(&chat.history, user)));
        let elapsed = user.map_or(0, |user| activity::elapsed(&chat.history, user, now, is_live));
        let limit = settings.agent_max_steps;
        Some(Self {
            loading: is_live.then(|| {
                let (label_key, pattern) = activity::loading_label(chat.is_gathering_context, current);
                Loading { label_key, pattern, started_at }
            }),
            used: if limit > 0 {
                Text::with("activityStepsUsed", &[("used", &used), ("max", &limit)])
            } else {
                Text::with("activityStepsUnlimited", &[("used", &used)])
            },
            progress: Progress::new(used, limit).filter(|_| is_live || used > 0),
            profile_key: match settings.agent_profile {
                AgentProfile::Systems => Some("activityProfileSystems"),
                AgentProfile::Rust => Some("activityProfileRust"),
                AgentProfile::Default | AgentProfile::Auto => None,
            },
            choice: choice.map(|choice| match &choice.skill {
                Some(skill) => Text::with("activityJevSkill", &[("route", &choice.route), ("skill", skill)]),
                None => Text::with("activityJev", &[("route", &choice.route)]),
            }),
            autonomous: chat.autonomous.as_ref().filter(|_| banner.is_some()).map(|run| match run.max.unwrap_or(0) {
                0 => Text::with("activityAutonomousUnlimited", &[("iteration", &run.iteration)]),
                max => Text::with("activityAutonomous", &[("iteration", &run.iteration), ("max", &max)]),
            }),
            tokens: (tokens > 0).then(|| (Text::with("activityTokens", &[("count", &activity::format_tokens(tokens))]), format::count(tokens))),
            elapsed: (!is_live && elapsed > 0).then(|| activity::format_duration(elapsed)),
            count: match steps.len() {
                0 => None,
                1 => Some(Text::with("activityRowCount", &[("count", &1)])),
                count => Some(Text::with("activityRowCount_plural", &[("count", &count)])),
            },
            is_open: state.panels.activity_open && !steps.is_empty(),
            banner,
            steps,
        })
    }
}

#[cfg(test)]
mod tests {
    use knox_types::{ChatRole, ToolStatus};
    use knox_util::i18n::Language;
    use serde_json::json;

    use super::*;
    use crate::state::{HistoryItem, ToolCall};
    use crate::text::assert_translated;

    fn message(role: ChatRole, content: &str, at: i64) -> HistoryItem {
        HistoryItem { created_at: Some(js::iso_string(at)), ..HistoryItem::new(role, content) }
    }

    #[test]
    fn a_turn() {
        let mut state = State::default();
        assert_eq!(Meter::new(&state, 0), None);
        state.chat.history.set(vec![message(ChatRole::User, "go", 1000)]);
        assert_eq!(Meter::new(&state, 0), None, "nothing happened yet");
        state.chat.is_streaming = true;
        let meter = Meter::new(&state, 0).unwrap();
        assert_eq!(meter.loading, Some(Loading { label_key: "activityLoading", pattern: LoadingPattern::Drive, started_at: Some(1000) }));
        assert_eq!((meter.used, meter.count, meter.progress), (Text::with("activityStepsUnlimited", &[("used", &0)]), None, None));

        state.chat.is_streaming = false;
        let mut user = message(ChatRole::User, "go", 1000);
        user.prompt_logs =
            serde_json::from_value(json!([{ "modelTitle": "m", "completionOptions": {}, "prompt": "p".repeat(5000), "completion": "" }])).unwrap();
        let mut reply = message(ChatRole::Assistant, "", 66_000);
        reply.tool_calls = vec![ToolCall::new("1", "builtin_read_file", "{}", ToolStatus::Done)];
        state.chat.history.set(vec![user, reply]);
        (state.chat.tool_loop_steps, state.settings.agent_max_steps, state.settings.agent_profile) = (4, 5, AgentProfile::Rust);
        state.panels.activity_open = true;
        let meter = Meter::new(&state, 0).unwrap();
        assert_eq!((meter.used.show(Language::English), meter.progress), ("4/5 steps".into(), Some(Progress { percent: 80, is_near_limit: true })));
        assert_eq!((meter.elapsed.as_deref(), meter.loading, meter.is_open, meter.steps.len()), (Some("1m 5s"), None, true, 1));
        assert_eq!(meter.count, Some(Text::with("activityRowCount", &[("count", &1)])));
        let (tokens, all) = meter.tokens.unwrap();
        assert_eq!((tokens.show(Language::English), all.as_str(), meter.profile_key), ("~1.3k tok".into(), "1,250", Some("activityProfileRust")));
    }

    #[test]
    fn the_autonomous_loop() {
        let mut state = State::default();
        let mut show = |status, iteration, max| {
            state.chat.autonomous = Some(Autonomous { status, iteration, max, goal: Some("ship".into()) });
            Meter::new(&state, 0).map(|meter| (meter.banner.unwrap(), meter.autonomous.unwrap().show(Language::English)))
        };
        assert_eq!(show(AutonomousStatus::Idle, 0, None), None);
        let (banner, meta) = show(AutonomousStatus::Running, 4, Some(5)).unwrap();
        assert_eq!((banner.label.show(Language::English), meta.as_str(), banner.goal.as_deref()), ("Autonomous 4/5".into(), "4/5 outer", Some("ship")));
        assert_eq!(banner.progress, Some(Progress { percent: 80, is_near_limit: true }));
        let (banner, meta) = show(AutonomousStatus::Completed, 7, Some(0)).unwrap();
        assert_eq!((banner.label.show(Language::English), meta.as_str(), banner.progress), ("Autonomous finished · 7".into(), "7 outer", None));
        assert_eq!(show(AutonomousStatus::Cancelled, 1, Some(4)).unwrap().0.label.show(Language::English), "Autonomous stopped · 1/4");
        assert_translated(["autonomousBannerRunningUnlimited", "autonomousBannerCompleted", "autonomousBannerCancelledUnlimited"]);
        assert_translated(["activityTokensEstimate", "activityTimeline", "activityProfileSystems", "activityJev", "activityJevSkill"]);
    }
}
