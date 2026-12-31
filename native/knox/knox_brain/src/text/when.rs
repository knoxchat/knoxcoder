// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a stated fact became true (NEW-03), and the user's own words for it.
//!
//! "We moved to pnpm in March" was valid before it was typed. A time counts only where the text says that a state began
//! ("since", "as of") or reports a change beside it ("moved to … last week"); one that is merely mentioned ("the 2023
//! audit") changes nothing, and neither does the future.

use super::split_sentences;
use crate::time::{DAY_MS, days_from_civil};
use knox_util::js;
use regex::{Captures, Regex};
use std::collections::HashSet;
use std::sync::LazyLock;

const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

const TIME: &str = r"(?:(january|february|march|april|may|june|july|august|september|october|november|december|jan|feb|mar|apr|jun|jul|aug|sep|sept|oct|nov|dec)(?:\s+(\d{4}))?|(\d{4})-(\d{2})(?:-(\d{2}))?|(yesterday)|last\s+(week|month|year)|(\d{1,3})\s+(day|week|month|year)s?\s+ago|(\d{4}))";

static STATEMENTS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        js::regex(&format!(r"(?i)\b(?:since|as of|starting(?:\s+(?:in|from))?|from)\s+{TIME}")),
        js::regex(&format!(
            r"(?i)\b(?:moved|switched|changed|migrated|started|began|adopted|upgraded|replaced|renamed|introduced)\b[^.\n]{{0,80}}?\b(?:in|on|at)?\s*{TIME}"
        )),
    ]
});

/// A date in UTC, for arithmetic on its parts as `Date.UTC` does it: parts out of range carry over.
#[derive(Clone, Copy)]
pub(crate) struct Day {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub in_day: i64,
}

impl Day {
    pub fn of(ms: i64) -> Self {
        let iso = js::iso_string(ms);
        // Years past 9999 have more digits; the clock of a person has none of those.
        let part = |from: usize, to: usize| iso.get(from..to).and_then(|digits| digits.parse().ok()).unwrap_or(1);
        Self { year: part(0, 4), month: part(5, 7), day: part(8, 10), in_day: ms.rem_euclid(DAY_MS as i64) }
    }

    pub fn ms(self) -> i64 {
        days_from_civil(self.year, self.month, self.day) * DAY_MS as i64 + self.in_day
    }
}

fn resolve(found: &Captures<'_>, now_ms: i64) -> Option<i64> {
    let text = |group: usize| found.get(group).map(|part| part.as_str().to_lowercase());
    let number = |group: usize| text(group).and_then(|digits| digits.parse::<i64>().ok());
    let now = Day::of(now_ms);
    let date = |year, month, day| Day { year, month, day, in_day: 0 };
    let at = if let Some(name) = text(1) {
        let month = 1 + MONTHS.iter().position(|month| month.starts_with(&name[..3]))? as i64;
        // Without a year: the latest such month that has begun.
        date(number(2).unwrap_or(if month <= now.month { now.year } else { now.year - 1 }), month, 1)
    } else if let (Some(year), Some(month)) = (number(3), number(4)) {
        date(year, month, number(5).unwrap_or(1))
    } else if found.get(6).is_some() {
        date(now.year, now.month, now.day - 1)
    } else if let Some(unit) = text(7) {
        match unit.as_str() {
            "week" => date(now.year, now.month, now.day - 7),
            "month" => date(now.year, now.month - 1, 1),
            _ => date(now.year - 1, 1, 1),
        }
    } else if let (Some(n), Some(unit)) = (number(8), text(9)) {
        match unit.as_str() {
            "day" => Day { day: now.day - n, ..now },
            "week" => Day { day: now.day - 7 * n, ..now },
            "month" => Day { month: now.month - n, ..now },
            _ => Day { year: now.year - n, ..now },
        }
    } else {
        date(number(10).filter(|year| (1990..=now.year).contains(year))?, 1, 1)
    };
    let at = at.ms();
    (at <= now_ms && at >= date(1990, 1, 1).ms()).then_some(at)
}

/// The start of the past time at which `text` says its fact began, in milliseconds.
pub fn stated_valid_from(text: &str, now_ms: i64) -> Option<i64> {
    STATEMENTS.iter().find_map(|pattern| resolve(&pattern.captures(text)?, now_ms))
}

/// The user's own sentence that says what `paraphrase` says: one that holds at least `min_share` of its words. What the
/// user stated is stored in the user's words.
pub fn user_sentence_for<'a>(message: &'a str, paraphrase: &str, words: impl Fn(&str) -> Vec<String>, min_share: f64) -> Option<&'a str> {
    let wanted: HashSet<String> = words(paraphrase).into_iter().collect();
    if wanted.len() < 2 {
        return None;
    }
    let mut best: Option<(&str, f64)> = None;
    for sentence in split_sentences(message, true).into_iter().map(js::trim) {
        if !(12..=400).contains(&js::len(sentence)) || sentence.ends_with(['?', '？']) {
            continue;
        }
        let has: HashSet<String> = words(sentence).into_iter().collect();
        let share = wanted.intersection(&has).count() as f64 / wanted.len() as f64;
        if share >= min_share && best.is_none_or(|(_, most)| share > most) {
            best = Some((sentence, share));
        }
    }
    best.map(|(sentence, _)| sentence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;
    use crate::text::words::content_words;
    use crate::time;

    #[test]
    fn a_start_is_read_only_where_a_state_began() {
        let now = time::parse("2026-12-29 10:00:00").unwrap();
        for (text, date) in [
            ("We have used pnpm since March.", Some("2026-03-01")),
            ("On the new cluster since December.", Some("2026-12-01")),
            ("Using Drizzle since January 2025.", Some("2025-01-01")),
            ("We moved to pnpm last week.", Some("2026-12-22")),
            ("Switched the queue to NATS 3 months ago.", Some("2026-09-29")),
            ("As of 2026-11-15 deploys need approval.", Some("2026-11-15")),
            ("The 2023 audit found three issues.", None),
            ("We will move to bun since February 2031.", None),
            ("Use tabs for indentation.", None),
        ] {
            assert_eq!(stated_valid_from(text, now).map(|ms| js::iso_string(ms)[..10].to_owned()).as_deref(), date, "{text}");
        }
    }

    #[test]
    fn same_dates_as_typescript() {
        let cases: Vec<(String, i64, Option<i64>)> = fixture("text/when.json");
        assert!(cases.len() > 100);
        for (text, now, at) in cases {
            assert_eq!(stated_valid_from(&text, now), at, "{text} at {}", js::iso_string(now));
        }
    }

    #[test]
    fn the_sentence_of_the_user() {
        let message = "Quick note before we start. I always deploy on Tuesdays after the standup. Can you check the pipeline?";
        let find = |message, paraphrase| user_sentence_for(message, paraphrase, content_words, 0.6);
        assert_eq!(find(message, "The user deploys on Tuesdays after standup."), Some("I always deploy on Tuesdays after the standup."));
        assert_eq!(find(message, "The pipeline uses three stages and a canary."), None);
        assert_eq!(find("Do we deploy on Tuesdays after the standup?", "The team deploys on Tuesdays after standup."), None);
    }
}
