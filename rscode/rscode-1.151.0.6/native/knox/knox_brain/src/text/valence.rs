// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The feeling and the weight of a text, by rules.

use crate::types::EmotionalValence;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

/// `detectEmotionalValence`: the first kind of word that is there.
pub fn feeling(text: &str) -> EmotionalValence {
    static MARKS: LazyLock<Vec<(Regex, EmotionalValence)>> = LazyLock::new(|| {
        [
            (r"\b(urgent|critical|asap|immediately|deadline|must fix|breaking|blocker|p0|p1)\b", EmotionalValence::Urgency),
            (r"\b(error|bug|crash|fail|broken|wrong|issue|problem|annoying|frustrat|stuck|doesn'?t work|can'?t)\b", EmotionalValence::Negative),
            (r"\b(wow|interesting|didn'?t know|unexpected|surprising|actually|turns out|discovered|never knew|whoa)\b", EmotionalValence::Surprise),
            (r"\b(works|solved|fixed|success|perfect|great|excellent|awesome|thank|nice|done|finally|working)\b", EmotionalValence::Positive),
            (r"\b(how does|why does|what if|wonder|curious|explore|understand|learn|explain)\b|\?", EmotionalValence::Curiosity),
        ]
        .map(|(words, valence)| (js::regex(words), valence))
        .into()
    });
    let text = text.to_lowercase();
    MARKS.iter().find(|(words, _)| words.is_match(&text)).map_or(EmotionalValence::Neutral, |(_, valence)| *valence)
}

/// `computeSalience`: how strongly a text is put, mixed with its importance; 0.1 to 1.
pub fn salience(text: &str, role: &str, importance: f64) -> f64 {
    static CAPS: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b[A-Z]{3,}\b"));
    static STRONG: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)\b(critical|urgent|must|never|always|important|remember)\b"));
    let mut salience = 0.4 + (text.matches('!').count() as f64 * 0.05).min(0.15);
    salience += (CAPS.find_iter(text).count() as f64 * 0.05).min(0.15);
    if STRONG.is_match(text) {
        salience += 0.15;
    }
    if text.contains("```") {
        salience += 0.1;
    }
    salience = salience * 0.6 + importance * 0.4;
    if role == "user" {
        salience += 0.05;
    }
    salience.clamp(0.1, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feelings() {
        for (text, valence) in [
            ("URGENT: fix the error", EmotionalValence::Urgency),
            ("It doesn't work", EmotionalValence::Negative),
            ("Turns out it was the cache", EmotionalValence::Surprise),
            ("Finally done", EmotionalValence::Positive),
            ("Which port?", EmotionalValence::Curiosity),
            ("The port is 8080", EmotionalValence::Neutral),
        ] {
            assert_eq!(feeling(text), valence, "{text}");
        }
    }

    #[test]
    fn same_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Case {
            text: String,
            role: String,
            importance: f64,
            valence: EmotionalValence,
            salience: f64,
        }
        #[derive(serde::Deserialize)]
        struct Cases {
            feelings: Vec<Case>,
        }
        for case in crate::testing::fixture::<Cases>("text/names.json").feelings {
            assert_eq!(feeling(&case.text), case.valence, "{}", case.text);
            assert_eq!(salience(&case.text, &case.role, case.importance), case.salience, "{}", case.text);
        }
    }
}
