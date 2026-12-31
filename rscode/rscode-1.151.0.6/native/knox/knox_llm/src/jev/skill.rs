// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which skill a turn needs (`core/jev/skillSuggest.ts`). The first request, together with the route, ranks all skills by their
//! descriptions. A second one reads the best three and can reject them all; when it fails, the first ranking counts.

use super::answer::{Answer, Answers};
use super::config::Runtime;
use super::questions::{Questions, choice_among, question_about, questions};
use super::{Jev, LOG, Purpose, one_line};
use anyhow::Result;
use knox_types::CancellationToken;
use knox_util::js;
use serde_json::{Map, Value, json};
use std::time::Duration;

const MOST_SKILLS: usize = 200;
const SHORTLIST: usize = 3;
/// Below this mean of the three questions about the request, no skill is suggested.
const GATE: f64 = 0.3;
/// How well the best of the shortlist must fit.
const FITS: f64 = 0.3;
const SHORTEST_RERANK: Duration = Duration::from_millis(400);
const GATE_QUESTIONS: [&str; 3] = ["acts_on_user_system", "would_follow_documented_procedure", "prose_suffices"];
/// The option for "no skill". A skill of this name cannot be suggested.
const NONE: &str = "none";

#[derive(Clone, Copy, Debug)]
pub struct Skill<'a> {
    pub name: &'a str,
    pub description: &'a str,
    /// The text of its `SKILL.md`.
    pub content: &'a str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SkillAdvice {
    /// Jev was not asked, or there are no skills.
    #[default]
    None,
    /// None of the skills is for this turn, which the model should be told.
    NoneFits,
    Use(String),
}

pub(super) fn skill_questions(skills: &[Skill]) -> Questions {
    let mut options = Map::new();
    for skill in skills.iter().take(MOST_SKILLS) {
        let name = js::trim(skill.name);
        if !name.is_empty() && name != NONE {
            let description = if skill.description.is_empty() { name } else { skill.description };
            options.insert(name.into(), js::truncate(description, 240).into());
        }
    }
    if options.is_empty() {
        return Questions::new();
    }
    let mut asked = questions(&GATE_QUESTIONS);
    asked.insert("skill".into(), choice_among("skill", options));
    asked
}

/// The skills worth reading, best first.
fn shortlist<'a>(answers: &Answers, skills: &'a [Skill<'a>]) -> Vec<Skill<'a>> {
    let gates: Vec<f64> =
        GATE_QUESTIONS.iter().filter_map(|key| answers.noul(key).map(|value| if *key == "prose_suffices" { 1.0 - value } else { value })).collect();
    if gates.is_empty() || gates.iter().sum::<f64>() / (gates.len() as f64) < GATE {
        return Vec::new();
    }
    let Some(Answer::Choice { choice, probabilities, .. }) = answers.0.get("skill") else { return Vec::new() };
    let named = |name: &str| skills.iter().rfind(|skill| name != NONE && skill.name == name).copied();
    let mut ranked: Vec<(Skill, f64)> = probabilities.iter().flatten().filter_map(|(name, share)| Some((named(name)?, *share))).collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    if ranked.is_empty() {
        return named(js::trim(choice)).into_iter().collect();
    }
    ranked.into_iter().take(SHORTLIST).map(|(skill, _)| skill).collect()
}

fn rerank_questions(shortlist: &[Skill]) -> Questions {
    let options = shortlist.iter().map(|skill| {
        let text = one_line(skill.content);
        let text = [text.as_str(), skill.description, skill.name].into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        (skill.name.to_string(), format!("{} — {}", skill.description, js::truncate(text, 700)).into())
    });
    let mut asked = Questions::from_iter([("which".to_string(), choice_among("which", options.collect()))]);
    for skill in shortlist {
        let mut fits = question_about("fits", "{name}", skill.name);
        fits["criteria"]["true"] = Value::from(format!("{}: {}", skill.name, js::truncate(skill.description, 240)));
        asked.insert(format!("fits::{}", skill.name), fits);
    }
    asked
}

/// `pickRerankWinner`, or `Err(())` when the answers say nothing about the shortlist.
fn winner<'a>(answers: &Answers, shortlist: &[Skill<'a>]) -> Result<Option<Skill<'a>>, ()> {
    let fits: Vec<Option<f64>> = shortlist.iter().map(|skill| answers.noul(&format!("fits::{}", skill.name))).collect();
    let which = answers.choice("which").map(|(name, _)| js::trim(name));
    if which.is_none() && fits.iter().all(Option::is_none) {
        return Err(());
    }
    // The first of equals, which was ranked higher.
    let best = shortlist.iter().zip(fits).map(|(skill, fits)| (skill, fits.unwrap_or(0.0))).reduce(|best, next| if next.1 > best.1 { next } else { best });
    let Some((best, _)) = best.filter(|(_, fits)| *fits >= FITS) else { return Ok(None) };
    Ok(Some(*shortlist.iter().find(|skill| Some(skill.name) == which).unwrap_or(best)))
}

impl Jev {
    /// `answers` are those of the turn, and `left` is what they left of its time.
    pub(super) async fn suggest_skill(
        &self,
        runtime: &Runtime,
        answers: &Answers,
        skills: &[Skill<'_>],
        user_message: &str,
        recent_context: &Value,
        left: Duration,
        cancel: &CancellationToken,
    ) -> Result<SkillAdvice> {
        if skills.is_empty() {
            return Ok(SkillAdvice::None);
        }
        let shortlist = shortlist(answers, skills);
        let Some(first) = shortlist.first() else { return Ok(SkillAdvice::NoneFits) };
        let first = || SkillAdvice::Use(first.name.into());
        if left < SHORTEST_RERANK {
            LOG.info("skill rerank skipped; first-pass timeout remaining too small");
            return Ok(first());
        }
        let state = json!({ "user_message": js::truncate(user_message, 8_000), "recent_context": recent_context });
        let answers = self.ask(runtime, Purpose::Unspecified, &state, rerank_questions(&shortlist), Some(left), cancel).await;
        let Some(answers) = runtime.lenient("skill rerank", answers)? else { return Ok(first()) };
        Ok(match winner(&answers, &shortlist) {
            Err(()) => first(),
            Ok(None) => SkillAdvice::NoneFits,
            Ok(Some(skill)) => SkillAdvice::Use(skill.name.into()),
        })
    }
}
