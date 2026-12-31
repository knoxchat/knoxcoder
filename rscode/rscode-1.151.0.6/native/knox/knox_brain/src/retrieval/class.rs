// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What kind of question is asked (NEW-11), read by rule. One set of channel weights serves two kinds badly.
//!
//! A question that names a symbol, a path or an error is answered by the memory with that very string, and what is two hops
//! away is noise. A question in plain words ("how do we handle retries?") has no such string, and the graph and the tree
//! are what finds its answer. The class scales the weights in force by a fixed factor.

pub use crate::channel_cost::QueryClass;
use crate::channel_refit::PerChannel;
use crate::text::ident;
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

pub fn classify(query: &str) -> QueryClass {
    static EXACT: LazyLock<[Regex; 4]> = LazyLock::new(|| {
        [
            // A path or a file name.
            r#"(?:^|[\s"'`(])[./~]?(?:[\w-]+/)+[\w.-]+|\b[\w-]+\.(?:ts|tsx|js|jsx|py|rs|go|java|rb|php|c|cc|cpp|h|cs|kt|swift|json|ya?ml|toml|md|sql|sh)\b"#,
            // Quoted text.
            r#"`[^`\n]{2,}`|"[^"\n]{3,}""#,
            // An error code or type.
            r"\b(?:E[A-Z]{3,}|[A-Z]{2,}\d{3,}|TS\d{3,}|0x[0-9a-fA-F]{2,})\b|\b\w+(?:Error|Exception)\b",
            // snake_case.
            r"\b[A-Za-z][A-Za-z0-9]*_[A-Za-z0-9_]+\b",
        ]
        .map(js::regex)
    });
    static ASKS: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(r"(?i)^\s*(?:how|why|what|when|where|which|who|should|can|could|do|does|is|are|explain|describe)\b|[?？]\s*$|为什么|怎么|如何|是否")
    });
    static HAN: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[\x{4e00}-\x{9fff}]{6,}"));

    let text = js::trim(query);
    if text.is_empty() {
        return QueryClass::General;
    }
    if !ident::compounds(text).is_empty() || EXACT.iter().any(|pattern| pattern.is_match(text)) {
        return QueryClass::Exact;
    }
    let words = text.split(js::is_space).filter(|word| !word.is_empty()).count();
    if ASKS.is_match(text) && (words >= 4 || HAN.is_match(text)) { QueryClass::Conceptual } else { QueryClass::General }
}

/// `weightsForClass`. Weights that the caller gives itself are not scaled.
pub fn scale(weights: PerChannel<f64>, class: QueryClass) -> PerChannel<f64> {
    let (ripgrep, graph, tree) = match class {
        QueryClass::Exact => (1.5, 0.6, 0.6),
        QueryClass::Conceptual => (0.8, 1.4, 1.4),
        QueryClass::General => (1.0, 1.0, 1.0),
    };
    PerChannel { lexical: weights.lexical, ripgrep: weights.ripgrep * ripgrep, graph: weights.graph * graph, tree: weights.tree * tree }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_refit::{Channel, DEFAULT_WEIGHTS};

    #[test]
    fn a_question_has_a_class() {
        for (class, questions) in [
            (
                QueryClass::Exact,
                &[
                    "where is fetchWithRetry called",
                    "what does parse_config return",
                    "open src/core/llm/index.ts",
                    "why does `npm ci` fail",
                    "the log says \"connection reset by peer\"",
                    "TS2304 in the build",
                    "fix the TimeoutError",
                    "config.yaml keys",
                ][..],
            ),
            (QueryClass::Conceptual, &["How do we handle retries in the importer?", "why is the cache so slow", "我们为什么要用这个缓存策略"]),
            (QueryClass::General, &["rate limiter", "why?", "deploy steps staging", ""]),
        ] {
            for question in questions {
                assert_eq!(classify(question), class, "{question}");
            }
        }
    }

    #[test]
    fn a_class_moves_a_weight_by_at_most_half() {
        assert_eq!(scale(DEFAULT_WEIGHTS, QueryClass::General), DEFAULT_WEIGHTS);
        let (exact, conceptual) = (scale(DEFAULT_WEIGHTS, QueryClass::Exact), scale(DEFAULT_WEIGHTS, QueryClass::Conceptual));
        assert!(exact.ripgrep > DEFAULT_WEIGHTS.ripgrep && exact.graph < DEFAULT_WEIGHTS.graph);
        assert!(conceptual.ripgrep < DEFAULT_WEIGHTS.ripgrep && conceptual.graph > DEFAULT_WEIGHTS.graph);
        for channel in Channel::ALL {
            for scaled in [exact, conceptual] {
                assert!((0.5..=1.5).contains(&(scaled.get(*channel) / DEFAULT_WEIGHTS.get(*channel))));
            }
        }
    }
}
