// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! JavaScript behaviour that saved data, hashes and prompts depend on.

use icu_collator::{Collator, CollatorBorrowed, options::CollatorOptions};
use regex::Regex;
use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, PrettyFormatter};
use std::cmp::Ordering;
use std::io::{self, Write};
use std::sync::LazyLock;

/// `String(number)`: `1` for 1.0, `1e+21`, `1.5e-7`.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if value == 0.0 {
        return "0".into();
    }
    let magnitude = value.abs();
    let sign = if value < 0.0 { "-" } else { "" };
    let (digits, exponent) = shortest_digits(magnitude);
    let (count, point) = (digits.len() as i32, exponent + 1);
    if (1e-6..1e21).contains(&magnitude) {
        return if point >= count {
            format!("{sign}{digits}{}", "0".repeat((point - count) as usize))
        } else if point > 0 {
            let (whole, rest) = digits.split_at(point as usize);
            format!("{sign}{whole}.{rest}")
        } else {
            format!("{sign}0.{}{digits}", "0".repeat(-point as usize))
        };
    }
    let (first, rest) = digits.split_at(1);
    let dot = if rest.is_empty() { "" } else { "." };
    format!("{sign}{first}{dot}{rest}e{}{exponent}", if exponent < 0 { "" } else { "+" })
}

/// The fewest digits that read back as `value`, and the exponent of the first one.
fn shortest_digits(value: f64) -> (String, i32) {
    let split = |text: String| {
        let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        (digits.replace('.', ""), exponent.parse().unwrap_or(0))
    };
    let (digits, exponent) = split(format!("{value:e}"));
    // Between two candidates that are equally close Rust takes the upper one and JavaScript the even one.
    if digits.ends_with(['1', '3', '5', '7', '9']) {
        let (longer, _) = split(format!("{value:.*e}", digits.len()));
        if let Some(lower) = longer.strip_suffix('5')
            && lower != digits
            && split(format!("{value:.800e}")).0.trim_end_matches('0') == longer
            && format!("{lower}e{}", exponent + 1 - lower.len() as i32).parse() == Ok(value)
        {
            return (lower.trim_end_matches('0').to_string(), exponent);
        }
    }
    (digits, exponent)
}

struct JsNumbers<F>(F);

macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {
        $(fn $name<W: ?Sized + Write>(&mut self, writer: &mut W $(, $arg: $ty)*) -> io::Result<()> { self.0.$name(writer $(, $arg)*) })*
    };
}

impl<F: Formatter> Formatter for JsNumbers<F> {
    fn write_f64<W: ?Sized + Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(number_to_string(value).as_bytes())
    }
    fn write_f32<W: ?Sized + Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        self.write_f64(writer, f64::from(value))
    }
    forward!(
        begin_array(),
        end_array(),
        begin_array_value(first: bool),
        end_array_value(),
        begin_object(),
        end_object(),
        begin_object_key(first: bool),
        end_object_key(),
        begin_object_value(),
        end_object_value()
    );
}

fn write_json<T: Serialize + ?Sized, F: Formatter>(value: &T, formatter: F) -> serde_json::Result<String> {
    let mut out = Vec::new();
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut out, JsNumbers(formatter)))?;
    Ok(String::from_utf8(out).unwrap_or_default())
}

/// `JSON.stringify(value)`. Keys keep their order; JavaScript puts keys that are whole numbers first.
pub fn stringify<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    write_json(value, CompactFormatter)
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    write_json(value, PrettyFormatter::with_indent(b"  "))
}

/// `text.length`: UTF-16 units.
pub fn len(text: &str) -> usize {
    if text.is_ascii() { text.len() } else { text.chars().map(char::len_utf16).sum() }
}

/// Byte offset of UTF-16 index `index`, rounded down to a character boundary.
pub fn byte_index(text: &str, index: usize) -> usize {
    if text.is_ascii() {
        return index.min(text.len());
    }
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > index {
            return at;
        }
    }
    text.len()
}

/// `text.slice(start, end)`, where a negative index counts from the end. A surrogate pair is never split.
pub fn slice(text: &str, start: isize, end: Option<isize>) -> &str {
    let length = len(text);
    let resolve = |index: isize| if index < 0 { length.saturating_sub(index.unsigned_abs()) } else { index.unsigned_abs().min(length) };
    let (from, to) = (resolve(start), end.map_or(length, resolve));
    if from >= to { "" } else { &text[byte_index(text, from)..byte_index(text, to)] }
}

/// `text.slice(0, max)`.
pub fn truncate(text: &str, max: usize) -> &str {
    &text[..byte_index(text, max)]
}

/// `number.toString(36)`
pub fn base36(mut number: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.extend(char::from_digit((number % 36) as u32, 36));
        number /= 36;
        if number == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

/// JavaScript's white space: `char::is_whitespace` without U+0085, with U+FEFF.
pub fn is_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Compiles a constant JavaScript pattern: `\d`, `\w` and `\b` are ASCII, `\s` and `.` are JavaScript's, and `[` and `&`
/// stand for themselves in a class. Flags go in front, `(?i)`. There is no look-around and no back-reference.
#[expect(clippy::expect_used, reason = "the patterns are constants, and tests compile them")]
pub fn regex(pattern: &str) -> Regex {
    Regex::new(&translate(pattern)).expect("a valid pattern")
}

/// The pattern for the `regex` crate that [`regex`] compiles.
pub fn translate(pattern: &str) -> String {
    const SPACES: &str = r"\t\n\x0B\x0C\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let Some(escaped) = chars.next() else { break };
                let class = match escaped {
                    'd' | 'D' => "0-9",
                    'w' | 'W' => "0-9A-Za-z_",
                    's' | 'S' => SPACES,
                    'b' if !in_class => {
                        out.push_str(r"(?-u:\b)");
                        continue;
                    }
                    _ => {
                        out.extend(['\\', escaped]);
                        continue;
                    }
                };
                out.extend([if escaped.is_ascii_uppercase() { "[^" } else { "[" }, class, "]"]);
            }
            '.' if !in_class => out.push_str(r"[^\n\r\x{2028}\x{2029}]"),
            '[' | '&' | '~' if in_class => out.extend(['\\', c]),
            _ => {
                in_class = c == '[' || (in_class && c != ']');
                out.push(c);
            }
        }
    }
    out
}

/// `Math.round`: halves go up, also below zero.
pub fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// `value.toFixed(digits)`, exact on the binary value like JavaScript's, with ties away from zero.
pub fn to_fixed(value: f64, digits: usize) -> String {
    // JavaScript drops the sign of -0, which is what an empty sum is in Rust.
    let value = if value == 0.0 { 0.0 } else { value };
    let text = format!("{value:.digits$}");
    // Rust rounds exact ties to even: 0.5 -> "0" where JavaScript gives "1".
    let exact = format!("{:.1$}", value.abs(), digits + 60);
    let tail = &exact[exact.len() - 60..];
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        let kept: String = exact[..exact.len() - 60].chars().filter(char::is_ascii_digit).collect();
        if let Ok(kept) = kept.parse::<u128>() {
            let up = format!("{:0>1$}", kept + 1, digits + 1);
            let (whole, fraction) = up.split_at(up.len() - digits);
            let sign = if value < 0.0 { "-" } else { "" };
            return if digits == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") };
        }
    }
    text
}

/// `new Date(ms).toISOString()`.
pub fn iso_string(ms: i64) -> String {
    let (days, in_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let year = if (0..=9999).contains(&year) { format!("{year:04}") } else { format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs()) };
    let (hour, minute, second, milli) = (in_day / 3_600_000, in_day / 60_000 % 60, in_day / 1000 % 60, in_day % 1000);
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// `Date.parse` for the ISO forms; a time without a zone is taken as UTC. `None` where it gives `NaN`.
pub fn parse_date(text: &str) -> Option<i64> {
    let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<i64>().ok())?;
    let (date, rest) = text.split_at_checked(10)?;
    let mut parts = date.split('-').map(number);
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || parts.next().is_some() {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let shifted = if month <= 2 { year - 1 } else { year };
    let (era, yoe) = (shifted.div_euclid(400), shifted.rem_euclid(400));
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let midnight = (era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468) * 86_400_000;
    if rest.is_empty() {
        return Some(midnight);
    }
    let rest = rest.strip_prefix(['T', ' '])?;
    let (clock, zone) = rest.split_at(rest.find(['Z', '+', '-']).unwrap_or(rest.len()));
    let mut parts = clock.split(':');
    let (hour, minute) = (number(parts.next()?)?, number(parts.next()?)?);
    let (second, fraction) = parts.next().map_or(("0", ""), |second| second.split_once('.').unwrap_or((second, "")));
    let (second, milli) = (number(second)?, number(format!("{fraction:0<3}").get(..3)?)?);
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
    Some(midnight + (((hour * 60 + minute - offset) * 60) + second) * 1000 + milli)
}

/// Order of `array.sort()` on strings: by UTF-16 units.
pub fn compare(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() { a.cmp(b) } else { a.encode_utf16().cmp(b.encode_utf16()) }
}

/// `a.localeCompare(b)` in English.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(icu_locale_core::locale!("en").into(), CollatorOptions::default()).ok());
    COLLATOR.as_ref().map_or_else(|| compare(a, b), |collator| collator.compare(a, b))
}

/// `encodeURIComponent`.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `decodeURIComponent`; `None` where it throws.
pub fn decode_uri_component(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            let hex = |digit: u8| char::from(digit).to_digit(16);
            out.push(u8::try_from(hex(digits[0])? * 16 + hex(digits[1])?).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_in_base_36() {
        assert_eq!([0, 35, 36, 1_764_000_000_000].map(base36), ["0", "z", "10", "midc1z40"]);
    }

    #[test]
    fn dates() {
        for ms in [0, 951_782_400_123, 1_767_225_599_999, -86_400_000] {
            assert_eq!(parse_date(&iso_string(ms)), Some(ms));
        }
        assert_eq!(parse_date("2026-01-02"), parse_date("2026-01-02T01:30:00+01:30"));
        assert_eq!(["", "yesterday", "2026-13-01", "2026-01-01T25:00Z"].map(parse_date), [None; 4]);
    }

    #[test]
    fn numbers_print_as_in_javascript() {
        for (value, text) in [
            (1.0, "1"),
            (-0.0, "0"),
            (0.1, "0.1"),
            (1e21, "1e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1e-6, "0.000001"),
            (1.5e-7, "1.5e-7"),
            (-2.5, "-2.5"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (5e-324, "5e-324"),
            (687.08038330078125, "687.0803833007812"),
            (-232.990264892578125, "-232.99026489257812"),
            (0.000001, "0.000001"),
            (123456789012345680000.0, "123456789012345680000"),
        ] {
            assert_eq!(number_to_string(value), text);
        }
        assert_eq!(stringify(&json!({"b": 1.0, "a": [0.5, null, "é\u{1f}\n"]})).unwrap(), "{\"b\":1,\"a\":[0.5,null,\"é\\u001f\\n\"]}");
        assert_eq!(stringify_pretty(&json!({"a": [], "b": {"c": 2.0}})).unwrap(), "{\n  \"a\": [],\n  \"b\": {\n    \"c\": 2\n  }\n}");
    }

    #[test]
    fn strings_are_cut_by_utf16_units() {
        assert_eq!(len("a😀b"), 4);
        assert_eq!(slice("a😀b", 1, Some(3)), "😀");
        assert_eq!(slice("a😀b", 0, Some(2)), "a");
        assert_eq!(slice("hello", -3, None), "llo");
        assert_eq!(slice("hello", 1, Some(-1)), "ell");
        assert_eq!(slice("hello", 4, Some(2)), "");
        assert_eq!(truncate("héllo", 2), "hé");
    }

    #[test]
    fn patterns_mean_what_they_mean_in_javascript() {
        assert_eq!(trim("\u{feff} a\u{85}\u{a0}\n"), "a\u{85}");
        for (pattern, text, found) in [
            (r"^\s+\S", "\u{feff}\t\u{85}", true),
            (r"\bé", "é", false),
            (r"\d", "\u{0663}", false),
            (r"^[\w.-]+$", "a_b.c-1", true),
            (r"^[^\s;&[]+$", "a[b", false),
            (r"^[^\s;&[]+$", "a\u{85}b", true),
            (r"[\s\S]", "\n", true),
            ("a.b", "a\rb", false),
            (r"(?i)^file:\/\/", "FILE://x", true),
        ] {
            assert_eq!(regex(pattern).is_match(text), found, "{pattern}");
        }
    }

    #[test]
    fn rounding_and_dates() {
        assert_eq!((round(2.5), round(-2.5), round(-2.6), round(0.49999999999999994)), (3.0, -2.0, -3.0, 0.0));
        assert_eq!((to_fixed(0.5, 0), to_fixed(2.5, 0), to_fixed(1.005, 2), to_fixed(-1.125, 2)), ("1".into(), "3".into(), "1.00".into(), "-1.13".into()));
        assert_eq!((to_fixed(12.0, 1), to_fixed(0.05, 1), to_fixed(0.125, 2)), ("12.0".into(), "0.1".into(), "0.13".into()));
        assert_eq!((to_fixed(-0.0, 1), to_fixed(-0.04, 1)), ("0.0".into(), "-0.0".into()));
        assert_eq!(iso_string(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_string(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
        assert_eq!(iso_string(-1), "1969-12-31T23:59:59.999Z");
    }

    #[test]
    fn string_order() {
        let mut names = vec!["b.ts", "A.ts", "a.ts", "_x", "B.ts", "é"];
        names.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(names, ["_x", "a.ts", "A.ts", "b.ts", "B.ts", "é"]);
        names.sort_by(|a, b| compare(a, b));
        assert_eq!(names, ["A.ts", "B.ts", "_x", "a.ts", "b.ts", "é"]);
        assert_eq!(compare("\u{ffee}", "😀"), Ordering::Greater);
    }

    #[test]
    fn uri_components() {
        assert_eq!(encode_uri_component("a b/é(1)"), "a%20b%2F%C3%A9(1)");
        assert_eq!(decode_uri_component("a%20b%2F%C3%A9").as_deref(), Some("a b/é"));
        assert_eq!(decode_uri_component("50%"), None);
    }
}
