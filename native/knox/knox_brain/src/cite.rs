// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `[mem:type:id]`: how an answer says which memory it used, and whether the answer bears that out (NEW-19).
//!
//! A cited memory in a turn that worked is credited as helpful, and a model can put `[mem:semantic:12]` behind a sentence
//! that memory 12 has nothing to do with. So a citation counts only when the answer shares words with the memory. That
//! tells a use from none, not a right use from a wrong one.

use crate::text::words::content_words;
use crate::types::CiteKind;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::fmt;
use std::sync::LazyLock;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)\[mem:(semantic|episodic|recipe):([^\s\]]+)\]"));

/// Words an answer shares with a memory it used; one is enough for a memory of fewer than [`SHORT_MEMORY_WORDS`].
const MIN_SHARED: usize = 2;
const SHORT_MEMORY_WORDS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cite {
    pub kind: CiteKind,
    /// A row id, or the name of a recipe.
    pub id: String,
}

impl fmt::Display for Cite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[mem:{}:{}]", self.kind, self.id)
    }
}

/// The token of a memory that is there (`memoryCiteToken`).
pub fn token(kind: CiteKind, id: i64) -> String {
    format!("[mem:{kind}:{id}]")
}

impl Cite {
    pub fn new(kind: CiteKind, id: &str) -> Option<Self> {
        let id = js::trim(id);
        let valid = match kind {
            CiteKind::Semantic | CiteKind::Episodic => id.bytes().all(|b| b.is_ascii_digit()) && id.bytes().any(|b| b != b'0'),
            CiteKind::Recipe => !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)),
        };
        (valid && id.len() <= 128).then(|| Self { kind, id: id.into() })
    }
}

/// The citations of a text, each once.
pub fn parse(text: &str) -> Vec<Cite> {
    let mut seen = HashSet::new();
    let cites = TOKEN.captures_iter(text).filter_map(|found| Cite::new(CiteKind::parse(&found[1].to_lowercase())?, &found[2]));
    cites.filter(|cite| seen.insert(cite.clone())).collect()
}

/// `citeIsSupported`: the answer, without its citations, uses words of the memory.
pub fn is_supported(answer: &str, title: &str, content: &str) -> bool {
    let memory = content_words(&format!("{title} {content}"));
    let said: HashSet<String> = content_words(&TOKEN.replace_all(answer, " ")).into_iter().collect();
    let shared = memory.iter().filter(|word| said.contains(*word)).count();
    !memory.is_empty() && shared >= if memory.len() < SHORT_MEMORY_WORDS { 1 } else { MIN_SHARED }
}

/// Splits citations into those the answer bears out and those it does not. `load` gives title and content, or `None` when
/// the memory is gone or unreadable: it cannot be checked, and stands. So does a recipe, which is used by running it.
pub fn verify(answer: &str, cites: Vec<Cite>, load: impl Fn(&Cite) -> Option<(String, String)>) -> (Vec<Cite>, Vec<Cite>) {
    cites.into_iter().partition(|cite| {
        cite.kind == CiteKind::Recipe
            || load(cite)
                .filter(|(title, content)| !(title.is_empty() && content.is_empty()))
                .is_none_or(|(title, content)| is_supported(answer, &title, &content))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let cites = parse("A [mem:semantic:3], [MEM:Semantic:3] and [mem:recipe:fix-ci.v2] [mem:episodic:0] [mem:semantic:x] [mem:recipe:a/b]");
        assert_eq!(cites.iter().map(ToString::to_string).collect::<Vec<_>>(), ["[mem:semantic:3]", "[mem:recipe:fix-ci.v2]"]);
        assert!(parse("none").is_empty());
        assert_eq!(Cite::new(CiteKind::Recipe, &"a".repeat(129)), None);
        assert_eq!(Cite::new(CiteKind::Semantic, ""), None);
    }

    #[test]
    fn an_answer_that_uses_the_words_bears_a_citation_out() {
        let title = "Rate limiter";
        let content = "The rate limiter uses a token bucket with a burst of forty requests.";
        assert!(is_supported("The limiter is a token bucket [mem:semantic:3], so bursts are fine.", title, content));
        assert!(!is_supported("I renamed the variable as you asked [mem:semantic:3].", title, content));
        assert!(!is_supported("[mem:semantic:3]", title, content));
        assert!(is_supported("We use pnpm here [mem:semantic:4].", "", "Use pnpm."));
        assert!(!is_supported("Done [mem:semantic:4].", "", "Use pnpm."));
    }

    #[test]
    fn what_cannot_be_checked_stands() {
        let cites = parse("[mem:semantic:1] [mem:semantic:2] [mem:semantic:3] [mem:recipe:r]");
        let (verified, unsupported) = verify("A token bucket.", cites, |cite| match cite.id.as_str() {
            "1" => Some(("Limiter".into(), "It is a token bucket with bursts.".into())),
            "2" => Some(("Exports".into(), "Written as parquet files by day.".into())),
            _ => None,
        });
        assert_eq!(verified.iter().map(|cite| cite.id.as_str()).collect::<Vec<_>>(), ["1", "3", "r"]);
        assert_eq!(unsupported[0].id, "2");
    }
}
