// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the heads of charters and of custom agents ([`CustomAgent`](super::CustomAgent)) have in common.

use knox_util::js;

pub fn is_name(name: &str) -> bool {
    re!(r"^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$").is_match(name)
}

/// `tech-lead` for `file:///x/tech-lead.md`.
pub fn file_stem(source: &str) -> &str {
    let name = source.rsplit(['/', '\\']).next().unwrap_or(source);
    match name.len().checked_sub(3).and_then(|at| name.split_at_checked(at)) {
        Some((stem, end)) if end.eq_ignore_ascii_case(".md") => stem,
        _ => name,
    }
}

/// `a, b` as a list.
pub(super) fn split_commas(text: &str) -> Vec<String> {
    text.split(',').map(js::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()
}
