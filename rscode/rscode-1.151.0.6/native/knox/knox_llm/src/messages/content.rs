// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reading and replacing the text of messages (`core/util/messageContent.ts`).

use knox_types::{ChatMessage, MessageContent, MessagePart};
use knox_util::js;
use regex::Regex;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::LazyLock;

/// The text of a content, with its text parts on lines of their own and images left out (`stripImages`).
pub fn text_of(content: &MessageContent) -> Cow<'_, str> {
    match content {
        MessageContent::Text(text) => Cow::Borrowed(text),
        MessageContent::Parts(parts) => Cow::Owned(join_text(parts, "\n")),
    }
}

pub(crate) fn join_text(parts: &[MessagePart], separator: &str) -> String {
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            MessagePart::ImageUrl { .. } => None,
        })
        .collect();
    texts.join(separator)
}

/// `renderChatMessage`.
pub fn render(message: &ChatMessage) -> Cow<'_, str> {
    match message {
        ChatMessage::User { content } => text_of(content),
        ChatMessage::Assistant(message) => text_of(&message.content),
        ChatMessage::Thinking(message) => text_of(&message.content),
        ChatMessage::System { content } => Cow::Borrowed(content),
        ChatMessage::Tool(message) => Cow::Borrowed(&message.content),
    }
}

/// The content of a message that can have parts.
pub(crate) fn content_mut(message: &mut ChatMessage) -> Option<&mut MessageContent> {
    match message {
        ChatMessage::User { content } => Some(content),
        ChatMessage::Assistant(message) => Some(&mut message.content),
        ChatMessage::Thinking(message) => Some(&mut message.content),
        ChatMessage::System { .. } | ChatMessage::Tool(_) => None,
    }
}

pub(crate) fn parts(message: &ChatMessage) -> Option<&[MessagePart]> {
    let content = match message {
        ChatMessage::User { content } => content,
        ChatMessage::Assistant(message) => &message.content,
        ChatMessage::Thinking(message) => &message.content,
        ChatMessage::System { .. } | ChatMessage::Tool(_) => return None,
    };
    match content {
        MessageContent::Parts(parts) => Some(parts),
        MessageContent::Text(_) => None,
    }
}

pub(crate) fn set_text(message: &mut ChatMessage, text: String) {
    match message {
        ChatMessage::User { content } => *content = text.into(),
        ChatMessage::Assistant(message) => message.content = text.into(),
        ChatMessage::Thinking(message) => message.content = text.into(),
        ChatMessage::System { content } => *content = text,
        ChatMessage::Tool(message) => message.content = text,
    }
}

/// An image URL (`data:` or http) as the `source` of an Anthropic image block. The media type comes from the data URI,
/// because Anthropic rejects a PNG labelled as JPEG; an unknown or missing type is sent as JPEG.
pub fn anthropic_image_source(url: &str) -> Value {
    static HTTP: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^https?:\/\/"));
    static DATA: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^data:([^;,]*)((?:;[^;,]*)*),"));
    if HTTP.is_match(url) {
        return json!({"type": "url", "url": url});
    }
    let declared = DATA.captures(url).map(|found| found[1].to_lowercase());
    let media_type = match declared.as_deref() {
        Some(kind @ ("image/png" | "image/gif" | "image/webp")) => kind,
        _ => "image/jpeg",
    };
    let data = url.split_once(',').map_or(url, |(_, data)| data);
    json!({"type": "base64", "media_type": media_type, "data": data})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_sources_keep_their_type() {
        for (url, source) in [
            ("data:image/png;base64,AAA", json!({"type": "base64", "media_type": "image/png", "data": "AAA"})),
            ("DATA:IMAGE/WEBP;charset=x;base64,AAA", json!({"type": "base64", "media_type": "image/webp", "data": "AAA"})),
            ("data:image/jpg;base64,AAA", json!({"type": "base64", "media_type": "image/jpeg", "data": "AAA"})),
            ("data:image/tiff;base64,AAA", json!({"type": "base64", "media_type": "image/jpeg", "data": "AAA"})),
            ("AAA", json!({"type": "base64", "media_type": "image/jpeg", "data": "AAA"})),
            ("HTTPS://x.test/a.png", json!({"type": "url", "url": "HTTPS://x.test/a.png"})),
        ] {
            assert_eq!(anthropic_image_source(url), source, "{url}");
        }
    }

    #[test]
    fn text_of_parts() {
        let image = MessagePart::ImageUrl { image_url: knox_types::ImageUrl { url: "x".into() } };
        let content = MessageContent::Parts(vec![MessagePart::Text { text: "a".into() }, image, MessagePart::Text { text: "b".into() }]);
        assert_eq!(text_of(&content), "a\nb");
        assert_eq!(render(&ChatMessage::tool("id", "out")), "out");
    }
}
