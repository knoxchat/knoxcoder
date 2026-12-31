// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much each message still matters, by its age, its role and its words, and removing those that matter least.

use super::tool_pairs::with_tool_pairs;
use anyhow::Result;
use knox_llm::Jev;
use knox_llm::jev::blend_relevance;
use knox_llm::messages::{content::render, tokens::count_message_tokens};
use knox_types::{CancellationToken, ChatMessage};
use knox_util::js;
use std::collections::HashSet;

/// Words that say nothing about the topic.
const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "is", "are", "was", "were", "be", "been", "being", "have", "has", "had", "do", "does", "did", "will", "would", "could", "should", "may",
    "might", "shall", "can", "need", "dare", "ought", "used", "to", "of", "in", "for", "on", "with", "at", "by", "from", "as", "into", "through", "during",
    "before", "after", "above", "below", "between", "out", "off", "over", "under", "again", "further", "then", "once", "here", "there", "when", "where", "why",
    "how", "all", "both", "each", "few", "more", "most", "other", "some", "such", "no", "nor", "not", "only", "own", "same", "so", "than", "too", "very",
    "just", "because", "but", "and", "or", "if", "while", "that", "this", "it", "i", "you", "he", "she", "we", "they", "me", "him", "her", "us", "them", "my",
    "your", "his", "its", "our", "their", "what", "which", "who", "whom", "please", "also", "like", "get", "make", "know",
];

fn keywords(text: &str) -> HashSet<String> {
    let lower = text.to_lowercase();
    let words = lower.split(|c: char| !(c.is_ascii_alphanumeric() || "_-./".contains(c)));
    words.filter(|word| word.len() > 2 && !STOP_WORDS.contains(word)).map(str::to_owned).collect()
}

/// The part of the smaller set that is in both.
fn overlap(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() { 0.0 } else { a.intersection(b).count() as f64 / a.len().min(b.len()) as f64 }
}

pub(super) struct Scored {
    pub relevance: f64,
    tokens: usize,
    /// Never removed: a system message, or one of the last messages.
    is_protected: bool,
}

pub(super) fn score(messages: &[ChatMessage], preserve_recent: usize) -> Vec<Scored> {
    let total = messages.len();
    let query = keywords(&last_user_text(messages));
    let call_ids: HashSet<&str> = messages
        .iter()
        .filter(|message| matches!(message, ChatMessage::Assistant(_)))
        .flat_map(ChatMessage::tool_calls)
        .filter_map(|call| call.id.as_deref())
        .collect();
    let score = |(index, message): (usize, &ChatMessage)| {
        let text = render(message);
        let is_last = index + 1 == total;
        let recency = index as f64 / (total - 1).max(1) as f64 * 0.4;
        let role = match message {
            ChatMessage::System { .. } => 0.25,
            ChatMessage::User { .. } => {
                if is_last {
                    0.25
                } else {
                    0.15
                }
            }
            ChatMessage::Assistant(message) => {
                if message.tool_calls.is_some() {
                    0.2
                } else {
                    0.1
                }
            }
            ChatMessage::Tool(result) => {
                if call_ids.contains(result.tool_call_id.as_str()) {
                    0.18
                } else {
                    0.08
                }
            }
            ChatMessage::Thinking(_) => 0.05,
        };
        let words = if query.is_empty() { 0.0 } else { overlap(&query, &keywords(&text)) * 0.25 };
        let code = if ["```", "function ", "class "].iter().any(|mark| text.contains(mark)) { 0.1 } else { 0.0 };
        Scored {
            relevance: (recency + role + words + code).min(1.0),
            tokens: count_message_tokens(message),
            is_protected: matches!(message, ChatMessage::System { .. }) || is_last || index + preserve_recent >= total,
        }
    };
    messages.iter().enumerate().map(score).collect()
}

fn last_user_text(messages: &[ChatMessage]) -> String {
    messages.iter().rfind(|message| matches!(message, ChatMessage::User { .. })).map(|message| render(message).into_owned()).unwrap_or_default()
}

/// Mixes Jev's opinion into the scores of the oldest messages that can go.
pub(super) async fn ask_jev(jev: &Jev, messages: &[ChatMessage], scores: &mut [Scored], cancel: &CancellationToken) -> Result<()> {
    let removable: Vec<usize> = (0..messages.len()).filter(|index| !scores[*index].is_protected).collect();
    let texts: Vec<(String, String)> =
        removable.iter().map(|index| (role_name(&messages[*index]).to_owned(), render(&messages[*index]).into_owned())).collect();
    let texts: Vec<(&str, &str)> = texts.iter().map(|(role, text)| (role.as_str(), text.as_str())).collect();
    let judged = jev.relevance(js::truncate(&last_user_text(messages), 2_000), &texts, cancel).await?;
    for (index, judged) in removable.into_iter().zip(judged) {
        if let Some(judged) = judged {
            scores[index].relevance = blend_relevance(scores[index].relevance, judged);
        }
    }
    Ok(())
}

pub(super) fn role_name(message: &ChatMessage) -> &'static str {
    match message {
        ChatMessage::User { .. } => "user",
        ChatMessage::Assistant(_) => "assistant",
        ChatMessage::Thinking(_) => "thinking",
        ChatMessage::System { .. } => "system",
        ChatMessage::Tool(_) => "tool",
    }
}

/// Removes messages, the least relevant first, until the rest has at most `budget` tokens. Returns how many tokens went. A tool
/// call goes with its results; when one of them is protected, all stay.
pub(super) fn prune(messages: &mut Vec<ChatMessage>, scores: &[Scored], budget: usize) -> usize {
    let mut tokens: usize = scores.iter().map(|score| score.tokens).sum();
    let mut removable: Vec<usize> = (0..scores.len()).filter(|index| !scores[*index].is_protected).collect();
    removable.sort_by(|a, b| scores[*a].relevance.total_cmp(&scores[*b].relevance));

    let mut removed = HashSet::new();
    let mut saved = 0;
    for index in removable {
        if tokens <= budget {
            break;
        }
        if removed.contains(&index) {
            continue;
        }
        let pair = with_tool_pairs(messages, index);
        if pair.iter().any(|index| scores[*index].is_protected) {
            continue;
        }
        for index in pair {
            if removed.insert(index) {
                tokens -= scores[index].tokens;
                saved += scores[index].tokens;
            }
        }
    }
    let mut index = 0;
    messages.retain(|_| {
        index += 1;
        !removed.contains(&(index - 1))
    });
    saved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assistant_with_call;
    use knox_llm::oauth::session::SessionKeys;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    /// Jev that gives `answers` to one request, and that request.
    fn jev(answers: Value, settings: Value) -> (Jev, thread::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let jev = Jev::with_origin(SessionKeys::default(), Some(format!("http://{}", listener.local_addr().unwrap())));
        jev.configure(Some(&serde_json::from_value(settings).unwrap()), &[]);
        let server = thread::spawn(move || {
            let mut request = BufReader::new(listener.accept().unwrap().0);
            let mut length = 0;
            loop {
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            request.read_exact(&mut body).unwrap();
            let answer = json!({ "model": "m", "answers": answers }).to_string();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", answer.len());
            request.get_mut().write_all(format!("{head}{answer}").as_bytes()).unwrap();
            serde_json::from_slice(&body).unwrap()
        });
        (jev, server)
    }

    #[tokio::test]
    async fn mixes_in_what_jev_says() {
        let mut messages = vec![ChatMessage::system("rules")];
        messages.extend((0..10).map(|i| ChatMessage::assistant(format!("answer {i}"))));
        messages.push(ChatMessage::user("q".repeat(3_000)));
        let before: Vec<f64> = score(&messages, 1).into_iter().map(|score| score.relevance).collect();

        let answer = |score: f64, confidence: f64| json!({ "type": "score", "score": score, "confidence": confidence });
        let answers = json!({ "relevance_0": answer(2.0, 0.9), "relevance_1": answer(0.0, 0.9), "relevance_2": answer(2.0, 0.01) });
        let (jev, server) = jev(answers, json!({ "enabled": true, "apiKey": "k" }));
        let mut scores = score(&messages, 1);
        ask_jev(&jev, &messages, &mut scores, &CancellationToken::new()).await.unwrap();

        // The system message is protected, so the first question is about the message after it.
        let after: Vec<f64> = scores.into_iter().map(|score| score.relevance).collect();
        let mut expected = before.clone();
        (expected[1], expected[2]) = (before[1] * 0.5 + 0.5, before[2] * 0.5);
        assert_eq!(after, expected);

        let sent = server.join().unwrap().to_string();
        assert!(sent.contains("answer 0") && sent.contains("answer 7") && !sent.contains("answer 8"), "{sent}");
        assert!(sent.contains(&"q".repeat(2_000)) && !sent.contains(&"q".repeat(2_001)));
    }

    #[tokio::test]
    async fn is_the_same_without_jev() {
        let messages = [ChatMessage::user("a"), ChatMessage::assistant("b"), ChatMessage::user("c")];
        let mut scores = score(&messages, 1);
        ask_jev(&Jev::new(SessionKeys::default()), &messages, &mut scores, &CancellationToken::new()).await.unwrap();
        let relevance = |scores: Vec<Scored>| scores.into_iter().map(|score| score.relevance).collect::<Vec<_>>();
        assert_eq!(relevance(scores), relevance(score(&messages, 1)));
    }

    #[test]
    fn keeps_a_call_whose_result_is_protected() {
        let pad = "payload ".repeat(80);
        let mut messages = vec![
            ChatMessage::user(format!("start {pad}")),
            assistant_with_call("calling", "t1", "read_file", "{}"),
            ChatMessage::tool("t1", format!("result {pad}")),
            ChatMessage::user("continue"),
        ];
        let expected = messages[1..].to_vec();
        let scores = score(&messages, 2);
        assert!(prune(&mut messages, &scores, 80) > 0);
        assert_eq!(messages, expected);
    }
}
