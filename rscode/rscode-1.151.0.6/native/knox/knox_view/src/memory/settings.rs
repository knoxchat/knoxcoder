// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Settings tab: which knobs of Memory Brain it shows, and what may be typed into them. Knobs of 1.x that nothing
//! reads any more are not here.

use indexmap::IndexMap;
use knox_types::protocol::brain::{ConfigValue, Consolidated};
use knox_util::js;

/// `brain/getConfig`. A key that is not there has its default.
pub type Config = IndexMap<String, ConfigValue>;

/// `icon`: a Lucide icon.
#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub title_key: &'static str,
    pub icon: &'static str,
    pub description_key: Option<&'static str>,
    pub fields: &'static [Field],
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label_key: &'static str,
    pub hint_key: &'static str,
    /// The heading above the first field that has it.
    pub section_key: Option<&'static str>,
    pub control: Control,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    /// With its default.
    Toggle(bool),
    Number(Number),
    /// Values with their labels. The first one is the default.
    Choice(&'static [(&'static str, &'static str)]),
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Number {
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub format: NumberFormat,
    pub unit_key: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberFormat {
    Whole,
    /// A share, that is shown and typed in whole percents.
    Percent,
    Decimal {
        step: f64,
    },
}

/// What a control shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    On(bool),
    Text(String),
}

const fn toggle(default: bool) -> Control {
    Control::Toggle(default)
}

const fn whole(default: f64, min: f64, max: f64) -> Control {
    Control::Number(Number { default, min, max, format: NumberFormat::Whole, unit_key: None })
}

const fn percent(default: f64, min: f64, max: f64) -> Control {
    Control::Number(Number { default, min, max, format: NumberFormat::Percent, unit_key: None })
}

const fn decimal(default: f64, min: f64, max: f64, step: f64) -> Control {
    Control::Number(Number { default, min, max, format: NumberFormat::Decimal { step }, unit_key: None })
}

impl Control {
    const fn unit(self, key: &'static str) -> Self {
        match self {
            Self::Number(number) => Self::Number(Number { unit_key: Some(key), ..number }),
            control => control,
        }
    }

    fn default(&self) -> ConfigValue {
        match self {
            Self::Toggle(on) => ConfigValue::Bool(*on),
            Self::Number(number) => ConfigValue::Number(number.default),
            Self::Choice(options) => ConfigValue::Text(options[0].0.into()),
            Self::Text => ConfigValue::Text(String::new()),
        }
    }
}

impl Number {
    fn show(&self, value: f64) -> String {
        js::number_to_string(if self.format == NumberFormat::Percent { js::round(value * 100.) } else { value })
    }

    /// The number that `text` begins with. Unset when there is none or it is out of range.
    fn parse(&self, text: &str) -> Option<f64> {
        let whole = || re!(r"^\s*([+-]?\d+)");
        let pattern = match self.format {
            NumberFormat::Decimal { .. } => re!(r"^\s*([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)"),
            NumberFormat::Whole | NumberFormat::Percent => whole(),
        };
        let typed: f64 = pattern.captures(text)?[1].parse().ok()?;
        let value = if self.format == NumberFormat::Percent { typed / 100. } else { typed };
        (self.min..=self.max).contains(&value).then_some(value)
    }
}

impl Field {
    const fn section(self, key: &'static str) -> Self {
        Self { section_key: Some(key), ..self }
    }

    fn number(value: &ConfigValue) -> Option<f64> {
        match value {
            ConfigValue::Number(value) => Some(*value),
            ConfigValue::Text(text) => js::trim(text).parse().ok(),
            ConfigValue::Bool(_) => None,
        }
    }

    pub fn shown(&self, config: &Config) -> Shown {
        let value = config.get(self.key).cloned().unwrap_or_else(|| self.control.default());
        match (&self.control, value) {
            (Control::Toggle(_), value) => Shown::On(value != ConfigValue::Bool(false) && value != ConfigValue::Text("false".into())),
            (Control::Number(number), value) => Shown::Text(number.show(Self::number(&value).unwrap_or(number.default))),
            (Control::Choice(_) | Control::Text, value) => Shown::Text(to_text(&value)),
        }
    }

    /// The value for what the user typed, chose or switched. Unset when it is not valid, or shown already: then the control
    /// goes back to what it showed.
    pub fn parse(&self, input: &Shown, config: &Config) -> Option<ConfigValue> {
        if *input == self.shown(config) {
            return None;
        }
        match (&self.control, input) {
            (Control::Toggle(_), Shown::On(on)) => Some(ConfigValue::Bool(*on)),
            (Control::Number(number), Shown::Text(text)) => number.parse(text).map(ConfigValue::Number),
            (Control::Choice(options), Shown::Text(text)) => options.iter().any(|(value, _)| value == text).then(|| ConfigValue::Text(text.clone())),
            (Control::Text, Shown::Text(text)) => Some(ConfigValue::Text(text.clone())),
            _ => None,
        }
    }
}

/// `brain/updateConfig` takes every value as text.
pub fn to_text(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Bool(on) => on.to_string(),
        ConfigValue::Number(value) => js::number_to_string(*value),
        ConfigValue::Text(text) => text.clone(),
    }
}

/// What Reset writes: the expert knobs as they were at first.
pub fn expert_defaults() -> impl Iterator<Item = (&'static str, ConfigValue)> {
    EXPERT.iter().flat_map(|group| group.fields).map(|field| (field.key, field.control.default()))
}

/// What a consolidation changed, as text keys with a count.
pub fn changes(done: &Consolidated) -> Vec<(&'static str, u64)> {
    [
        ("memoryConsolidatePromoted", done.promoted),
        ("memoryConsolidateDemoted", done.demoted),
        ("memoryConsolidatePruned", done.pruned),
        ("memoryConsolidateMerged", done.merged.unwrap_or(0)),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .collect()
}

macro_rules! field {
    ($key:literal, $label:literal, $control:expr) => {
        Field { key: $key, label_key: $label, hint_key: concat!($label, "Desc"), section_key: None, control: $control }
    };
}

/// The initial stability of FSRS: e to the power of 1.5.
const FSRS_A: f64 = 4.481_689_070_338_064_5;

/// What everyone may want to change.
pub const PRODUCT: Group = Group {
    title_key: "memoryProductSettings",
    icon: "settings",
    description_key: None,
    fields: &[
        field!("auto_extract_enabled", "memoryAutoMemory", toggle(true)),
        field!("memory_scope", "memoryScope", Control::Choice(&[("project", "memoryScopeProject"), ("global", "memoryScopeGlobal")])),
        field!("enable_enhanced_semantic", "memoryEnhancedSemantic", toggle(true)),
        field!("retrieval_top_k", "memoryInjectCap", whole(50., 5., 100.)),
    ],
};
/// How memories are found, scored, compressed and forgotten.
pub const EXPERT: &[Group] = &[
    Group {
        title_key: "memoryGeneralSettings",
        icon: "settings",
        description_key: None,
        fields: &[field!("consolidation_interval_hours", "memoryConsolidationInterval", whole(24., 1., 168.).unit("memoryHoursSuffix"))],
    },
    Group {
        title_key: "memoryTheoremSettings",
        icon: "brain",
        description_key: Some("memoryTheoremSettingsDesc"),
        fields: &[
            field!("forgetting_F", "memoryTheoremForgettingF", decimal(19. / 81., 0.05, 1., 0.01)),
            field!("forgetting_c", "memoryTheoremForgettingC", decimal(0.5, 0.1, 2., 0.1)),
            field!("fsrs_a", "memoryTheoremFsrsA", decimal(FSRS_A, 1., 10., 0.1)),
            field!("fsrs_b", "memoryTheoremFsrsB", decimal(0.2, 0.05, 1., 0.05)),
            field!("fsrs_g", "memoryTheoremFsrsG", decimal(1., 0.1, 4., 0.1)),
            field!("utility_kappa", "memoryTheoremUtilityKappa", whole(5., 1., 20.)),
            field!("archive_value_threshold", "memoryTheoremArchiveValue", percent(0.05, 0.01, 0.3)),
            field!("rrf_k0", "memoryTheoremRrfK0", whole(60., 10., 200.)),
            field!("eta_utility", "memoryTheoremEtaUtility", decimal(0.5, 0., 2., 0.05)),
            field!("eta_retrievability", "memoryTheoremEtaRetrievability", decimal(0.3, 0., 2., 0.05)),
            field!("tree_branching_b", "memoryTheoremTreeBranching", whole(8., 2., 16.)),
            field!("tree_beam_B", "memoryTheoremTreeBeam", whole(4., 1., 16.)),
            field!("coverage_lambda", "memoryTheoremCoverageLambda", decimal(0.5, 0., 2., 0.05)),
            field!("w_mem_tokens", "memoryTheoremWMem", whole(4096., 512., 32000.)),
            field!("fusion_candidate_cutoff", "memoryTheoremFusionCutoff", whole(50., 10., 200.)),
            field!("calibrated_theta", "memoryTheoremCalibratedTheta", percent(0.35, 0.15, 0.85)),
            field!("ppr_alpha", "memoryTheoremPprAlpha", decimal(0.15, 0.05, 0.5, 0.01)),
            field!("ppr_epsilon", "memoryTheoremPprEpsilon", decimal(0.0001, 1e-6, 0.01, 0.0001)),
            field!("w_lexical", "memoryTheoremWLexical", decimal(1., 0., 4., 0.1)),
            field!("w_ripgrep", "memoryTheoremWRipgrep", decimal(1., 0., 4., 0.1)),
            field!("w_graph", "memoryTheoremWGraph", decimal(1., 0., 4., 0.1)),
            field!("w_tree", "memoryTheoremWTree", decimal(1., 0., 4., 0.1)),
        ],
    },
    Group {
        title_key: "memoryCapacitySettings",
        icon: "package",
        description_key: None,
        fields: &[
            field!("max_episodic_per_session", "memoryMaxEpisodic", whole(1000., 100., 10000.)),
            field!("context_max_tokens", "memoryContextTokens", whole(10000000., 1000., 10000000.)),
            field!(
                "memory_mode",
                "memoryMode",
                Control::Choice(&[("summarized", "memoryModeSummarized"), ("full", "memoryModeFull"), ("selective", "memoryModeSelective")])
            ),
            field!("retrieval_threshold", "memoryRetrievalThreshold", percent(0.35, 0.1, 0.95)),
            field!("max_context_tokens", "memoryMaxContextTokens", whole(10000000., 1000., 10000000.)),
            field!("context_goal_budget_ratio", "memoryGoalBudgetRatio", percent(0.1, 0.05, 0.3)),
        ],
    },
    Group {
        title_key: "memoryPrecisionSettings",
        icon: "crosshair",
        description_key: None,
        fields: &[
            field!("retrieval_require_lexical", "memoryRequireLexical", toggle(true)),
            field!("retrieval_continuation_expand", "memoryContinuationExpand", toggle(true)),
            field!("fts5_use_and_for_content", "memoryFts5AndContent", toggle(true)),
            field!("topic_shift_jaccard", "memoryTopicShiftJaccard", percent(0.35, 0.1, 0.8)),
            field!("wm_mismatch_decay", "memoryWmMismatchDecay", percent(0.25, 0.05, 0.8)),
            field!("wm_inject_min_relevance", "memoryWmInjectMinRelevance", percent(0.35, 0.1, 0.8)),
            field!("summary_inject_min_overlap", "memorySummaryInjectMinOverlap", percent(0.2, 0.05, 0.8)),
            field!("pinned_unmatched_cap", "memoryPinnedUnmatchedCap", whole(2., 0., 10.)),
        ],
    },
    Group {
        title_key: "memoryWorkingMemorySettings",
        icon: "brain",
        description_key: None,
        fields: &[
            field!("working_memory_max_slots", "memoryWorkingMemorySlots", whole(7., 3., 15.)),
            field!("working_memory_token_ratio", "memoryWorkingMemoryTokenRatio", percent(0.125, 0.05, 0.5)),
            field!("working_memory_token_budget", "memoryWorkingMemoryTokenBudget", whole(0., 0., 200000.)),
            field!("working_memory_decay_rate", "memoryWorkingMemoryDecay", decimal(0.001, 0.0001, 0.01, 0.0001)),
            field!("working_memory_ttl_seconds", "memoryWorkingMemoryTtl", whole(0., 0., 3600.)),
            field!("sensory_buffer_ms", "memorySensoryBufferMs", whole(0., 0., 2000.)),
        ],
    },
    Group {
        title_key: "memoryTaskRoutingSettings",
        icon: "sliders-horizontal",
        description_key: None,
        fields: &[
            field!("easy_model", "memoryEasyModel", Control::Text),
            field!("medium_model", "memoryMediumModel", Control::Text),
            field!("hard_model", "memoryHardModel", Control::Text),
            field!("autonomous_max_iterations", "memoryAutonomousMaxIterations", whole(0., 0., 50.)),
        ],
    },
    Group {
        title_key: "memoryContextAssemblySettings",
        icon: "layers",
        description_key: None,
        fields: &[
            field!("context_graph_entity_search", "memoryGraphEntitySearch", whole(10., 3., 50.)),
            field!("context_graph_entity_display", "memoryGraphEntityDisplay", whole(5., 1., 20.)),
            field!("context_graph_edge_per_entity", "memoryGraphEdgePerEntity", whole(3., 1., 10.)),
            field!("context_graph_edge_budget_ratio", "memoryGraphEdgeBudgetRatio", percent(0.7, 0.3, 1.)),
            field!("context_procedure_limit", "memoryProcedureLimit", whole(5., 1., 20.)),
            field!("context_pattern_limit", "memoryPatternLimit", whole(3., 1., 20.)),
            field!("context_pinned_limit", "memoryPinnedLimit", whole(10., 1., 50.)),
            field!("context_line_compress_chars", "memoryLineCompressChars", whole(200., 100., 1000.)),
            field!("context_compress_keep_lines", "memoryCompressKeepLines", whole(3., 1., 10.)),
        ],
    },
    Group {
        title_key: "memoryModeTuningSettings",
        icon: "sliders-horizontal",
        description_key: None,
        fields: &[
            field!("mode_summarized_semantic_multiplier", "memoryModeSemanticMultiplier", percent(0.75, 0.25, 2.)).section("memoryModeSummarized"),
            field!("mode_summarized_episodic_multiplier", "memoryModeEpisodicMultiplier", percent(0.75, 0.25, 2.)).section("memoryModeSummarized"),
            field!("mode_summarized_min_importance", "memoryModeMinImportance", percent(0.3, 0., 1.)).section("memoryModeSummarized"),
            field!("mode_summarized_episodic_snippet_len", "memoryModeEpisodicSnippetLen", whole(150., 50., 800.)).section("memoryModeSummarized"),
            field!("mode_full_semantic_multiplier", "memoryModeSemanticMultiplier", percent(1.25, 0.25, 2.)).section("memoryModeFull"),
            field!("mode_full_episodic_multiplier", "memoryModeEpisodicMultiplier", percent(2., 0.25, 3.)).section("memoryModeFull"),
            field!("mode_full_episodic_snippet_len", "memoryModeEpisodicSnippetLen", whole(400., 100., 1000.)).section("memoryModeFull"),
            field!("mode_selective_semantic_multiplier", "memoryModeSemanticMultiplier", percent(0.5, 0.1, 1.5)).section("memoryModeSelective"),
            field!("mode_selective_min_importance", "memoryModeMinImportance", percent(0.7, 0.5, 1.)).section("memoryModeSelective"),
            field!("mode_selective_include_episodic", "memorySelectiveIncludeEpisodic", toggle(false)).section("memoryModeSelective"),
            field!("mode_selective_include_procedures", "memorySelectiveIncludeProcedures", toggle(false)).section("memoryModeSelective"),
            field!("mode_selective_include_patterns", "memorySelectiveIncludePatterns", toggle(false)).section("memoryModeSelective"),
        ],
    },
    Group {
        title_key: "memoryBudgetSettings",
        icon: "sliders-horizontal",
        description_key: None,
        fields: &[
            field!("budget_semantic_ratio", "memoryBudgetSemantic", percent(0.4, 0.1, 0.7)),
            field!("budget_episodic_ratio", "memoryBudgetEpisodic", percent(0.25, 0.05, 0.5)),
            field!("budget_graph_ratio", "memoryBudgetGraph", percent(0.15, 0.05, 0.4)),
            field!("budget_procedures_ratio", "memoryBudgetProcedures", percent(0.1, 0.05, 0.4)),
            field!("budget_patterns_ratio", "memoryBudgetPatterns", percent(0.1, 0.05, 0.4)),
        ],
    },
    Group {
        title_key: "memoryFusionSettings",
        icon: "search",
        description_key: Some("memoryFusionWeightProfilesDesc"),
        fields: &[
            field!("fusion_candidate_multiplier", "memoryFusionCandidateMultiplier", whole(5., 2., 20.)),
            field!("fusion_candidate_min", "memoryFusionCandidateMin", whole(50., 10., 200.)),
            field!("recency_decay_lambda", "memoryRecencyDecayLambda", decimal(0.004125, 0.001, 0.02, 0.0001)),
            field!("graph_neighbor_limit", "memoryGraphNeighborLimit", whole(10., 3., 50.)),
        ],
    },
    Group {
        title_key: "memoryIntegrationSettings",
        icon: "timer",
        description_key: None,
        fields: &[
            field!("memory_build_timeout_ms", "memoryBuildTimeout", whole(5000., 1000., 30000.).unit("memoryMsSuffix")),
            field!("memory_track_session_timeout_ms", "memoryTrackSessionTimeout", whole(1500., 500., 10000.).unit("memoryMsSuffix")),
        ],
    },
    Group {
        title_key: "memoryGraphSettings",
        icon: "search",
        description_key: None,
        fields: &[
            field!("graph_max_depth", "memoryGraphMaxDepth", whole(3., 1., 5.)),
            field!("enable_knowledge_extraction", "memoryKnowledgeExtraction", toggle(true)),
            field!("post_turn_min_chars", "memoryPostTurnMinChars", whole(80., 20., 2000.)),
            field!("auto_summarize", "memoryAutoSummarize", toggle(true)),
            field!("summarize_threshold", "memorySummarizeThreshold", whole(50., 10., 500.)),
        ],
    },
    Group {
        title_key: "memoryFeatureSettings",
        icon: "search",
        description_key: None,
        fields: &[
            field!("graph_enabled", "memoryGraphEnabled", toggle(true)),
            field!("learning_enabled", "memoryLearningEnabled", toggle(true)),
            field!("llm_entity_extraction_enabled", "memoryLlmExtraction", toggle(true)),
            field!("llm_summarization_enabled", "memoryLlmSummarization", toggle(true)),
            field!("llm_importance_scoring_enabled", "memoryLlmImportance", toggle(true)),
            field!("llm_post_action_memory_enabled", "memoryLlmPostAction", toggle(true)),
        ],
    },
];

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// What 2.x shows, and how it reads what is typed.
    #[test]
    fn the_settings_of_2_x() {
        let fixture: Value = serde_json::from_str(include_str!("../../fixtures/memory_settings.json")).unwrap();
        let inputs: Vec<&str> = fixture["inputs"].as_array().unwrap().iter().map(|input| input.as_str().unwrap()).collect();
        let groups: Vec<_> = [PRODUCT].iter().chain(EXPERT).map(|group| {
            let field = |field: &Field| {
                let mut shown = json!({
                    "key": field.key, "label": field.label_key, "hint": field.hint_key, "section": field.section_key, "unit": null, "options": null, "parsed": null,
                    "default": field.control.default(),
                });
                shown["kind"] = match field.control {
                    Control::Toggle(_) => "toggle",
                    Control::Number(_) => "number",
                    Control::Choice(_) => "select",
                    Control::Text => "text",
                }.into();
                match field.control {
                    Control::Number(number) => {
                        // 2.x rounds a share to three digits, which whole percents never need.
                        shown["parsed"] = inputs.iter().map(|input| json!(number.parse(input))).collect();
                        shown["unit"] = json!(number.unit_key);
                    }
                    Control::Choice(options) => shown["options"] = json!(options),
                    _ => {}
                }
                shown
            };
            json!({ "title": group.title_key, "icon": group.icon, "description": group.description_key, "fields": group.fields.iter().map(field).collect::<Vec<_>>() })
        }).collect();
        // Numbers compare as numbers: 1 is 1.0.
        fn numbers(value: &Value) -> Value {
            match value {
                Value::Number(number) => json!(number.as_f64()),
                Value::Array(items) => items.iter().map(numbers).collect(),
                Value::Object(fields) => Value::Object(fields.iter().map(|(key, value)| (key.clone(), numbers(value))).collect()),
                value => value.clone(),
            }
        }
        assert_eq!(numbers(&json!(groups)), numbers(&fixture["groups"]));
        let keys = [PRODUCT].iter().chain(EXPERT).flat_map(|group| {
            let of = |field: &Field| [Some(field.label_key), Some(field.hint_key), field.section_key];
            group.fields.iter().flat_map(of).chain([Some(group.title_key), group.description_key]).flatten().collect::<Vec<_>>()
        });
        crate::text::assert_translated(keys);
    }

    fn field(key: &str) -> &'static Field {
        [PRODUCT.fields].into_iter().chain(EXPERT.iter().map(|group| group.fields)).flatten().find(|field| field.key == key).unwrap()
    }

    #[test]
    fn typing() {
        let config = Config::from([
            ("retrieval_top_k".to_string(), ConfigValue::Number(50.)),
            ("wm_inject_min_relevance".into(), ConfigValue::Text("0.35".into())),
            ("auto_summarize".into(), ConfigValue::Text("false".into())),
            ("working_memory_token_ratio".into(), ConfigValue::Number(0.125)),
        ]);
        let text = |text: &str| Shown::Text(text.into());
        let (top_k, relevance, ratio) = (field("retrieval_top_k"), field("wm_inject_min_relevance"), field("working_memory_token_ratio"));
        assert_eq!((top_k.shown(&config), relevance.shown(&config), ratio.shown(&config)), (text("50"), text("35"), text("13")));
        assert_eq!((top_k.parse(&text("2"), &config), top_k.parse(&text("50"), &config)), (None, None));
        assert_eq!(top_k.parse(&text("30"), &config), Some(ConfigValue::Number(30.)));
        assert_eq!(relevance.parse(&text("40"), &config), Some(ConfigValue::Number(0.4)));
        assert_eq!(ratio.parse(&text("13"), &config), None, "leaving the field does not round what is stored");
        assert_eq!((field("auto_summarize").shown(&config), field("graph_enabled").shown(&config)), (Shown::On(false), Shown::On(true)));
        assert_eq!(field("memory_scope").parse(&text("global"), &config), Some(ConfigValue::Text("global".into())));
        assert_eq!(field("memory_scope").parse(&text("mars"), &config), None);
        assert_eq!(field("easy_model").shown(&config), text(""));
    }

    #[test]
    fn what_is_written() {
        assert_eq!([ConfigValue::Number(0.35), ConfigValue::Number(50.), ConfigValue::Bool(true)].map(|value| to_text(&value)), ["0.35", "50", "true"]);
        let defaults: Vec<_> = expert_defaults().collect();
        assert!(defaults.contains(&("wm_inject_min_relevance", ConfigValue::Number(super::super::RETRIEVAL_THRESHOLD))));
        assert!(!defaults.iter().any(|(key, _)| *key == "retrieval_top_k"), "it is no expert knob");
        let done = Consolidated { promoted: 1, pruned: 2, merged: Some(0), ..Default::default() };
        assert_eq!(changes(&done), [("memoryConsolidatePromoted", 1), ("memoryConsolidatePruned", 2)]);
    }
}
