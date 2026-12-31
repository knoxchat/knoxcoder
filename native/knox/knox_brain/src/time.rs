// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The two spellings of a time in the brain: SQLite's `YYYY-MM-DD HH:MM:SS` and ISO 8601.

use knox_util::{clock, js};

pub const DAY_MS: f64 = 86_400_000.0;

/// Milliseconds since 1970 of either spelling, `None` when it is neither. SQLite writes UTC, so a time without a zone is
/// UTC. (2.x read it as local time in the forgetting formulas, which shifted every age by the offset of the machine.)
pub fn parse(text: &str) -> Option<i64> {
    let text = js::trim(text);
    let date = text.get(..10)?;
    let days = date_days(date)?;
    let rest = &text[10..];
    if rest.is_empty() {
        return Some(days * 86_400_000);
    }
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let zone_at = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let (time, zone) = rest.split_at(zone_at);
    let time = time.trim_end();
    let mut parts = time.splitn(3, ':');
    let hour = digits(parts.next()?, 2)?;
    let minute = digits(parts.next()?, 2)?;
    let (second, milli) = match parts.next() {
        None => (0, 0),
        Some(seconds) => match seconds.split_once('.') {
            None => (digits(seconds, 2)?, 0),
            Some((whole, fraction)) if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) => {
                (digits(whole, 2)?, format!("{fraction:0<3}")[..3].parse().ok()?)
            }
            Some(_) => return None,
        },
    };
    if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute, second, milli) != (0, 0, 0)) {
        return None;
    }
    let offset = match zone {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let digits_only = zone[1..].replace(':', "");
            sign * (digits(digits_only.get(..2)?, 2)? * 60 + digits(digits_only.get(2..)?, 2)?)
        }
    };
    Some(days * 86_400_000 + ((hour * 60 + minute - offset) * 60 + second) * 1000 + milli)
}

fn digits(text: &str, count: usize) -> Option<i64> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

fn date_days(date: &str) -> Option<i64> {
    let bytes = date.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let (year, month, day) = (digits(date.get(..4)?, 4)?, digits(date.get(5..7)?, 2)?, digits(date.get(8..)?, 2)?);
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

pub fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant). `Date.UTC`: a month outside 1 to 12 moves the year.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year + (month - 1).div_euclid(12);
    let month = (month - 1).rem_euclid(12) + 1;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD HH:MM:SS` in UTC, as SQLite's `datetime()` writes it.
pub fn to_sqlite(ms: i64) -> String {
    let iso = js::iso_string(ms);
    iso.split_once('.').map_or(iso.as_str(), |(seconds, _)| seconds).replace('T', " ")
}

/// Days since `at`, at least 0. An unreadable time counts as now.
pub fn days_since(at: &str, now_ms: i64) -> f64 {
    parse(at).map_or(0.0, |ms| ((now_ms - ms) as f64 / DAY_MS).max(0.0))
}

/// [`days_since`] today.
pub fn days_ago(at: &str) -> f64 {
    days_since(at, clock::now_ms())
}

/// A file name part made of the current time: `2026-01-31T10-20-30-456Z`.
pub fn file_stamp() -> String {
    clock::now_iso().replace([':', '.'], "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc() {
        for (text, iso) in [
            ("2024-02-29 12:34:56", Some("2024-02-29T12:34:56.000Z")),
            ("2024-02-29T12:34:56.789Z", Some("2024-02-29T12:34:56.789Z")),
            ("2024-02-29T12:34:56.7891Z", Some("2024-02-29T12:34:56.789Z")),
            ("2024-02-29T12:34:56+02:00", Some("2024-02-29T10:34:56.000Z")),
            ("2024-02-29T12:34:56-0230", Some("2024-02-29T15:04:56.000Z")),
            ("2024-02-29T12:34", Some("2024-02-29T12:34:00.000Z")),
            (" 2024-02-29 ", Some("2024-02-29T00:00:00.000Z")),
            ("1969-12-31 23:59:59", Some("1969-12-31T23:59:59.000Z")),
            ("2023-02-29", None),
            ("2024-13-01 00:00:00", None),
            ("2024-02-29 25:00:00", None),
            ("yesterday", None),
            ("", None),
            ("日本日本日本", None),
        ] {
            assert_eq!(parse(text).map(js::iso_string).as_deref(), iso, "{text}");
        }
        assert_eq!(to_sqlite(1_709_210_096_789), "2024-02-29 12:34:56");
        assert_eq!(js::iso_string(days_from_civil(2024, -1, 1) * 86_400_000), "2023-11-01T00:00:00.000Z");
        assert_eq!(days_since("2024-02-29 12:34:56", 1_709_210_096_000 + 129_600_000), 1.5);
        assert_eq!((days_since("2024-02-29 12:34:56", 0), days_since("?", 0)), (0.0, 0.0));
    }
}
