// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Sizes, ages and dates for people (`format.ts`, `checkpointAge.ts`).

use crate::model::Checkpoint;
use crate::time::Time;
use chrono::{DateTime, Local, TimeZone};
use knox_util::js;

pub fn file_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < 3 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{} {}", js::to_fixed(size, 1), ["B", "KB", "MB", "GB"][unit]) }
}

/// "3 hours ago", in the list of checkpoints.
pub fn age(created: Time) -> String {
    let minutes = (Time::now().0 - created.0).div_euclid(60_000);
    let ago = |count: i64, unit: &str| format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" });
    match (minutes / (24 * 60), minutes / 60) {
        (days, _) if days > 0 => ago(days, "day"),
        (_, hours) if hours > 0 => ago(hours, "hour"),
        _ if minutes > 0 => ago(minutes, "minute"),
        _ => "Just now".into(),
    }
}

/// "3h", in the status bar (CP-37).
pub fn short_age(created: Time, now: Time) -> String {
    let ms = (now.0 - created.0).max(0);
    let (length, unit) = match ms {
        ..45_000 => (1_000.0, "s"),
        45_000..5_400_000 => (60_000.0, "m"),
        5_400_000..129_600_000 => (3_600_000.0, "h"),
        _ => (86_400_000.0, "d"),
    };
    format!("{}{unit}", js::round(ms as f64 / length).max(1.0))
}

pub fn latest(checkpoints: &[Checkpoint]) -> Option<Time> {
    checkpoints.iter().map(|checkpoint| checkpoint.created).max()
}

/// `toLocaleString()` for English.
pub fn local(time: Time) -> String {
    let time = Local.timestamp_millis_opt(time.0).single().unwrap_or_else(|| DateTime::from(std::time::SystemTime::now()));
    time.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string()
}

pub fn local_now() -> String {
    local(Time::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::clock;

    #[test]
    fn ages_and_sizes_are_short() {
        let now = Time::parse("2026-08-18T12:00:00.000Z").unwrap();
        for (ms, short, long) in [
            (5_000, "5s", "Just now"),
            (60_000, "1m", "1 minute ago"),
            (3 * 60_000, "3m", "3 minutes ago"),
            (2 * 3_600_000, "2h", "2 hours ago"),
            (3 * 86_400_000, "3d", "3 days ago"),
            (-5_000, "1s", "Just now"),
        ] {
            clock::set_for_test(Some(now.0));
            assert_eq!((short_age(Time(now.0 - ms), now).as_str(), age(Time(now.0 - ms)).as_str()), (short, long));
        }
        assert!(local_now().contains("/2026, "), "{}", local_now());
        clock::set_for_test(None);
        for (bytes, text) in [(0, "0 B"), (1023, "1023 B"), (1536, "1.5 KB"), (5_242_880, "5.0 MB"), (3 << 40, "3072.0 GB")] {
            assert_eq!(file_size(bytes), text);
        }
    }

    #[test]
    fn a_local_time_is_written_as_in_english() {
        let time = Local.with_ymd_and_hms(2026, 3, 9, 15, 4, 5).single().unwrap();
        assert_eq!(local(Time(time.timestamp_millis())), "3/9/2026, 3:04:05 PM");
    }

    #[test]
    fn the_latest_checkpoint_gives_the_age() {
        let at = |date: &str| Checkpoint { created: Time::parse(date).unwrap(), ..Checkpoint::default() };
        assert_eq!(latest(&[at("2026-08-17"), at("2026-08-18"), at("2026-08-16")]), Time::parse("2026-08-18"));
        assert_eq!(latest(&[]), None);
    }
}
