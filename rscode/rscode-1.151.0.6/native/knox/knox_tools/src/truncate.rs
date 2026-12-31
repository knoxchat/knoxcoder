// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One way to cut long output, with the same limits and hints in every tool (K-033, `core/tools/truncateOutput.ts`).

use knox_util::js;
use std::borrow::Cow;

pub const MAX_LINES: usize = 2000;
/// UTF-16 units.
pub const MAX_CHARS: usize = 60_000;
pub const HEAD_TAIL_LINES: usize = 40;

fn line_count(text: &str) -> usize {
    text.matches('\n').count() + 1
}

/// `capLines`: the first `max` lines, then what `hint` says about the rest. It gets the number of lines left out.
pub fn cap_lines(text: &str, max: usize, hint: impl FnOnce(usize) -> String) -> Cow<'_, str> {
    let count = line_count(text);
    if count <= max {
        return Cow::Borrowed(text);
    }
    let end = text.match_indices('\n').nth(max.saturating_sub(1)).map_or(text.len(), |(at, _)| at);
    Cow::Owned(format!("{}\n{}", &text[..end], hint(count - max)))
}

/// `headTail`: without the lines in the middle.
pub fn head_tail(text: &str, head: usize, tail: usize) -> Cow<'_, str> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() <= head + tail {
        return Cow::Borrowed(text);
    }
    let omitted = lines.len() - head - tail;
    Cow::Owned(format!("{}\n… truncated {omitted} middle lines …\n{}", lines[..head].join("\n"), lines[lines.len() - tail..].join("\n")))
}

/// `capChars`: at most `max` UTF-16 units, cut at the end of a line when one is near.
pub fn cap_chars<'a>(text: &'a str, max: usize, hint: &str) -> Cow<'a, str> {
    if js::len(text) <= max {
        return Cow::Borrowed(text);
    }
    let end = js::byte_index(text, max);
    // A line break right at the limit counts too.
    let cut = text[..text[end..].starts_with('\n').then_some(end + 1).unwrap_or(end)].rfind('\n').filter(|cut| js::len(&text[..*cut]) >= max.div_ceil(2));
    let kept = &text[..cut.unwrap_or(end)];
    Cow::Owned(format!("{kept}\n… output truncated at {max} chars ({} lines omitted); {hint}.", line_count(text) - line_count(kept)))
}

/// The hint of [`cap_chars`] for tools without a better one.
pub const NARROW_HINT: &str = "narrow the query or pass a smaller range";

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(prefix: &str, count: usize) -> String {
        (1..=count).map(|n| format!("{prefix}{n}")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn lines_beyond_the_limit_go() {
        let text = cap_lines(&numbered("l", 50), 10, |left| format!("… {left} more lines. Continue with startLine=11.")).into_owned();
        assert_eq!(text, format!("{}\n… 40 more lines. Continue with startLine=11.", numbered("l", 10)));
        assert_eq!(cap_lines("a\nb", 2, |_| unreachable!()), "a\nb");
    }

    #[test]
    fn the_middle_goes() {
        let text = head_tail(&numbered("l", 100), 3, 3).into_owned();
        assert_eq!(text, "l1\nl2\nl3\n… truncated 94 middle lines …\nl98\nl99\nl100");
        assert_eq!(head_tail("a\nb", 1, 1), "a\nb");
    }

    /// Expected texts from `capChars` of 2.x.
    #[test]
    fn long_text_is_cut_at_a_line() {
        assert_eq!(cap_chars("abc", 60_000, NARROW_HINT), "abc");
        for (text, max, expected) in [
            ("aaaa\nbbbb\ncccc", 10, "aaaa\nbbbb\n… output truncated at 10 chars (1 lines omitted); narrow."),
            ("aaaa\nbbbb\ncccc", 9, "aaaa\nbbbb\n… output truncated at 9 chars (1 lines omitted); narrow."),
            ("aaaa\nbbbb\ncccc", 8, "aaaa\n… output truncated at 8 chars (2 lines omitted); narrow."),
            ("aaaa\nbbbbbbbbbbbbbb", 12, "aaaa\nbbbbbbb\n… output truncated at 12 chars (0 lines omitted); narrow."),
            ("éééééé", 3, "ééé\n… output truncated at 3 chars (0 lines omitted); narrow."),
        ] {
            assert_eq!(cap_chars(text, max, "narrow"), expected);
        }
    }
}
