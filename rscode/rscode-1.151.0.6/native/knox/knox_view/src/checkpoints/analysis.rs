// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a checkpoint changed, how risky it is, and which ones belong together (`checkpoints/analysis.ts`).

use std::sync::Arc;

use knox_types::protocol::host::{AnalysisCounts, CheckpointAnalysis, GroupingSuggestion, ImpactAnalysis};
use knox_util::i18n::Language;
use knox_util::js;

use super::{Node, Tone};
use crate::text::Text;

/// Checkpoints that are offered, and that are grouped.
pub(crate) const LIMIT: usize = 50;
const SHORT_ID: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

impl Risk {
    fn parse(level: &str) -> Self {
        match level {
            "Medium" => Self::Medium,
            "High" => Self::High,
            "Critical" => Self::Critical,
            _ => Self::Low,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Low => "checkpointAnalysis.risk.Low",
            Self::Medium => "checkpointAnalysis.risk.Medium",
            Self::High => "checkpointAnalysis.risk.High",
            Self::Critical => "checkpointAnalysis.risk.Critical",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Low => Tone::Green,
            Self::Medium => Tone::Yellow,
            Self::High => Tone::Orange,
            Self::Critical => Tone::Red,
        }
    }

    /// The name of its Lucide icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Low => "shield-check",
            Self::Medium => "shield",
            Self::High => "shield-alert",
            Self::Critical => "alert-triangle",
        }
    }
}

/// How far a change reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Isolated,
    Module,
    CrossModule,
    SystemWide,
}

impl Scope {
    fn parse(scope: &str) -> Self {
        match scope {
            "Module" => Self::Module,
            "CrossModule" => Self::CrossModule,
            "SystemWide" => Self::SystemWide,
            _ => Self::Isolated,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Isolated => "checkpointAnalysis.scope.Isolated",
            Self::Module => "checkpointAnalysis.scope.Module",
            Self::CrossModule => "checkpointAnalysis.scope.CrossModule",
            Self::SystemWide => "checkpointAnalysis.scope.SystemWide",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Isolated => Tone::Muted,
            Self::Module => Tone::Blue,
            Self::CrossModule => Tone::Purple,
            Self::SystemWide => Tone::Red,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Factor {
    pub category: String,
    pub description: String,
    /// How many files it is about.
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub rationale: String,
    /// Why they belong together: session, time or path.
    pub kind: Option<String>,
    /// In percent.
    pub confidence: i64,
    pub ids: Vec<String>,
}

impl From<GroupingSuggestion> for Group {
    fn from(group: GroupingSuggestion) -> Self {
        Self {
            name: group.group_name,
            rationale: group.rationale,
            kind: Some(group.kind).filter(|kind| !kind.is_empty()),
            confidence: js::round(group.confidence * 100.0) as i64,
            ids: group.checkpoint_ids,
        }
    }
}

impl Group {
    fn key(&self) -> GroupKey {
        (self.kind.clone(), self.name.clone(), self.ids.first().cloned())
    }
}

/// A group in the answers of two requests.
type GroupKey = (Option<String>, String, Option<String>);

#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    /// Empty when there is none.
    pub summary: String,
    counts: AnalysisCounts,
    impact: ImpactAnalysis,
    pub risk: Risk,
    /// `7.5`
    pub score: String,
    pub factors: Vec<Factor>,
    pub recommendations: Vec<String>,
    pub scope: Scope,
    /// `Auth (3)`, coloured by the impact.
    pub areas: Vec<(String, Tone)>,
    pub layers: Vec<String>,
    pub group: Option<Group>,
}

impl From<CheckpointAnalysis> for Analysis {
    fn from(analysis: CheckpointAnalysis) -> Self {
        let (risk, impact) = (analysis.risk_assessment, analysis.impact_analysis);
        let tone = |level: &str| match level {
            "High" => Tone::Red,
            "Medium" => Tone::Yellow,
            _ => Tone::Green,
        };
        let factors = risk.factors.into_iter();
        Self {
            summary: analysis.generated_description,
            counts: analysis.counts,
            risk: Risk::parse(&risk.level),
            score: js::to_fixed(risk.score, 1),
            factors: factors.map(|factor| Factor { category: factor.category, description: factor.description, files: factor.affected_files.len() }).collect(),
            recommendations: risk.recommendations,
            scope: Scope::parse(&impact.scope),
            areas: impact.affected_features.iter().map(|area| (format!("{} ({})", area.name, area.changed_files.len()), tone(&area.impact_level))).collect(),
            layers: impact.affected_layers.clone(),
            group: analysis.grouping_suggestion.map(Group::from),
            impact,
        }
    }
}

impl Analysis {
    /// `Changed: 5`, `Tests: 1`, …
    pub fn counts(&self, language: Language) -> Vec<String> {
        let text = |key| Text::key(key).show(language);
        let count = |key, count: u32| format!("{}: {count}", text(key));
        vec![
            count("checkpointAnalysis.changed", self.counts.changed),
            count("checkpointAnalysis.tests", self.counts.tests),
            count("checkpointAnalysis.config", self.counts.config),
            count("checkpointAnalysis.lockfiles", self.counts.lockfile),
            format!("+{} / -{} {}", self.impact.lines_added, self.impact.lines_deleted, text("checkpointAnalysis.lines")),
            count("checkpointAnalysis.directories", self.impact.unique_directories),
        ]
    }
}

/// A checkpoint that can be analysed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    description: String,
}

impl Choice {
    pub(crate) fn new(id: String, description: String) -> Self {
        Self { id, description }
    }

    pub fn label(&self) -> &str {
        if self.description.is_empty() { js::truncate(&self.id, SHORT_ID) } else { &self.description }
    }
}

impl From<&Node> for Choice {
    fn from(node: &Node) -> Self {
        Self::new(node.id.clone(), node.description.clone())
    }
}

#[derive(Clone, Debug, Default)]
pub struct AnalysisView {
    pub is_loading: bool,
    pub choices: Vec<Choice>,
    pub selected: Option<String>,
    /// The checkpoint is analysed right now.
    pub is_pending: bool,
    pub analysis: Option<Arc<Analysis>>,
    pub groups: Vec<Group>,
    expanded: Option<GroupKey>,
}

impl AnalysisView {
    /// Keeps the selected checkpoint while it is offered. Returns the one to analyse.
    pub(crate) fn set_choices(&mut self, choices: Vec<Choice>) -> Option<String> {
        let current = self.selected.take().filter(|id| choices.iter().any(|choice| choice.id == *id));
        self.selected = current.or_else(|| choices.first().map(|choice| choice.id.clone()));
        self.choices = choices;
        self.selected.clone()
    }

    pub(crate) fn set_groups(&mut self, groups: Vec<GroupingSuggestion>) {
        let is_set = |group: &Group| !group.name.is_empty() || !group.ids.is_empty();
        self.groups = groups.into_iter().map(Group::from).filter(is_set).collect();
    }

    /// The analysis shows in the open group, or else below the choice.
    pub fn is_group_open(&self) -> bool {
        self.expanded.is_some()
    }

    pub fn is_expanded(&self, group: usize) -> bool {
        self.expanded.is_some() && self.groups.get(group).map(Group::key) == self.expanded
    }

    pub(crate) fn close_group(&mut self) {
        self.expanded = None;
    }

    /// Opens or closes a group. Returns another checkpoint to analyse: the first of the group that is offered.
    pub(crate) fn toggle(&mut self, group: usize) -> Option<String> {
        let is_open = self.is_expanded(group);
        self.close_group();
        let group = self.groups.get(group).filter(|_| !is_open)?;
        let is_offered = |id: &&String| self.choices.iter().any(|choice| choice.id == **id);
        let next = group.ids.iter().find(is_offered).or(group.ids.first()).cloned();
        self.expanded = Some(group.key());
        next.filter(|next| self.selected.as_ref() != Some(next))
    }

    /// In place of the analysis.
    pub fn missing_key(&self) -> &'static str {
        if self.is_pending { "checkpointAnalysis.loading" } else { "checkpointAnalysis.unavailable" }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn an_analysis() {
        let analysis: CheckpointAnalysis = serde_json::from_value(json!({
            "checkpointId": "cp", "generatedDescription": "Edits auth",
            "riskAssessment": { "level": "High", "score": 7.25, "factors": [{ "category": "Config", "description": "d", "affectedFiles": ["a", "b"] }], "recommendations": ["Test it"] },
            "impactAnalysis": { "affectedFeatures": [{ "name": "Auth", "impactLevel": "Medium", "changedFiles": ["a"] }, { "name": "UI" }], "affectedLayers": ["core"], "scope": "CrossModule", "uniqueDirectories": 2, "linesAdded": 5, "linesDeleted": 1 },
            "counts": { "changed": 3, "tests": 1 },
            "groupingSuggestion": { "groupName": "Login", "confidence": 0.756, "checkpointIds": ["a", "b"] }
        }))
        .unwrap();
        let analysis = Analysis::from(analysis);
        assert_eq!((analysis.risk, analysis.risk.tone(), analysis.score.as_str(), analysis.scope.tone()), (Risk::High, Tone::Orange, "7.3", Tone::Purple));
        assert_eq!(analysis.areas, [("Auth (1)".to_string(), Tone::Yellow), ("UI (0)".into(), Tone::Green)]);
        assert_eq!((analysis.factors[0].files, analysis.group.as_ref().unwrap().confidence), (2, 76));
        let counts = analysis.counts(Language::English);
        assert_eq!((counts[0].as_str(), counts[4].as_str()), ("Changed: 3", "+5 / -1 lines"));
        assert_translated([Risk::Low, Risk::Medium, Risk::High, Risk::Critical].map(Risk::label_key));
        assert_translated([Scope::Isolated, Scope::Module, Scope::CrossModule, Scope::SystemWide].map(Scope::label_key));
        assert_eq!((Risk::parse("?"), Scope::parse("?")), (Risk::Low, Scope::Isolated));
    }

    /// KN-375: a group expands with the analysis of its first checkpoint that is offered.
    #[test]
    fn groups() {
        let mut view = AnalysisView::default();
        let choice = |id: &str| Choice::new(id.into(), String::new());
        assert_eq!(view.set_choices(vec![choice("a"), choice("b"), choice("c")]).as_deref(), Some("a"));
        let group = |name: &str, ids: &[&str]| GroupingSuggestion {
            group_name: name.into(),
            checkpoint_ids: ids.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        view.set_groups(vec![group("one", &["gone", "b"]), group("two", &["a"]), group("three", &["gone"]), group("", &[])]);
        assert_eq!(view.groups.len(), 3);
        assert_eq!((view.toggle(0).as_deref(), view.is_expanded(0), view.is_group_open()), (Some("b"), true, true));
        assert_eq!((view.toggle(1), view.is_expanded(0), view.is_expanded(1)), (None, false, true), "it shows already");
        assert_eq!(view.toggle(2).as_deref(), Some("gone"));
        assert_eq!((view.toggle(2), view.is_group_open()), (None, false));
        view.selected = Some("c".into());
        assert_eq!(view.set_choices(vec![choice("b"), choice("c")]).as_deref(), Some("c"));
        assert_eq!(view.set_choices(Vec::new()), None);
        assert_translated([view.missing_key(), "checkpointAnalysis.loading"]);
        assert_eq!((choice("0123456789").label(), Choice::new("a".into(), "Named".into()).label()), ("01234567", "Named"));
    }
}
