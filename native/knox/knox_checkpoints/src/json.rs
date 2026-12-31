// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! JSON files of the store.

use serde::de::DeserializeOwned;
use std::borrow::Cow;

/// `JSON.parse` of a file. 2.x cuts descriptions and labels by UTF-16 units, so a file may hold half of an emoji
/// (`\ud83d`), and Node reads bytes that are not UTF-8 as U+FFFD; `serde_json` refuses both.
pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(bytes).or_else(|error| match repair(&String::from_utf8_lossy(bytes)) {
        Cow::Owned(text) => serde_json::from_str(&text),
        Cow::Borrowed(text) if text.len() != bytes.len() || text.as_bytes() != bytes => serde_json::from_str(text),
        Cow::Borrowed(_) => Err(error),
    })
}

/// Replaces the escape of a lone surrogate by the escape of U+FFFD.
fn repair(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let unit = |at: usize| (bytes.get(at..at + 2)? == b"\\u").then(|| u16::from_str_radix(text.get(at + 2..at + 6)?, 16).ok())?;
    let mut out = String::new();
    let (mut copied, mut at) = (0, 0);
    while let Some(found) = text[at..].find('\\') {
        at += found;
        let alone = match unit(at) {
            Some(0xD800..=0xDBFF) if matches!(unit(at + 6), Some(0xDC00..=0xDFFF)) => {
                at += 12;
                continue;
            }
            Some(0xD800..=0xDFFF) => true,
            Some(_) => false,
            // Any other escape: skip the escaped character, which may be a backslash.
            None => {
                at += 1 + text[at + 1..].chars().next().map_or(0, char::len_utf8);
                continue;
            }
        };
        if alone {
            out.push_str(&text[copied..at]);
            out.push_str("\\ufffd");
            copied = at + 6;
        }
        at += 6;
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_an_emoji_does_not_lose_the_file() {
        for (json, text) in [
            (&br#"["Fix \ud83d"]"#[..], "Fix \u{fffd}"),
            (br#"["\ud83d\ude00 \ud83dx"]"#, "😀 \u{fffd}x"),
            (br#"["\\ud83d \ude00"]"#, "\\ud83d \u{fffd}"),
            (b"[\"a\xffb\"]", "a\u{fffd}b"),
        ] {
            assert_eq!(parse::<Vec<String>>(json).unwrap(), [text]);
        }
        assert!(parse::<Vec<String>>(br#"["\ud83d""#).is_err());
        assert!(parse::<Vec<String>>(b"{not json").is_err());
    }
}
