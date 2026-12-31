// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The title and state of a call's card.

use knox_types::{Tool, ToolStatus};
use knox_util::js;
use serde_json::{Map, Value};

use super::args::display_args;
use super::names::is_ask_user;
use crate::state::ToolCall;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusIcon {
    Spinner,
    Arrow,
    Check,
    Cross,
}

pub fn icon(status: ToolStatus) -> StatusIcon {
    match status {
        ToolStatus::Generating | ToolStatus::Calling => StatusIcon::Spinner,
        ToolStatus::Generated => StatusIcon::Arrow,
        ToolStatus::Done => StatusIcon::Check,
        ToolStatus::Canceled | ToolStatus::Errored => StatusIcon::Cross,
    }
}

pub fn is_live(status: ToolStatus) -> bool {
    matches!(status, ToolStatus::Generating | ToolStatus::Generated | ToolStatus::Calling)
}

/// Questions stay open, so the answers can be read.
pub fn shows_body(call: &ToolCall, is_collapsed: bool) -> bool {
    is_ask_user(&call.name) || is_live(call.status) || !is_collapsed
}

/// The catalog's title, or `builtin_read_file` → `Read File`.
pub fn title(name: &str, tool: Option<&Tool>) -> String {
    if let Some(title) = tool.map(|tool| &tool.display_title).filter(|title| !title.is_empty()) {
        return title.clone();
    }
    let words = name.strip_prefix("builtin_").unwrap_or(name).split(['_', '-']).filter(|word| !word.is_empty());
    let capitalize = |word: &str| {
        let mut chars = word.chars();
        chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
    };
    words.map(capitalize).collect::<Vec<_>>().join(" ")
}

/// The title with the kind of tool before it, in the list of tools: `[Files] Read File`.
pub fn categorized_title(name: &str, tool: Option<&Tool>) -> String {
    let categories: [(&str, &[&str]); 6] = [
        ("Memory", &["memory"]),
        ("Files", &["file", "directory", "map"]),
        ("Search", &["search"]),
        ("Terminal", &["terminal", "command"]),
        ("Diff", &["diff"]),
        ("Web", &["web"]),
    ];
    let category = categories.iter().find(|(_, parts)| parts.iter().any(|part| name.contains(part))).map_or("Tool", |(category, _)| category);
    format!("[{category}] {}", title(name, tool))
}

/// Fills the `{{ name }}` and `{{{ name }}}` of a tool's sentence with its arguments.
fn fill(template: &str, args: &Map<String, Value>) -> String {
    let filled = re!(r"\{\{\{?\s*(\w+)\s*\}?\}\}").replace_all(template, |found: &regex::Captures| {
        let value = match args.get(&found[1]) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
        };
        // Without a folder the tool takes the workspace.
        if &found[1] == "directory_path" && js::trim(&value).is_empty() { ".".into() } else { value }
    });
    js::trim(&filled).to_string()
}

/// What a call does. The catalogs mark a path with `<code class="filepath-badge">`, which 2.x's page drew as a badge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sentence {
    pub text: String,
    pub badge: Option<String>,
    /// The words after the badge.
    pub end: String,
}

/// What the call does, in the catalog's words: `Read src/a.ts`. `None` when the catalog has no words for this state.
pub fn sentence(call: &ToolCall, tool: Option<&Tool>) -> Option<Sentence> {
    let tool = tool?;
    let template = match call.status {
        ToolStatus::Done => tool.has_already.as_ref(),
        ToolStatus::Calling => tool.is_currently.as_ref().or(tool.would_like_to.as_ref()),
        _ => tool.would_like_to.as_ref(),
    };
    let template = template.filter(|template| !template.is_empty())?;
    let args = display_args(call);
    // Split before it is filled: an argument may hold such a mark, too.
    let Some(marked) = re!(r"(?s)^(.*?)<code\b[^>]*>(.*?)</code>(.*)$").captures(template) else {
        return Some(Sentence { text: fill(template, &args), ..Sentence::default() });
    };
    let [text, badge, end] = [1, 2, 3].map(|part| fill(&marked[part], &args));
    Some(Sentence { text, badge: Some(badge).filter(|badge| !badge.is_empty()), end })
}

/// The words before the sentence: `Knox would like to …`, `Failed: …`. Running and finished calls have none.
pub fn intro_key(status: ToolStatus) -> Option<&'static str> {
    match status {
        ToolStatus::Generating => Some("toolGenerating"),
        ToolStatus::Generated => Some("toolWouldLikeTo"),
        ToolStatus::Canceled => Some("toolWasCanceled"),
        ToolStatus::Errored => Some("toolHasFailed"),
        ToolStatus::Calling | ToolStatus::Done => None,
    }
}

/// The words before the title of a tool that has no sentence.
pub fn fallback_key(status: ToolStatus) -> &'static str {
    match status {
        ToolStatus::Calling => "toolUsing",
        ToolStatus::Done => "toolUsed",
        _ => "toolUse",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn words_of_each_state() {
        use ToolStatus::*;
        for (status, shown_icon, intro, fallback) in [
            (Generating, StatusIcon::Spinner, Some("toolGenerating"), "toolUse"),
            (Generated, StatusIcon::Arrow, Some("toolWouldLikeTo"), "toolUse"),
            (Calling, StatusIcon::Spinner, None, "toolUsing"),
            (Done, StatusIcon::Check, None, "toolUsed"),
            (Canceled, StatusIcon::Cross, Some("toolWasCanceled"), "toolUse"),
            (Errored, StatusIcon::Cross, Some("toolHasFailed"), "toolUse"),
        ] {
            assert_eq!((icon(status), intro_key(status), fallback_key(status)), (shown_icon, intro, fallback), "{status:?}");
        }
        let call = |name: &str, status| ToolCall::new("a", name, "", status);
        assert!(shows_body(&call("x", Calling), true) && !shows_body(&call("x", Done), true) && shows_body(&call("builtin_ask_user", Done), true));
        assert_eq!((title("builtin_read_file", None).as_str(), categorized_title("builtin_read_file", None).as_str()), ("Read File", "[Files] Read File"));
    }

    #[test]
    fn sentences() {
        let tool = |value| serde_json::from_value::<Tool>(value).unwrap();
        let folder = tool(json!({
            "function": {"name": "builtin_view_subdirectory"}, "displayTitle": "Folder", "readonly": true, "group": "Built-In",
            "wouldLikeTo": "View \"{{{ directory_path }}}\"", "isCurrently": "Getting \"{{ directory_path }}\"", "hasAlready": "Viewed \"{{{directory_path}}}\"",
        }));
        let says = |call: &ToolCall| sentence(call, Some(&folder)).unwrap().text;
        let mut call = ToolCall::new("a", "builtin_view_subdirectory", r#"{"directory_path": "a<b"#, ToolStatus::Generating);
        assert_eq!(says(&call), "View \"a<b\"");
        (call.arguments, call.status) = ("{}".into(), ToolStatus::Calling);
        assert_eq!(says(&call), "Getting \".\"");
        call.status = ToolStatus::Done;
        assert_eq!(says(&call), "Viewed \".\"");
        assert_eq!((sentence(&call, None), title("x", Some(&folder)).as_str()), (None, "Folder"));
    }

    /// Every text that the tools have, in both languages: none shows its markup.
    #[test]
    fn a_path_is_a_badge_and_no_markup_is_shown() {
        let mut badges = 0;
        for catalog in [include_str!("../../../knox_util/locales/core/en/tools.json"), include_str!("../../../knox_util/locales/core/zh/tools.json")] {
            let texts: Map<String, Value> = serde_json::from_str(catalog).unwrap();
            for text in texts.values().filter_map(Value::as_str) {
                let tool = Tool { has_already: Some(text.into()), ..Tool::default() };
                let mut call = ToolCall::new("a", "x", r#"{"filepath": "src/a.rs"}"#, ToolStatus::Done);
                let said = sentence(&call, Some(&tool)).unwrap();
                assert!(!said.text.contains('<') && !said.end.contains('<'), "{said:?}");
                if text.contains("<code") {
                    assert_eq!(said.badge.as_deref(), Some("src/a.rs"));
                    call.arguments = r#"{"filepath": "<code>a</code>"}"#.into();
                    assert_eq!(sentence(&call, Some(&tool)).unwrap().badge.as_deref(), Some("<code>a</code>"));
                    badges += 1;
                }
            }
        }
        assert_eq!(badges, 24);
    }
}
