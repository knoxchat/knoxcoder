// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rows of the `/` picker, and bookmarks (`knoxGuiInput/slash.ts`).

use knox_types::SlashCommandDescription;
use knox_util::js;

use super::doc::{ItemKind, bare_command, command_title};
use super::mentions::{Section, SectionId, SlashSource, SuggestItem, sections};

pub fn command_item(command: &SlashCommandDescription, bookmarked: &[String], recent: &[String]) -> SuggestItem {
    let title = command_title(&command.name);
    let has_prompt = command.prompt.as_deref().is_some_and(|prompt| !js::trim(prompt).is_empty());
    SuggestItem {
        id: title.clone(),
        label: title,
        description: Some(command.description.clone()),
        kind: Some(ItemKind::SlashCommand),
        bookmarked: is_bookmarked(bookmarked, &command.name),
        recent: recent.iter().any(|name| name == bare_command(&command.name)),
        slash_source: Some(if has_prompt { SlashSource::Prompt } else { SlashSource::Builtin }),
        ..Default::default()
    }
}

pub fn group_commands<'a>(items: &'a [SuggestItem], query: &str) -> Vec<Section<'a>> {
    use SectionId::*;
    if !js::trim(query).is_empty() {
        return sections(items, &[Commands], |_| Commands);
    }
    sections(items, &[Bookmarked, Recent, Commands, Prompts], |item| {
        if item.bookmarked {
            Bookmarked
        } else if item.recent {
            Recent
        } else if item.slash_source == Some(SlashSource::Prompt) {
            Prompts
        } else {
            Commands
        }
    })
}

pub fn shows_command_headers(sections: &[Section]) -> bool {
    sections.len() > 1
}

/// The letters of `query` in order; fewer letters between them score higher.
fn fuzzy_score(name: &str, query: &str) -> Option<i64> {
    let (mut rest, mut gaps) = (name, 0);
    for c in query.chars() {
        let at = rest.find(c)?;
        gaps += js::len(&rest[..at]) as i64;
        rest = &rest[at + c.len_utf8()..];
    }
    Some(4000 - gaps.min(3999))
}

fn score(item: &SuggestItem, query: &str) -> i64 {
    let name = bare_command(item.key_name()).to_lowercase();
    let query = bare_command(query).to_lowercase();
    let base = if item.bookmarked { 200_000 } else { 0 } + if item.recent { 80_000 } else { 0 };
    if query.is_empty() {
        return base;
    }
    let mut found = if name == query {
        100_000
    } else if name.starts_with(&query) {
        50_000
    } else if name.contains(&query) {
        25_000
    } else {
        0
    };
    if item.description.as_deref().unwrap_or_default().to_lowercase().contains(&query) {
        found += 8_000;
    }
    if found == 0 {
        found = fuzzy_score(&name, &query).unwrap_or(0);
    }
    if found == 0 { 0 } else { base + found - js::len(&name).min(50) as i64 }
}

impl SuggestItem {
    fn key_name(&self) -> &str {
        if self.id.is_empty() { &self.label } else { &self.id }
    }
}

/// Best match first; with a query, only matches.
pub fn rank_commands(items: Vec<SuggestItem>, query: &str) -> Vec<SuggestItem> {
    let query = js::trim(query);
    let mut scored: Vec<(i64, SuggestItem)> = items.into_iter().map(|item| (score(&item, query), item)).collect();
    if !query.is_empty() {
        scored.retain(|(score, _)| *score > 0);
    }
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, item)| item).collect()
}

pub fn is_bookmarked(bookmarked: &[String], name: &str) -> bool {
    bookmarked.iter().any(|entry| bare_command(entry) == bare_command(name))
}

/// Bookmarks are stored by bare name, so that the prompts list and the picker agree.
pub fn toggle_bookmark(bookmarked: &[String], name: &str) -> Vec<String> {
    let bare = bare_command(name);
    if is_bookmarked(bookmarked, bare) {
        return bookmarked.iter().filter(|entry| bare_command(entry) != bare).cloned().collect();
    }
    bookmarked.iter().map(|entry| bare_command(entry)).chain([bare]).map(str::to_string).collect()
}

/// `/name rest` at the start of a message. `None` when it does not start with a command.
pub fn leading(text: &str) -> Option<(&str, &str)> {
    let command = re!(r"^/([^\s]+)(?:\s+([\s\S]*))?$").captures(text)?;
    Some((command.get(1)?.as_str(), command.get(2).map_or("", |rest| rest.as_str())))
}

/// The prompt of a command with what the user typed after it: in place of `{{{ input }}}`, else below.
pub fn expand_prompt(prompt: &str, input: &str) -> String {
    let slot = re!(r"\{\{\{\s*input\s*\}\}\}");
    if slot.is_match(prompt) {
        js::trim(&slot.replace_all(prompt, regex::NoExpand(input))).into()
    } else if js::trim(input).is_empty() {
        js::trim(prompt).into()
    } else {
        format!("{}\n\n{input}", js::trim(prompt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_in_a_message() {
        assert_eq!(leading("/autonomous ship it"), Some(("autonomous", "ship it")));
        assert_eq!(leading("/init"), Some(("init", "")));
        assert_eq!((leading("ship /it"), leading("/ it")), (None, None));
        assert_eq!(expand_prompt("Hello {{{ input }}}", "world"), "Hello world");
        assert_eq!(expand_prompt("Pay {{{input}}}", "$1"), "Pay $1");
        assert_eq!(expand_prompt("Use this", "extra"), "Use this\n\nextra");
        assert_eq!(expand_prompt(" Use this ", " "), "Use this");
    }

    fn command(name: &str, description: &str, prompt: Option<&str>) -> SlashCommandDescription {
        SlashCommandDescription { name: name.into(), description: description.into(), prompt: prompt.map(str::to_string), params: None }
    }

    #[test]
    fn commands_are_ranked_and_grouped() {
        let commands = [
            command("review", "Review the diff", None),
            command("/commit", "Write a message", None),
            command("explain", "x", Some("Explain")),
            command("init", "", None),
        ];
        let (bookmarked, recent) = (["init".to_string()], ["commit".to_string()]);
        let items: Vec<_> = commands.iter().map(|command| command_item(command, &bookmarked, &recent)).collect();
        let ids = |query: &str| rank_commands(items.clone(), query).into_iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(""), ["/init", "/commit", "/review", "/explain"]);
        assert_eq!(ids("rev"), ["/review"]);
        // In the description, then by letters in order.
        assert_eq!(ids("message"), ["/commit"]);
        assert_eq!(ids("cmt"), ["/commit"]);
        assert_eq!(ids("zz"), Vec::<String>::new());
        let sections = group_commands(&items, "");
        assert_eq!(
            sections.iter().map(|section| section.id).collect::<Vec<_>>(),
            [SectionId::Bookmarked, SectionId::Recent, SectionId::Commands, SectionId::Prompts]
        );
        assert!(shows_command_headers(&sections) && !shows_command_headers(&group_commands(&items, "re")));
    }

    #[test]
    fn bookmarks_are_bare_names() {
        let once = toggle_bookmark(&["/review".into()], "/commit");
        assert_eq!(once, ["review", "commit"]);
        assert_eq!(toggle_bookmark(&once, "review"), ["commit"]);
    }
}
