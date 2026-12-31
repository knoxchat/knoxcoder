// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Small changes to texts of people and models, and the title of a chat (`core/util/index.ts`, `core/util/chatDescriber.ts`).

use anyhow::Result;
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, Llm, MessageContent, MessagePart};
use knox_util::js;
use std::borrow::Cow;

/// What a model means that answers with quotes or escapes around its text (`removeQuotesAndEscapes`).
pub fn unquote(text: &str) -> String {
    let mut text = js::trim(text).replace(['“', '”'], "\"").replace(['‘', '’'], "'");
    for (escape, meaning) in [("\\\"", "\""), ("\\'", "'"), ("\\n", "\n"), ("\\t", "\t"), ("\\\\", "\\")] {
        text = text.replace(escape, meaning);
    }
    let mut inner = text.as_str();
    for quotes in [&['"', '\''][..], &['`']] {
        while let Some(quote) = inner.chars().next().filter(|first| quotes.contains(first) && inner.ends_with(*first)) {
            // One quote alone is a pair, too.
            inner = inner.strip_prefix(quote).map(|rest| rest.strip_suffix(quote).unwrap_or(rest)).unwrap_or_default();
        }
    }
    inner.to_string()
}

/// `text` without its fenced code (`removeCodeBlocksAndTrim`).
pub fn without_code(text: &str) -> String {
    js::trim(&re!(r"```[\s\S]*?```").replace_all(text, "")).to_string()
}

/// The word after the fence for code of a file (`getMarkdownLanguageTagForFile`).
pub fn fence_language(path: &str) -> Cow<'_, str> {
    let extension = path.rsplit('.').next().unwrap_or_default();
    // Without the lines of `main.java (11-23)`.
    let extension = re!(r"^(\S+)\s*(\(.*\))?$").captures(extension).and_then(|found| found.get(1)).map_or(extension, |found| found.as_str());
    let language = match extension {
        "py" => "python",
        "js" => "javascript",
        "ts" => "typescript",
        // The editor shows a class file decompiled.
        "class" => "java",
        "rb" => "ruby",
        "rs" => "rust",
        "cs" => "csharp",
        "kt" => "kotlin",
        "md" => "markdown",
        "sh" => "shell",
        "tex" => "latex",
        "ps1" => "powershell",
        extension => extension,
    };
    language.into()
}

/// The words of a name in lower case: `getHTTPUser_id` has `get`, `httpuser` and `id` (`splitCamelCaseAndNonAlphaNumeric`).
pub fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut after_small = false;
    for letter in name.chars() {
        if (after_small && letter.is_ascii_uppercase()) || !letter.is_ascii_alphanumeric() {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| letter.is_ascii_alphanumeric()) {
            word.push(letter.to_ascii_lowercase());
        }
        after_small = letter.is_ascii_lowercase() || letter.is_ascii_digit();
    }
    words.retain(|word| !word.is_empty());
    words
}

const TITLE_PROMPT: &str = "Given the following... please reply with a title for the chat that is 3-4 words in length, all words used should be directly related to the content of the chat, avoid using verbs unless they are directly related to the content of the chat, no additional text or explanation, you don't need ending punctuation.\n\n";
const TITLE_MAX_TOKENS: u64 = 12;

/// A title for the chat that begins with `text`; `None` when that is only code.
pub async fn chat_title(model: &dyn Llm, text: &str, cancel: CancellationToken) -> Result<Option<String>> {
    let text = without_code(text);
    if text.is_empty() {
        return Ok(None);
    }
    let options = CompletionOptions { max_tokens: Some(TITLE_MAX_TOKENS), ..CompletionOptions::default() };
    let answer = match model.chat(vec![ChatMessage::user(format!("{TITLE_PROMPT}{text}"))], cancel, options).await? {
        ChatMessage::Assistant(message) => message.content,
        ChatMessage::Thinking(message) => message.content,
        ChatMessage::User { content } => content,
        ChatMessage::System { content } => content.into(),
        ChatMessage::Tool(message) => message.content.into(),
    };
    let answer = match answer {
        MessageContent::Text(text) => text,
        MessageContent::Parts(parts) => parts.into_iter().filter_map(|part| if let MessagePart::Text { text } = part { Some(text) } else { None }).collect(),
    };
    Ok(Some(unquote(&answer)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_escapes_are_removed() {
        for (text, expected) in [
            (" “Fix the parser” ", "Fix the parser"),
            (r#"\"a\nb\""#, "a\nb"),
            ("'\"x\"'", "x"),
            ("```a```", "a"),
            ("\"`a`\"", "a"),
            ("`\"a\"`", "\"a\""),
            ("\"", ""),
            ("\"a'", "\"a'"),
            ("‘a’ b", "'a' b"),
        ] {
            assert_eq!(unquote(text), expected, "{text}");
        }
    }

    #[test]
    fn code_is_left_out() {
        assert_eq!(without_code(" a ```rs\nx\n``` b ```y``` ```open"), "a  b  ```open");
        assert_eq!(without_code("```x```\n"), "");
    }

    #[test]
    fn files_have_a_fence_language() {
        let of = ["a/main.rs", "Main.java (11-23)", "x.class", "Makefile", "a.tsx", "", "x."].map(fence_language);
        assert_eq!(of, ["rust", "java", "java", "Makefile", "tsx", "", ""]);
    }

    #[test]
    fn names_have_words() {
        assert_eq!(words("getHTTPUser_id2X"), ["get", "httpuser", "id2", "x"]);
        assert_eq!(words("--é-aB"), ["a", "b"]);
    }
}
