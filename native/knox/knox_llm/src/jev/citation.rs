// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether a file that the answer quotes says what the answer claims (`core/jev/citation.ts`). A quote that is not in the file is
//! made up, which needs no model to see.

use super::config::Runtime;
use super::guardrail::Guardrail;
use super::questions::{Questions, question, question_about};
use super::turn::{Judgment, user_text};
use super::{Jev, LOG, Purpose, clip, one_line};
use crate::messages::content::render;
use anyhow::Result;
use knox_types::{CancellationToken, ChatMessage, ChatRole};
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::borrow::Cow;

/// From this confidence on a verdict stands without a look at it.
const SURE: f64 = 0.8;
const MOST_CITATIONS: usize = 3;
const SHORTEST_QUOTE: usize = 8;
const QUOTE_CHARS: usize = 800;
const CLAIM_CHARS: usize = 800;
const SECTION_CHARS: usize = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Verified,
    Contradicted,
    Unsupported,
    Fabricated,
    Skipped,
}

/// Serialized, this is its entry in the prompt log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Citation {
    pub verdict: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub reason: String,
    #[serde(skip)]
    sure: bool,
}

impl Citation {
    fn skipped() -> Self {
        Self { verdict: Verdict::Skipped, path: None, reason: "Jev citation check skipped".into(), sure: true }
    }

    fn needs_review(&self) -> bool {
        match self.verdict {
            Verdict::Skipped => false,
            Verdict::Verified => !self.sure,
            Verdict::Contradicted | Verdict::Unsupported | Verdict::Fabricated => true,
        }
    }
}

/// What the assistant could have quoted: results of tools, and messages of the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub path: String,
    pub content: String,
}

/// A code block with a path in its first line, and the sentence before it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Quote<'a> {
    path: &'a str,
    /// What is looked for in the sources, here and not by the model.
    text: &'a str,
    /// What the model reads of it.
    shown: Cow<'a, str>,
    claim: String,
}

impl Quote<'_> {
    /// The part of a source to show the model. `None` when the quote is made up.
    fn section<'a>(&self, sources: &'a [Source]) -> Option<Cow<'a, str>> {
        let quote = normalized(self.text);
        let holds = |source: &&Source| js::len(&quote) >= SHORTEST_QUOTE && normalized(&source.content).contains(&quote);
        let source = match sources.iter().find(|source| same_file(self.path, &source.path)) {
            Some(source) => Some(source).filter(holds),
            None => sources.iter().find(holds),
        };
        source.map(|source| clip(&source.content, SECTION_CHARS))
    }

    fn state(&self, section: &str) -> Value {
        let claim = if self.claim.is_empty() { format!("The assistant quoted {} as evidence.", self.path) } else { self.claim.clone() };
        json!({
            "claim": clip(&claim, CLAIM_CHARS),
            "section": section,
            "quote": self.shown,
            "source_path": self.path,
        })
    }
}

fn normalized(text: &str) -> String {
    one_line(&text.replace(['\u{201c}', '\u{201d}'], "\"").replace(['\u{2018}', '\u{2019}'], "'"))
}

fn same_file(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|path| path.replace('\\', "/").to_lowercase());
    !a.is_empty() && !b.is_empty() && (a.ends_with(&b) || b.ends_with(&a))
}

fn looks_like_path(text: &str) -> bool {
    let text = js::trim(text).trim_matches(['`', '\'', '"']);
    !text.is_empty()
        && js::len(text) <= 240
        && !text.contains(js::is_space)
        && (text.contains('/') || re!(r"(?i)\.(c|h|cc|hh|cpp|hpp|rs|ts|tsx|js|jsx|py|go|java|toml|yml|yaml|md|s|ld|mk)$").is_match(text))
}

/// The path in `12:15:mm/filemap.c` or in `c mm/filemap.c`.
fn path_of_fence(header: &str) -> Option<&str> {
    let header = js::trim(header);
    let after_lines = re!(r"^\d+:\d+:(.+)$").captures(header).and_then(|found| found.get(1)).map(|path| js::trim(path.as_str()));
    after_lines.filter(|path| looks_like_path(path)).or_else(|| header.split(js::is_space).next_back().filter(|word| looks_like_path(word)))
}

fn last_sentence(text: &str) -> String {
    let text = one_line(text);
    let start = text.match_indices(' ').filter(|(at, _)| text[..*at].ends_with(['.', '!', '?'])).last().map_or(0, |(at, _)| at + 1);
    clip(&text[start..], CLAIM_CHARS).into_owned()
}

/// `extractFileCitations`
fn quotes(completion: &str) -> Vec<Quote<'_>> {
    let mut found = Vec::new();
    let mut end = 0;
    for fence in re!(r"```([^\n`]*)\n([\s\S]*?)```").captures_iter(completion) {
        let (whole, [header, text]) = fence.extract();
        let start = fence.get_match().start();
        let text = js::trim(text);
        if let Some(path) = path_of_fence(header).filter(|_| js::len(text) >= SHORTEST_QUOTE) {
            found.push(Quote { path, text: js::truncate(text, QUOTE_CHARS), shown: clip(text, QUOTE_CHARS), claim: last_sentence(&completion[end..start]) });
            if found.len() == MOST_CITATIONS {
                break;
            }
        }
        end = start + whole.len();
    }
    found
}

fn path_of_call(arguments: &str) -> Option<String> {
    match serde_json::from_str::<Value>(arguments) {
        Ok(arguments) => {
            let mut values = ["filepath", "path", "target_file", "file"].iter().filter_map(|key| arguments.get(key)?.as_str());
            values.find(|value| !js::trim(value).is_empty()).map(|value| js::trim(value).to_string())
        }
        Err(_) => {
            let found = re!(r#""(?:filepath|path|target_file|file)"\s*:\s*"([^"]+)""#).captures(arguments)?;
            Some(found[1].to_string())
        }
    }
}

/// `collectSourcesFromMessages`: a tool result belongs to the file that the last call before it read.
pub(super) fn sources(messages: &[ChatMessage]) -> Vec<Source> {
    let mut sources = Vec::new();
    let mut read = String::new();
    for message in messages {
        match message.role() {
            ChatRole::Assistant => {
                for function in message.tool_calls().iter().filter_map(|call| call.function.as_ref()) {
                    let name = function.name.as_deref().unwrap_or_default();
                    if name.to_lowercase().contains("read") || name.contains("exact_search") || name.contains("grep") {
                        read = function.arguments.as_deref().and_then(path_of_call).unwrap_or(read);
                    }
                }
            }
            role @ (ChatRole::Tool | ChatRole::User) => {
                let content = render(message);
                if !js::trim(&content).is_empty() {
                    let path = if role == ChatRole::Tool { std::mem::take(&mut read) } else { String::new() };
                    sources.push(Source { path, content: content.into_owned() });
                }
            }
            ChatRole::System | ChatRole::Thinking => {}
        }
    }
    sources
}

/// What the checks of a finished answer found.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub guardrail: Guardrail,
    pub citations: Vec<Citation>,
}

impl Review {
    /// What the user reads under the answer.
    pub fn warning(&self) -> Option<String> {
        let bad = self.citations.iter().filter(|citation| citation.needs_review()).map(|citation| {
            let verdict = json!(citation.verdict);
            let verdict = verdict.as_str().unwrap_or_default();
            citation.path.as_ref().map_or_else(|| verdict.to_string(), |path| format!("{verdict} ({path})"))
        });
        let bad = bad.collect::<Vec<_>>().join("; ");
        let citations = (!bad.is_empty()).then(|| format!("[Jev] Citation check: {bad}. Do not treat fabricated or contradicted quotes as facts."));
        let warnings: Vec<String> = self.guardrail.warning().into_iter().chain(citations).collect();
        (!warnings.is_empty()).then(|| warnings.join("\n\n"))
    }
}

/// `PromptLog.jev`: `skill` is the one that the turn was given, whoever chose it.
pub fn prompt_log(turn: Option<&Judgment>, skill: Option<&str>, review: Option<&Review>) -> Option<Value> {
    let mut log = Map::new();
    let mut guardrails = Map::new();
    if let Some(turn) = turn {
        let mut entry = json!({ "source": turn.source, "route": turn.route, "confidence": turn.confidence });
        if let Some(skill) = skill {
            entry["skill"] = skill.into();
        }
        if let Some(profile) = turn.profile {
            entry["profile"] = json!(profile);
        }
        entry["reason"] = turn.reason.as_str().into();
        log.insert("turn".into(), entry);
        guardrails.extend(turn.guardrail.as_ref().map(|guardrail| ("input".into(), json!(guardrail))));
    }
    guardrails.extend(review.map(|review| ("output".into(), json!(review.guardrail))));
    if !guardrails.is_empty() {
        log.insert("guardrails".into(), guardrails.into());
    }
    if let Some(review) = review.filter(|review| !review.citations.is_empty()) {
        log.insert("citations".into(), json!(review.citations));
    }
    (!log.is_empty()).then(|| log.into())
}

impl Jev {
    /// Checks a finished answer: the quotes in it, and whether it gave something away. `messages` are those that were sent. An
    /// error only comes with `failOpen: false`, and the answer stands also then.
    pub async fn review(&self, messages: &[ChatMessage], completion: &str, cancel: &CancellationToken) -> Result<Review> {
        let user_message = messages.iter().rfind(|message| message.role() == ChatRole::User).map(user_text).unwrap_or_default();
        let (citations, guardrail) =
            futures::future::try_join(self.check_citations(messages, completion, cancel), self.screen_answer(completion, &user_message, cancel)).await?;
        for citation in citations.iter().filter(|citation| citation.needs_review()) {
            LOG.warn(format!("citation {:?} {} {}", citation.verdict, citation.path.as_deref().unwrap_or_default(), citation.reason));
        }
        Ok(Review { guardrail, citations })
    }

    async fn check_citations(&self, messages: &[ChatMessage], completion: &str, cancel: &CancellationToken) -> Result<Vec<Citation>> {
        let runtime = self.runtime();
        let quotes = if runtime.enabled { quotes(completion) } else { Vec::new() };
        let sources = if quotes.is_empty() { Vec::new() } else { sources(messages) };
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let sections: Vec<Option<Cow<str>>> = quotes.iter().map(|quote| quote.section(&sources)).collect();
        let mut citations: Vec<Citation> = quotes
            .iter()
            .zip(&sections)
            .map(|(quote, section)| match section {
                Some(_) => Citation::skipped(),
                None => {
                    Citation { verdict: Verdict::Fabricated, path: Some(quote.path.into()), reason: "quote not found in the cited file".into(), sure: true }
                }
            })
            .collect();
        let found: Vec<(usize, Value)> =
            quotes.iter().zip(sections).enumerate().filter_map(|(index, (quote, section))| Some((index, quote.state(&section?)))).collect();
        if !found.is_empty() && runtime.key.is_some() {
            let (indexes, states): (Vec<usize>, Vec<Value>) = found.into_iter().unzip();
            for (index, relation) in indexes.into_iter().zip(self.relations(&runtime, states, cancel).await?) {
                if let Some((relation, confidence)) = relation {
                    citations[index] = Citation {
                        verdict: match relation.as_str() {
                            "supports" => Verdict::Verified,
                            "contradicts" => Verdict::Contradicted,
                            _ => Verdict::Unsupported,
                        },
                        path: Some(quotes[index].path.into()),
                        reason: format!("relation={relation} confidence={}", js::to_fixed(confidence, 2)),
                        sure: confidence >= SURE,
                    };
                }
            }
        }
        Ok(citations)
    }

    /// How each quoted section relates to its claim, with the confidence. A single one is the state itself.
    async fn relations(&self, runtime: &Runtime, mut states: Vec<Value>, cancel: &CancellationToken) -> Result<Vec<Option<(String, f64)>>> {
        let count = states.len();
        let single = count == 1;
        let key = |index: usize| if single { "relation".into() } else { format!("relation_{index}") };
        let asked = (0..count)
            .map(|index| (key(index), if single { question("relation") } else { question_about("relation_of_several", "{index}", &index.to_string()) }));
        let asked: Questions = asked.collect();
        let state = if single { states.swap_remove(0) } else { json!({ "citations": states }) };
        let answers = runtime.lenient("citation check", self.ask(runtime, Purpose::Unspecified, state, asked, None, cancel).await)?;
        let relation = |index| answers.as_ref()?.choice(&key(index)).map(|(relation, confidence)| (relation.to_string(), confidence));
        Ok((0..count).map(relation).collect())
    }
}
