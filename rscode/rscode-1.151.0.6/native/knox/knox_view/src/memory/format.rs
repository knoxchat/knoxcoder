// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Numbers, dates, icons and colours of the Memory page.

use chrono::{DateTime, Local, TimeZone};
use knox_types::protocol::brain::{HealthLevel, MemoryTier, Trend};
use knox_util::i18n::Language;
use knox_util::js;

use crate::text::Text;

/// Colours are `0xRRGGBB`.
pub const TEAL: u32 = 0x15_99_94;
pub const RED: u32 = 0xef_44_44;
pub const AMBER: u32 = 0xf5_9e_0b;
pub const GREEN: u32 = 0x22_c5_5e;
pub const BLUE: u32 = 0x3b_82_f6;
pub const VIOLET: u32 = 0x8b_5c_f6;
pub const SLATE: u32 = 0x64_74_8b;
pub const GRAY: u32 = 0x6b_72_80;

/// `toLocaleString()` in English: `1,234.5`.
pub fn grouped(value: f64) -> String {
    let text = js::number_to_string(js::round(value.abs() * 1000.) / 1000.);
    let (whole, fraction) = text.split_once('.').map_or((text.as_str(), None), |(whole, fraction)| (whole, Some(fraction)));
    let mut out = String::from(if value < 0. { "-" } else { "" });
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    fraction.map_or(out.clone(), |fraction| format!("{out}.{fraction}"))
}

pub fn count(value: u64) -> String {
    grouped(value as f64)
}

/// `12.3%` of a share from 0 to 1.
pub fn percent(share: f64) -> String {
    format!("{}%", js::to_fixed(share * 100., 1))
}

pub fn whole_percent(share: f64) -> String {
    format!("{}%", js::round(share * 100.))
}

pub fn bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1024. && unit < 3 {
        (value, unit) = (value / 1024., unit + 1);
    }
    format!("{} {}", js::to_fixed(value, 1), ["B", "KB", "MB", "GB"][unit])
}

/// From 0 to 100. Older cores sent it that way, newer ones send 0 to 1.
pub fn health_percent(score: f64) -> f64 {
    if score > 0. && score <= 1. { score * 100. } else { score }
}

pub fn health_score(score: f64) -> String {
    format!("{}/100", js::to_fixed(health_percent(score), 1))
}

pub fn health_grade(score: f64) -> &'static str {
    match health_percent(score) {
        90.0.. => "A",
        80.0.. => "B",
        70.0.. => "C",
        60.0.. => "D",
        _ => "F",
    }
}

pub fn time_ago(date: Option<&str>, now: i64) -> Text {
    let Some(time) = date.and_then(js::parse_date) else { return Text::key("memoryTimeNever") };
    match (now - time).div_euclid(60_000) {
        ..1 => Text::key("memoryTimeJustNow"),
        minutes @ 1..60 => Text::with("memoryTimeMinutesAgo", &[("count", &minutes)]),
        minutes @ 60..1440 => Text::with("memoryTimeHoursAgo", &[("count", &(minutes / 60))]),
        minutes => Text::with("memoryTimeDaysAgo", &[("count", &(minutes / 1440))]),
    }
}

/// Day, hour and minute in the user's time zone. What is no date stays as it is.
pub fn date(text: &str, language: Language) -> String {
    let time = js::parse_date(text).and_then(DateTime::from_timestamp_millis);
    time.map_or_else(|| text.into(), |time| date_in(&time.with_timezone(&Local), language))
}

fn date_in<Tz: TimeZone<Offset: std::fmt::Display>>(time: &DateTime<Tz>, language: Language) -> String {
    let pattern = match language {
        Language::English => "%b %-d, %I:%M %p",
        Language::Chinese => "%-m月%-d日 %H:%M",
    };
    time.format(pattern).to_string()
}

/// When a row was written, for sorting. One without a date is the oldest.
pub(super) fn time(date: Option<&str>) -> i64 {
    date.and_then(js::parse_date).unwrap_or(0)
}

/// On one line, with at most `max` characters.
pub fn snippet(text: &str, max: usize) -> String {
    shorten(js::trim(&re!(r"\s+").replace_all(text, " ")), max)
}

pub(super) fn shorten(text: &str, max: usize) -> String {
    if js::len(text) <= max { text.into() } else { format!("{}…", js::truncate(text, max - 1)) }
}

/// `code_pattern` as `code pattern`.
pub fn words(name: &str) -> String {
    name.replace('_', " ")
}

pub fn tier_key(tier: MemoryTier) -> &'static str {
    match tier {
        MemoryTier::Active => "memoryTierActive",
        MemoryTier::Hot => "memoryTierHot",
        MemoryTier::Warm => "memoryTierWarm",
        MemoryTier::Cold => "memoryTierCold",
        MemoryTier::Frozen => "memoryTierFrozen",
    }
}

/// The badge has it at 15 % behind its text.
pub fn tier_color(tier: MemoryTier) -> u32 {
    match tier {
        MemoryTier::Active => GREEN,
        MemoryTier::Hot => RED,
        MemoryTier::Warm => AMBER,
        MemoryTier::Cold => BLUE,
        MemoryTier::Frozen => SLATE,
    }
}

pub fn health_color(level: HealthLevel) -> u32 {
    match level {
        HealthLevel::Healthy => GREEN,
        HealthLevel::Degraded => AMBER,
        HealthLevel::Critical => RED,
    }
}

pub fn trend_color(trend: Trend) -> u32 {
    match trend {
        Trend::Improving => GREEN,
        Trend::Stable => GRAY,
        Trend::Degrading => RED,
        Trend::Growing => BLUE,
        Trend::Shrinking => AMBER,
        Trend::Accelerating => VIOLET,
    }
}

/// The colour of an entity's type in the graph.
pub fn entity_color(kind: &str) -> u32 {
    match kind {
        "technology" => BLUE,
        "framework" => VIOLET,
        "library" => 0x63_66_f1,
        "language" => 0xec_48_99,
        "tool" => AMBER,
        "concept" => 0x10_b9_81,
        "person" => 0xf9_73_16,
        "project" => 0x06_b6_d4,
        "file" => 0x84_cc_16,
        "service" => 0x14_b8_a6,
        "api" => 0xa8_55_f7,
        "database" => RED,
        _ => GRAY,
    }
}

/// A Lucide icon.
pub fn category_icon(category: &str) -> &'static str {
    match category {
        "insight" => "lightbulb",
        "decision" => "target",
        "preference" => "star",
        "error_fix" => "wrench",
        "code_pattern" | "convention" => "ruler",
        "project_context" => "folder-open",
        "general" => "file-text",
        _ => "file",
    }
}

/// The name of a category. One that the agent made up shows as it is.
pub fn category_label(category: &str) -> Text {
    Text::key(match category {
        "fact" => "memoryCategoryFact",
        "preference" => "memoryCategoryPreference",
        "decision" => "memoryCategoryDecision",
        "summary" => "memoryCategorySummary",
        "insight" => "memoryCategoryInsight",
        "code_pattern" => "memoryCategoryCodePattern",
        "error_fix" => "memoryCategoryErrorFix",
        "project_context" => "memoryCategoryProjectContext",
        "workflow" => "memoryCategoryWorkflow",
        _ => return Text::Plain(category.into()),
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    #[test]
    fn numbers() {
        for (value, expected) in [(0., "0"), (999., "999"), (1000., "1,000"), (1_234_567., "1,234,567"), (12_345.6789, "12,345.679"), (-1234.5, "-1,234.5")] {
            assert_eq!(grouped(value), expected);
        }
        for (size, expected) in [(0, "0 B"), (1, "1.0 B"), (1023, "1023.0 B"), (1024, "1.0 KB"), (1_572_864, "1.5 MB"), (1 << 41, "2048.0 GB")] {
            assert_eq!(bytes(size), expected);
        }
        assert_eq!((percent(0.12345), whole_percent(0.125)), ("12.3%".into(), "13%".into()));
        assert_eq!((health_score(0.876), health_score(87.6), health_score(0.)), ("87.6/100".into(), "87.6/100".into(), "0.0/100".into()));
        assert_eq!([0.95, 0.85, 75., 0.6, 12., 0.].map(health_grade), ["A", "B", "C", "D", "F", "F"]);
    }

    #[test]
    fn dates() {
        let now = js::parse_date("2026-07-03T12:00:00Z").unwrap();
        let ago = |date: &str| time_ago(Some(date), now).show(Language::English);
        assert_eq!(ago("2026-07-03T11:59:30Z"), "Just now");
        assert_eq!(ago("2026-07-03 11:15:00"), "45m ago");
        assert_eq!(ago("2026-07-03T01:00:00Z"), "11h ago");
        assert_eq!(ago("2026-06-30T11:00:00Z"), "3d ago");
        assert_eq!(ago("later"), "Never");
        assert_eq!(time_ago(None, now), Text::key("memoryTimeNever"));
        let noon = DateTime::<Utc>::from_timestamp_millis(now + 2 * 3_600_000 + 5 * 60_000).unwrap();
        assert_eq!((date_in(&noon, Language::English), date_in(&noon, Language::Chinese)), ("Jul 3, 02:05 PM".into(), "7月3日 14:05".into()));
        assert_eq!(date("soon", Language::English), "soon");
    }

    #[test]
    fn one_line() {
        assert_eq!(snippet("  one\n\n two\t three ", 96), "one two three");
        assert_eq!(snippet(&"a".repeat(97), 96), format!("{}…", "a".repeat(95)));
        assert_eq!(snippet(&"a".repeat(96), 96), "a".repeat(96));
    }
}
