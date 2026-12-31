// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a conversation works towards (stage P, REL-07). Only the user's words or the caller set the goal. What memory finds is a hint
//! for a second search and never becomes the goal.

use super::attention::Weight;
use crate::retrieval::fusion::{FusionHit, Memory};
use knox_util::js;
use regex::Regex;
use std::sync::LazyLock;

const GOAL_CHARS: usize = 500;
const INTENT_CHARS: usize = 200;
const HINT_CHARS: usize = 80;
const HINT_TITLES: usize = 8;
const HINT_WORDS: usize = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goal {
    goal: Option<String>,
    /// The title of what was found or learned last.
    knowledge: Option<String>,
    /// The start of the last message, and how strongly it was put.
    pub salience: Option<(String, f64)>,
}

fn first_line(text: &str) -> &str {
    let text = js::trim(text);
    text.split('\n').map(js::trim).find(|line| !line.is_empty()).unwrap_or(text)
}

/// The goal in a message, when it asks or orders something (`PrefrontalCortex.plan`).
pub fn intent_of(message: &str) -> Option<&str> {
    static ORDERS: LazyLock<Regex> =
        LazyLock::new(|| js::regex(r"(?i)^(please |can you |how |what |why |when |where |implement |fix |add |create |update |remove |build |refactor )"));
    let line = first_line(message);
    let line = match line.find('?') {
        Some(at) => &line[..=at],
        None if ORDERS.is_match(line) => line,
        None => return None,
    };
    Some(js::truncate(line, INTENT_CHARS))
}

/// The goal as a prompt gets it: the title of the plan, else the first line of the message (`formatMemoryGoal`).
pub fn of_turn(message: &str, plan_title: &str) -> Option<String> {
    let plan = js::trim(plan_title);
    let text = if plan.is_empty() { first_line(message) } else { plan };
    (!text.is_empty()).then(|| if js::len(text) > GOAL_CHARS { format!("{}...", js::truncate(text, GOAL_CHARS)) } else { text.into() })
}

impl Goal {
    pub fn get(&self) -> Option<&str> {
        self.goal.as_deref()
    }

    pub fn set(&mut self, goal: &str) {
        self.goal = Some(js::trim(goal)).filter(|goal| !goal.is_empty()).map(str::to_owned);
    }

    pub fn clear(&mut self) {
        self.goal = None;
    }

    /// Stage P of a turn. `given` is the goal that the caller names; else the message may have one.
    pub fn plan(&mut self, message: &str, given: &str, is_new_task: bool) {
        if is_new_task {
            self.clear();
        }
        match Some(js::trim(given)).filter(|given| !given.is_empty()).or_else(|| intent_of(message)) {
            Some(goal) => self.set(goal),
            None => {}
        }
    }

    /// The caller's goal, else that of the conversation (`resolveGoal`).
    pub fn or(&self, given: &str) -> String {
        let given = js::trim(given);
        if given.is_empty() { self.goal.clone().unwrap_or_default() } else { given.into() }
    }

    pub(super) fn note_weight(&mut self, message: &str, weight: &Weight) {
        let message = js::trim(message);
        if !message.is_empty() {
            self.salience = Some((js::truncate(message, HINT_CHARS).into(), weight.salience));
        }
    }

    /// `feedbackFromHippocampus`: a fact that was learned or found.
    pub fn note_knowledge(&mut self, title: &str) {
        if !title.is_empty() {
            self.knowledge = Some(title.into());
        }
    }

    /// The best of what was found (`replanFromHits`).
    pub(super) fn note_hits(&mut self, hits: &[FusionHit]) {
        match hits.first().map(|hit| &hit.memory) {
            Some(Memory::Semantic(fact)) => self.note_knowledge(&fact.title),
            Some(turn) => self.note_knowledge(js::truncate(js::trim(turn.content()), HINT_CHARS)),
            None => {}
        }
    }

    pub fn knowledge(&self) -> Option<&str> {
        self.knowledge.as_deref()
    }

    /// The words for a second search, when the summary tree led to more than one search can hold (MEM-68, `replanForCapacity`).
    pub(super) fn plan_second_search<'a>(&mut self, titles: impl Iterator<Item = &'a str>) -> Vec<String> {
        let titles: Vec<&str> = titles.map(|title| js::trim(js::truncate(title, HINT_CHARS))).filter(|title| !title.is_empty()).take(HINT_TITLES).collect();
        if !titles.is_empty() {
            self.knowledge = Some(titles.join(" "));
        }
        let words = self.knowledge.iter().flat_map(|hint| hint.split(js::is_space));
        words.filter(|word| js::len(word) >= 3).take(HINT_WORDS).map(str::to_owned).collect()
    }
}

#[cfg(test)]
mod tests;
