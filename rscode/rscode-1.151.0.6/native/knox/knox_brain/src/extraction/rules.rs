// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a message states that lasts, found by its wording (REL-08): decisions, preferences, fixes, patterns, conventions and what the
//! project is. No model is asked, so it runs for every message.

use crate::text::words::content_words;
use crate::types::{SemanticCategory, StoreInput};
use knox_util::js;
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// The wording only suggests that it matters.
pub const IMPORTANCE: f64 = 0.45;
/// The user said "remember".
pub const REMEMBER_IMPORTANCE: f64 = 0.85;
const TITLE_CHARS: usize = 80;
/// A sentence with fewer characters says nothing.
const SENTENCE_CHARS: usize = 10;

const LIGHT_VERBS: [&str; 18] =
    ["do", "try", "make", "get", "go", "keep", "take", "put", "look", "check", "update", "fix", "add", "change", "start", "stop", "run", "see"];
const PROJECT_WORDS: [&str; 6] = ["project", "codebase", "architecture", "code", "app", "application"];
const CLAIM_VERBS: [&str; 15] =
    ["uses", "use", "used", "has", "have", "runs", "stores", "store", "implements", "requires", "based", "written", "consists", "includes", "using"];
const FIX_HINTS: [&str; 6] = ["fix", "solved", "resolved", "the issue was", "the problem was", "the solution"];

fn all(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().map(|pattern| js::regex(&format!("(?i){pattern}"))).collect()
}

static DECISIONS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"(?:(?:we|i)(?:'ve| have)? decided(?: to)?)\s+(.+)",
        r"(?:i(?:'ve|'ll| will| have)? (?:decided|chosen|picked|selected|opted|gone with))\s+(.+)",
        r"(?:(?:let's|we(?:'ll)?) (?:go with|use|pick|choose|switch to|adopt))\s+(.+)",
        r"(?:(?:we're|we are)\s+(?:going to\s+|gonna\s+)?(?:use|switch to|adopt|going with))\s+(.+)",
        r"(?:the (?:decision|choice|plan) is(?: to)?)\s+(.+)",
        r"(?:(?:i|we) (?:should|must|need to))\s+(.+)",
    ])
});

static PREFERENCES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"(?:i (?:prefer|like|want|always use|favor))\s+(.+)",
        r"(?:(?:please )?(?:always|never|don't))\s+(.+)",
        r"(?:my (?:preference|style|convention|standard) is)\s+(.+)",
        r"(?:use|using)\s+(?P<tool>\S+)\s+instead of\s+(.+)",
        r"(?:use|using)\s+(?P<tool>\S+)\s+for\s+(.{3,60})",
        r"(?:default(?:ing)? to)\s+(.+)",
        r"(?:going (?:with|forward with)|from now on)\s+(.+)",
        r"(?:stick (?:to|with))\s+(.+)",
    ])
});

static FIXES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"(?:the (?:fix|solution|issue|problem|error) (?:is|was))\s+(.+)",
        r"(?:(?:fixed|solved|resolved) (?:by|with|it:?))\s+(.+)",
        r"(?:(?:to fix|to solve|to resolve) (?:this|it|the))\s+(.+)",
    ])
});

static CONVENTIONS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    all(&[
        r"(?:(?:the|our|this) (?:convention|rule|standard|practice|guideline) is)\s+(.+)",
        r"(?:(?:we|you) (?:should |must )?(?:always|never))\s+(.+)",
        r"(?:(?:follow|use) the (?:\w+ )?(?:convention|pattern|style))\s*[:.]?\s*(.+)",
    ])
});

fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.split(['.', '!', '?', '\n']).filter(|sentence| js::len(js::trim(sentence)) > SENTENCE_CHARS)
}

pub fn looks_like_fix(text: &str) -> bool {
    let text = text.to_lowercase();
    FIX_HINTS.iter().any(|hint| text.contains(hint))
}

/// "Let me look at this", "I'll update the file": what the assistant is about to do.
fn is_filler(text: &str) -> bool {
    static STARTS: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:let me|i['’]ll|i will|here['’]?s|here is)\b"));
    STARTS.is_match(js::trim(text))
}

pub fn is_only_filler(text: &str) -> bool {
    let mut sentences = sentences(text).peekable();
    if sentences.peek().is_none() { is_filler(text) } else { sentences.all(is_filler) }
}

/// Nothing, or one word of thanks or consent.
fn is_ack(text: &str) -> bool {
    static ACK: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:ok|okay|thanks|thank you|got it|cool|sure|yes|yep|yeah|no|nah)[\s.!]*$"));
    let text = js::trim(text);
    text.is_empty() || (js::len(text) <= 40 && ACK.is_match(text))
}

/// Something is named, not only done: "we should do it" is no decision.
fn names_something(text: &str) -> bool {
    content_words(text).iter().any(|word| js::len(word) >= 3 && !LIGHT_VERBS.contains(&word.as_str()))
}

fn is_project_claim(sentence: &str) -> bool {
    let words: Vec<String> = content_words(sentence).into_iter().filter(|word| !PROJECT_WORDS.contains(&word.as_str())).collect();
    !js::trim(sentence).ends_with('?') && words.len() >= 2 && words.iter().any(|word| CLAIM_VERBS.contains(&word.as_str()))
}

/// The first ten words that are no filler.
fn keywords(text: &str) -> String {
    const FILLER: &str = " the a an is are was were be been being have has had do does did will would could should may might shall can to of in for on \
                          with at by from as this that it its i me my we our you your and or but not ";
    let text = text.to_lowercase();
    let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    words.filter(|word| word.len() > 2 && !FILLER.contains(&format!(" {word} "))).take(10).collect::<Vec<_>>().join(", ")
}

fn memory(category: SemanticCategory, label: &str, name: &str, content: &str, importance: f64) -> StoreInput {
    StoreInput {
        category,
        title: format!("{label}: {}", js::truncate(name, TITLE_CHARS)),
        content: js::trim(content).into(),
        importance: Some(importance),
        keywords: Some(keywords(content)),
        ..StoreInput::default()
    }
}

/// What the first pattern that fits says. `is_kept` decides about its whole match and what it names.
fn first(patterns: &[Regex], text: &str, category: SemanticCategory, label: &str, is_kept: impl Fn(&str, &str) -> bool) -> Option<StoreInput> {
    patterns.iter().find_map(|pattern| {
        let found = pattern.captures(text)?;
        let (whole, named) = (&found[0], &found[1]);
        is_kept(whole, named).then(|| memory(category, label, named, whole, IMPORTANCE))
    })
}

/// The lasting statements of a message (`extractSemanticMemories`).
pub fn extract(text: &str, role: &str) -> Vec<StoreInput> {
    if role == "assistant" && is_only_filler(text) {
        return Vec::new();
    }
    let mut found = Vec::new();
    if role == "user" {
        found.extend(remember(text));
    }
    let decision = decision(text);
    // "We decided to use SQLite for …" is not also a preference.
    if role == "user" && decision.is_none() {
        found.extend(preference(text));
    } else {
        found.extend(decision);
    }
    let names = |_: &str, named: &str| names_something(named);
    if looks_like_fix(text) {
        found.extend(first(&FIXES, text, SemanticCategory::ErrorFix, "Fix", names));
    }
    if role == "assistant" {
        found.extend(patterns(text));
    }
    found.extend(first(&CONVENTIONS, text, SemanticCategory::Insight, "Convention", names));
    found.extend(project(text));
    found
}

fn remember(text: &str) -> Option<StoreInput> {
    static REMEMBER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)(?:please |kindly )?remember (?:that |this )?(.+)"));
    let found = REMEMBER.captures(text).filter(|found| names_something(&found[1]))?;
    Some(memory(SemanticCategory::Fact, "Remember", &found[1], &found[0], REMEMBER_IMPORTANCE))
}

fn decision(text: &str) -> Option<StoreInput> {
    static OBLIGATION: LazyLock<Regex> = LazyLock::new(|| js::regex("(?i)should|must|need to"));
    first(&DECISIONS, text, SemanticCategory::Decision, "Decision", |whole, named| !is_filler(whole) && (!OBLIGATION.is_match(whole) || names_something(named)))
}

fn preference(text: &str) -> Option<StoreInput> {
    PREFERENCES.iter().find_map(|pattern| {
        let found = of_a_tool(pattern, text)?;
        names_something(&found[1]).then(|| memory(SemanticCategory::Preference, "Preference", &found[1], &found[0], IMPORTANCE))
    })
}

/// "Use the debugger for this" is about a step, "use bun for scripts" is a preference: an article is no tool.
fn of_a_tool<'a>(pattern: &Regex, text: &'a str) -> Option<Captures<'a>> {
    static ARTICLE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:the|a|an|this|that)\b"));
    let mut from = 0;
    loop {
        let found = pattern.captures_at(text, from)?;
        if !found.name("tool").is_some_and(|tool| ARTICLE.is_match(tool.as_str())) {
            return Some(found);
        }
        // Every match starts with a letter "u".
        from = found.get_match().start() + 1;
    }
}

/// The first two blocks of code of an answer, each with the sentence that leads to it.
fn patterns(text: &str) -> Vec<StoreInput> {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| js::regex(r"```[\s\S]*?```"));
    let mut found = Vec::new();
    for block in BLOCK.find_iter(text).take(2).map(|block| block.as_str()).filter(|block| (51..2000).contains(&js::len(block))) {
        let before = &text[..text.find(block).unwrap_or(0)];
        let start = js::len(before).saturating_sub(200) as isize;
        let lead = js::trim(js::trim(js::slice(before, start, None)).rsplit(['.', '!', '?', '\n']).next().unwrap_or_default());
        if js::len(lead) > SENTENCE_CHARS && !is_filler(lead) {
            let mut pattern = memory(SemanticCategory::CodePattern, "Pattern", lead, lead, IMPORTANCE);
            pattern.content = format!("{lead}\n{block}");
            found.push(pattern);
        }
    }
    found
}

fn project(text: &str) -> Option<StoreInput> {
    let lower = text.to_lowercase();
    if !["this project", "our project", "the codebase", "the architecture"].iter().any(|words| lower.contains(words)) {
        return None;
    }
    let about = |sentence: &&str| {
        let sentence = sentence.to_lowercase();
        ["project", "codebase", "architecture"].iter().any(|word| sentence.contains(word))
    };
    let sentence = sentences(text).filter(about).find(|sentence| !is_filler(sentence) && is_project_claim(sentence))?;
    Some(memory(SemanticCategory::ProjectContext, "Project", js::trim(sentence), sentence, IMPORTANCE))
}

/// Is there nothing in the turn that lasts (`shouldSkipPostTurnExtract`)? A short preference is something, a long answer that only says
/// what it will do is not.
pub fn is_empty_turn(user: &str, assistant: &str, tools: &str, min_chars: f64) -> bool {
    let (user, assistant, tools) = (js::trim(user), js::trim(assistant), js::trim(tools));
    if !extract(user, "user").is_empty() || !extract(assistant, "assistant").is_empty() || (js::len(tools) as f64 >= min_chars && looks_like_fix(tools)) {
        return false;
    }
    let both = js::len(user) + js::len(assistant) + if user.is_empty() || assistant.is_empty() { 0 } else { 2 };
    both == 0 || (both as f64) < min_chars || (is_ack(user) && (assistant.is_empty() || is_only_filler(assistant)))
}

/// `User: …\nAssistant: …`, as older callers send a turn.
pub fn split_labels(text: &str) -> Option<(&str, &str)> {
    static USER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)(?:^|\n)\s*User:\s*"));
    static ASSISTANT: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)(?:^|\n)\s*Assistant:\s*"));
    static REPLY: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)\n\s*Assistant:"));
    let user = USER.find(text).map(|label| {
        let rest = &text[label.end()..];
        js::trim(&rest[..REPLY.find(rest).map_or(rest.len(), |reply| reply.start())])
    });
    let assistant = ASSISTANT.find(text).map(|label| js::trim(&text[label.end()..]));
    let (user, assistant) = (user.unwrap_or_default(), assistant.unwrap_or_default());
    (!user.is_empty() || !assistant.is_empty()).then_some((user, assistant))
}

#[cfg(test)]
mod tests;
