// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What kind of turn the user's message starts (`core/jev/turn.ts`, and what `core/llm/streamChat.ts` did with it).

use super::answer::Answers;
use super::config::{Runtime, is_gemini};
use super::guardrail::{Guardrail, INPUT_QUESTIONS, Side};
use super::profile::{self, judged_profile, leaves_a_doubt, own_profile};
use super::questions::{question, questions};
use super::skill::{Skill, SkillAdvice, skill_questions};
use super::{Jev, LOG, Purpose, clip, error, one_line};
use crate::http::LlmErrorKind;
use crate::messages::content::{join_text, parts, render};
use anyhow::Result;
use knox_config::agent_profile::WorkspaceHints;
use knox_types::{AgentProfile, CancellationToken, ChatMessage, ChatRole, CompletionOptions, MessagePart};
use knox_util::js;
use knox_util::redact::contains_secret;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::time::Instant;

const ROUTE_CONFIDENCE: f64 = 0.55;
/// A turn that likely changes something is worked on, whatever the route says.
const NEEDS_MUTATION: f64 = 0.6;
/// From this score on (0 to 2) a turn is hard work.
pub(super) const DIFFICULT: f64 = 1.5;
const RECENT_TURNS: usize = 4;
const RECENT_CHARS: usize = 600;

/// Tells the model to ask first, when the route is [`Route::Clarify`].
pub const CLARIFY_HINT: &str = "<clarify_first>\nThe user request is ambiguous. Ask a short clarifying question before editing, running commands, or loading a large skill.\n</clarify_first>";

/// The message to judge and what belongs to it.
#[derive(Clone, Debug, Default)]
pub struct Turn<'a> {
    pub user_message: String,
    /// Earlier messages of the user and the model. The last four count.
    pub recent: Vec<(ChatRole, String)>,
    /// `data:` or http URLs. Those that the model cannot read are left out.
    pub images: Vec<String>,
    /// There is something the message can refer to.
    pub has_context: bool,
    pub skills: &'a [Skill<'a>],
    /// The workspace, when the agent profile is `auto`.
    pub auto_profile: Option<WorkspaceHints>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Chat,
    /// Hard work, for which the model should think more.
    ChatHigh,
    /// A question about the code. Only the heuristics say so: Jev's own `view_read` was for a second model that is gone.
    ViewRead,
    /// The model should ask first.
    Clarify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Jev,
    Heuristic,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Judgment {
    pub source: Source,
    pub route: Route,
    pub confidence: f64,
    pub reason: String,
    pub skill: SkillAdvice,
    /// The profile that `auto` stands for in this turn.
    pub profile: Option<AgentProfile>,
    pub guardrail: Option<Guardrail>,
}

impl Turn<'_> {
    /// The turn that the last message starts, if it is one of the user. Skills and profile are left to fill in.
    pub fn of_chat(messages: &[ChatMessage], has_tools: bool) -> Option<Self> {
        let (last, earlier) = messages.split_last().filter(|(last, _)| last.role() == ChatRole::User)?;
        let user_message = user_text(last);
        let lower = user_message.to_lowercase();
        let images = parts(last).unwrap_or_default().iter().filter_map(|part| match part {
            MessagePart::ImageUrl { image_url } if !image_url.url.is_empty() => Some(image_url.url.clone()),
            _ => None,
        });
        let spoken = earlier.iter().filter(|message| matches!(message.role(), ChatRole::User | ChatRole::Assistant));
        Some(Self {
            recent: spoken.map(|message| (message.role(), user_text(message))).collect(),
            images: images.collect(),
            has_context: !earlier.is_empty() || has_tools || lower.contains("file") || lower.contains("code"),
            user_message,
            ..Self::default()
        })
    }

    /// `recentContextFromTurns`
    fn recent_context(&self) -> Value {
        let mut last: Vec<(ChatRole, String)> =
            self.recent.iter().rev().map(|(role, text)| (*role, one_line(text))).filter(|(_, text)| !text.is_empty()).take(RECENT_TURNS).collect();
        last.reverse();
        last.into_iter().map(|(role, text)| json!({ "role": role, "text": clip(&text, RECENT_CHARS) })).collect()
    }

    /// `formatDecisionsTurnState`. Jev finds images anywhere in the state; other models only see those at its top level.
    fn state(&self, model: &str, recent_context: &Value, asks_profile: Option<WorkspaceHints>) -> Result<Value> {
        let gemini = is_gemini(model);
        let images = self
            .images
            .iter()
            .map(|url| js::trim(url))
            .filter(|url| accepts_image(url, gemini) && (url.starts_with("data:") || !contains_secret(url)))
            .take(if gemini { 16 } else { 4 });
        let images: Vec<Value> = images.map(|url| json!({ "type": "image_url", "image_url": { "url": url } })).collect();
        let user_message = clip(&self.user_message, 8_000);
        if gemini && !images.is_empty() {
            let mut state = vec![user_message.into()];
            state.extend(images);
            if recent_context.as_array().is_some_and(|turns| !turns.is_empty()) {
                state.push(format!("Recent turns: {}", js::stringify(recent_context)?).into());
            }
            if let Some(hints) = asks_profile {
                state.push(format!("Workspace hints: {}", js::stringify(&profile::state(hints))?).into());
            }
            return Ok(state.into());
        }
        let mut state = json!({ "user_message": user_message, "recent_context": recent_context });
        if let Some(hints) = asks_profile {
            state["workspace_hints"] = profile::state(hints);
        }
        if !images.is_empty() {
            state["images"] = images.into();
        }
        Ok(state)
    }

    pub(super) fn heuristic(&self) -> Judgment {
        let (route, confidence, reason) = heuristic_route(&self.user_message, self.has_context);
        Judgment {
            source: Source::Heuristic,
            route,
            confidence,
            reason: reason.into(),
            skill: SkillAdvice::None,
            profile: self.auto_profile.map(own_profile),
            guardrail: None,
        }
    }
}

pub(super) fn user_text(message: &ChatMessage) -> String {
    parts(message).map_or_else(|| render(message).into_owned(), |parts| join_text(parts, " "))
}

/// `decisionsImageAcceptsUrl`
pub(super) fn accepts_image(url: &str, gemini: bool) -> bool {
    if gemini { re!(r"(?i)^(?:https://|data:image/[a-z0-9.+-]+;base64,)").is_match(url) } else { re!(r"(?i)^data:image/(png|jpeg);base64,").is_match(url) }
}

/// `analyzeForViewReadModel`: route, confidence and reason from words alone.
pub(super) fn heuristic_route(message: &str, has_context: bool) -> (Route, f64, &'static str) {
    let message = message.to_lowercase();
    let changes = re!(
        r"create|write|generate|build|implement|develop|add|insert|modify|change|update|edit|refactor|fix\s+(?:the\s+)?(?:bug|error|issue|problem)|optimize|improve|enhance|delete|remove|cleanup"
    );
    if changes.is_match(&message) {
        return (Route::Chat, 0.8, "Message indicates code generation/editing - requires Chat model");
    }
    let questions = [
        (
            re!(r"what(?:\s+is|\s+does|\s+are)|how(?:\s+does|\s+do|\s+is)|explain|describe|tell\s+me|show\s+me"),
            "Question asking for explanation or information",
        ),
        (re!("error|exception|fail|problem|issue|wrong|broken"), "Error analysis and diagnostics"),
        (re!("summarize|summary|overview|brief|outline"), "Summarization task"),
        (re!("structure|organization|layout|architecture|contains|includes|files|directories|list|listing"), "Structure and organization analysis"),
        (re!("read|view|see|look|check|examine|inspect|analyze|review|browse"), "Context-based reading and analysis"),
    ];
    match questions.iter().find(|(words, _)| words.is_match(&message)) {
        Some((_, reason)) => (Route::ViewRead, if has_context { 0.8 } else { 0.6 }, reason),
        None => (Route::Chat, 0.3, "Ambiguous request - defaulting to Chat model for safety"),
    }
}

/// `isCjkHeavy`: at least a fifth of the letters are Chinese, Japanese or Korean, in which Jev is weaker.
pub(super) fn is_cjk_heavy(text: &str) -> bool {
    let letters = text.chars().filter(|c| !js::is_space(*c) && !c.is_ascii_digit() && !c.is_ascii_punctuation());
    let (mut all, mut cjk) = (0_u32, 0_u32);
    for letter in letters {
        all += 1;
        cjk += u32::from(
            matches!(letter, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7af}'),
        );
    }
    all >= 8 && f64::from(cjk) / f64::from(all) >= 0.2
}

/// `composeRoute`
fn judged_route(answers: &Answers) -> Result<(Route, f64, String)> {
    let (choice, confidence) = answers.choice("route").ok_or_else(|| error(LlmErrorKind::Response, "Jev turn is missing route"))?;
    let chat = if choice == "chat_high" { Route::ChatHigh } else { Route::Chat };
    let mutation = answers.noul("needs_mutation").unwrap_or(0.0);
    let difficulty = answers.score("difficulty").map_or(0.0, |(score, _)| score);
    let fixed = |value| js::to_fixed(value, 2);
    let (route, reason) = if confidence < ROUTE_CONFIDENCE {
        (Route::Chat, format!("Jev route confidence {} below {ROUTE_CONFIDENCE}; using chat", fixed(confidence)))
    } else if matches!(choice, "view_read" | "clarify") && mutation >= NEEDS_MUTATION {
        (Route::Chat, format!("Jev needs_mutation {} overrides {choice}", fixed(mutation)))
    } else if difficulty >= DIFFICULT {
        (chat, format!("Jev difficulty {} stays on chat", fixed(difficulty)))
    } else if choice == "clarify" {
        (Route::Clarify, "Jev asked to clarify before acting".into())
    } else {
        (chat, format!("Jev classified the turn as {choice}"))
    };
    Ok((route, confidence, reason))
}

/// The effort for hard work. `none` stays, because the user turned reasoning off.
pub fn escalate_reasoning_effort(current: Option<&str>) -> String {
    match js::trim(current.unwrap_or_default()).to_lowercase().as_str() {
        "none" => "none".into(),
        "" | "minimal" | "low" | "medium" => "high".into(),
        _ => current.unwrap_or_default().into(),
    }
}

impl Judgment {
    /// Sets the options of the request: more thinking for hard work, and no tools when the model should ask first.
    pub fn apply(&self, options: &mut CompletionOptions) {
        match self.route {
            Route::ChatHigh => options.reasoning_effort = Some(escalate_reasoning_effort(options.reasoning_effort.as_deref())),
            Route::Clarify => options.tools = None,
            Route::Chat | Route::ViewRead => {}
        }
    }

    /// What the model is told besides the skills, which come first.
    pub fn hints(&self) -> impl Iterator<Item = &'static str> {
        let clarify = (self.route == Route::Clarify).then_some(CLARIFY_HINT);
        clarify.into_iter().chain(self.guardrail.as_ref().and_then(Guardrail::hint))
    }
}

impl Jev {
    /// `evaluateAgentTurn`. An error only comes with `failOpen: false`.
    pub async fn judge_turn(&self, turn: &Turn<'_>, cancel: &CancellationToken) -> Result<Judgment> {
        let runtime = self.runtime();
        if !runtime.can_ask() {
            if runtime.enabled {
                LOG.warn("Jev is enabled but has no API key; using heuristics. Sign in with KnoxStudio or OpenRouter, or set jev.apiKey.");
            }
            return Ok(turn.heuristic());
        }
        let judged = self.ask_about_turn(&runtime, turn, cancel).await;
        Ok(runtime.lenient("Jev turn", judged)?.flatten().unwrap_or_else(|| turn.heuristic()))
    }

    /// `None` when the heuristics know better.
    async fn ask_about_turn(&self, runtime: &Runtime, turn: &Turn<'_>, cancel: &CancellationToken) -> Result<Option<Judgment>> {
        let asks_profile = turn.auto_profile.filter(|hints| leaves_a_doubt(*hints));
        let mut asked = questions(&["route", "needs_mutation", "difficulty"]);
        asked.extend(skill_questions(turn.skills));
        asked.extend(questions(&INPUT_QUESTIONS));
        if asks_profile.is_some() {
            asked.insert("profile".into(), question("profile"));
        }
        let recent_context = turn.recent_context();
        let state = turn.state(&runtime.model, &recent_context, asks_profile)?;

        let started = Instant::now();
        let answers = self.ask(runtime, Purpose::Route, state, asked, None, cancel).await?;
        let confidence = answers.choice("route").map_or(0.0, |(_, confidence)| confidence);
        if confidence < ROUTE_CONFIDENCE && is_cjk_heavy(&turn.user_message) {
            LOG.info(format!("CJK turn confidence {confidence}; using heuristic"));
            return Ok(None);
        }
        let (route, confidence, reason) = judged_route(&answers)?;
        let left = runtime.timeout.saturating_sub(started.elapsed());
        let skill = self.suggest_skill(runtime, &answers, turn.skills, &turn.user_message, &recent_context, left, cancel).await?;
        let profile = turn.auto_profile.map(|hints| if asks_profile.is_some() { judged_profile(hints, &answers) } else { own_profile(hints) });
        let guardrail = Some(Guardrail::new(&answers, Side::Input));
        LOG.info(format!("turn source=jev route={route:?} skill={skill:?} profile={profile:?} confidence={confidence:.2}"));
        Ok(Some(Judgment { source: Source::Jev, route, confidence, reason, skill, profile, guardrail }))
    }
}
