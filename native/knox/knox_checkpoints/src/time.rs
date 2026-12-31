// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A `Date` of the store: milliseconds in memory, an ISO string in files.

use knox_util::{clock, js};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i64);

impl Time {
    pub fn now() -> Self {
        Self(clock::now_ms())
    }

    /// `stats.mtime`, which Node rounds to the nearest millisecond.
    pub fn from_system(time: SystemTime) -> Self {
        Self(js::round(system_ms(time)) as i64)
    }

    /// `Date.parse` for the ISO forms; a time without a zone is taken as UTC. `None` where it gives `NaN`.
    pub fn parse(text: &str) -> Option<Self> {
        let (date, rest) = text.split_at_checked(10)?;
        let mut parts = date.split('-').map(number);
        let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || parts.next().is_some() {
            return None;
        }
        let midnight = days_from_civil(year, month, day) * 86_400_000;
        if rest.is_empty() {
            return Some(Self(midnight));
        }
        let rest = rest.strip_prefix(['T', ' '])?;
        let (clock, zone) = rest.split_at(rest.find(['Z', '+', '-']).unwrap_or(rest.len()));
        let mut parts = clock.split(':');
        let (hour, minute) = (number(parts.next()?)?, number(parts.next()?)?);
        let (second, fraction) = parts.next().map_or(("0", ""), |second| second.split_once('.').unwrap_or((second, "")));
        let second = number(second)?;
        let milli = number(format!("{fraction:0<3}").get(..3)?)?;
        if hour > 24 || minute > 59 || second > 59 || parts.next().is_some() {
            return None;
        }
        let offset = match zone.split_at_checked(1) {
            None | Some(("Z", "")) => 0,
            Some((sign, offset)) => {
                let (hours, minutes) = offset.split_once(':')?;
                let minutes = number(hours)? * 60 + number(minutes)?;
                if sign == "-" { -minutes } else { minutes }
            }
        };
        Some(Self(midnight + (((hour * 60 + minute - offset) * 60) + second) * 1000 + milli))
    }
}

/// `stats.mtimeMs`.
fn system_ms(time: SystemTime) -> f64 {
    let ms = |since: std::time::Duration| since.as_secs() as f64 * 1000.0 + f64::from(since.subsec_nanos()) / 1e6;
    match time.duration_since(UNIX_EPOCH) {
        Ok(since) => ms(since),
        Err(before) => -ms(before.duration()),
    }
}

fn number(text: &str) -> Option<i64> {
    text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok())?
}

/// Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let (era, yoe) = (year.div_euclid(400), year.rem_euclid(400));
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `toISOString()`.
impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&js::iso_string(self.0))
    }
}

impl Serialize for Time {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Time {
    /// A date that cannot be read counts as now: as an old one, retention would delete its checkpoint first.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Time;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a date")
            }
            fn visit_str<E>(self, text: &str) -> Result<Time, E> {
                Ok(Time::parse(text).unwrap_or_else(Time::now))
            }
            fn visit_i64<E>(self, ms: i64) -> Result<Time, E> {
                Ok(Time(ms))
            }
            fn visit_u64<E>(self, ms: u64) -> Result<Time, E> {
                Ok(i64::try_from(ms).map_or_else(|_| Time::now(), Time))
            }
            fn visit_f64<E>(self, ms: f64) -> Result<Time, E> {
                Ok(Time(ms as i64))
            }
            fn visit_unit<E>(self) -> Result<Time, E> {
                Ok(Time::now())
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn iso_dates_are_read_as_in_javascript() {
        for (text, ms) in [
            ("2026-01-01T00:00:00.000Z", Some(1_767_225_600_000)),
            ("2026-01-01", Some(1_767_225_600_000)),
            ("2026-01-01T00:00:00.123456Z", Some(1_767_225_600_123)),
            ("2026-01-01T00:00:00+02:00", Some(1_767_218_400_000)),
            ("1969-12-31T23:59:59.999Z", Some(-1)),
            ("2024-02-29T12:34Z", Some(1_709_210_040_000)),
            ("not a date", None),
            ("2026-13-01", None),
            ("2026-01-01T99:00:00Z", None),
            ("", None),
        ] {
            assert_eq!(Time::parse(text).map(|time| time.0), ms, "{text}");
        }
        for ms in [0, 1_767_225_600_123, -1, 951_782_400_000] {
            assert_eq!(Time::parse(&Time(ms).to_string()), Some(Time(ms)));
        }
        clock::set_for_test(Some(7));
        assert_eq!(serde_json::from_str::<Vec<Time>>("[\"x\", 5, null, \"1970-01-01T00:00:01.000Z\"]").unwrap(), [Time(7), Time(5), Time(7), Time(1000)]);
        clock::set_for_test(None);
    }

    #[test]
    fn file_times_are_rounded_like_node() {
        for (nanos, ms) in [(123_400_000, 123), (123_600_000, 124), (500_000, 1), (999_900_102, 1000)] {
            assert_eq!(Time::from_system(UNIX_EPOCH + Duration::from_nanos(nanos)).0, ms);
        }
    }
}
