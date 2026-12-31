// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Answers of a decision model: a yes as a number from 0 to 1 ("noul"), a choice or a score.

use super::error;
use crate::http::LlmErrorKind;
use anyhow::Result;
use indexmap::IndexMap;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Answer {
    Noul(f64),
    Choice { choice: String, confidence: f64, probabilities: Option<IndexMap<String, f64>> },
    Score { score: f64, confidence: f64 },
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Answers(pub IndexMap<String, Answer>);

impl Answers {
    pub fn parse(body: &str) -> Result<Self> {
        let invalid = |message| error(LlmErrorKind::Response, message);
        let body: Value = serde_json::from_str(body).map_err(|_| invalid("Jev response is not valid JSON"))?;
        let body = body.as_object().ok_or_else(|| invalid("Jev response is not a JSON object"))?;
        let answers = body.get("answers").and_then(Value::as_object).ok_or_else(|| invalid("Jev response is missing answers"))?;
        answers.iter().map(|(key, value)| Ok((key.clone(), Answer::parse(key, value)?))).collect::<Result<_>>().map(Self)
    }

    /// How much the answer is a yes.
    pub fn noul(&self, key: &str) -> Option<f64> {
        if let Some(Answer::Noul(value)) = self.0.get(key) { Some(*value) } else { None }
    }

    /// The chosen option and the confidence in it.
    pub fn choice(&self, key: &str) -> Option<(&str, f64)> {
        if let Some(Answer::Choice { choice, confidence, .. }) = self.0.get(key) { Some((choice, *confidence)) } else { None }
    }

    /// The score and the confidence in it.
    pub fn score(&self, key: &str) -> Option<(f64, f64)> {
        if let Some(Answer::Score { score, confidence }) = self.0.get(key) { Some((*score, *confidence)) } else { None }
    }
}

impl Answer {
    fn parse(key: &str, value: &Value) -> Result<Self> {
        let invalid = |what: &str| error(LlmErrorKind::Response, format!("Jev answer \"{key}\" {what}"));
        let kind = value.get("type").and_then(Value::as_str).ok_or_else(|| invalid("is missing a type"))?;
        let number = |name: &str| value.get(name).and_then(Value::as_f64);
        let probabilities = || {
            let given: &Map<String, Value> = value.get("probabilities")?.as_object()?;
            Some(given.iter().filter_map(|(name, value)| Some((name.clone(), value.as_f64()?))).collect::<IndexMap<_, _>>())
        };
        let confidence = |probabilities: Option<&IndexMap<String, f64>>| {
            number("confidence").map_or_else(|| probabilities.map_or(0.0, confidence_from), |confidence| confidence.clamp(0.0, 1.0))
        };
        match kind {
            "noul" => Ok(Self::Noul(number("noul").ok_or_else(|| invalid("is missing noul"))?.clamp(0.0, 1.0))),
            "choice" => {
                let choice = value.get("choice").and_then(Value::as_str).filter(|choice| !choice.is_empty());
                let probabilities = probabilities();
                Ok(Self::Choice {
                    choice: choice.ok_or_else(|| invalid("is missing choice"))?.to_string(),
                    confidence: confidence(probabilities.as_ref()),
                    probabilities,
                })
            }
            "score" => Ok(Self::Score { score: number("score").ok_or_else(|| invalid("is missing score"))?, confidence: confidence(probabilities().as_ref()) }),
            other => Err(invalid(&format!("has unknown type {other}"))),
        }
    }
}

/// For an answer without `confidence`: high when one option has nearly all of the probability, low when they share it.
fn confidence_from(probabilities: &IndexMap<String, f64>) -> f64 {
    let sum: f64 = probabilities.values().map(|value| value.max(0.0)).sum();
    match probabilities.len() {
        0 => 0.0,
        1 => 1.0,
        _ if sum <= 0.0 => 0.0,
        n => {
            let shares = probabilities.values().map(|value| value.max(0.0) / sum).filter(|share| *share > 0.0);
            let entropy: f64 = shares.map(|share| -share * share.log2()).sum();
            (1.0 - entropy / (n as f64).log2()).clamp(0.0, 1.0)
        }
    }
}
