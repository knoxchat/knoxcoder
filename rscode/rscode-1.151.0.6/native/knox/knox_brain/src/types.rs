// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The shapes of the brain: its rows, what the store takes in, and what it answers.
//!
//! The Memory page and exports read these field by field, so the names are those of the tables.

mod attribution;
mod inputs;
mod results;
mod rows;

pub use attribution::*;
pub use inputs::*;
pub use results::*;
pub use rows::*;

/// A closed set of strings in the database. A row may hold a word this version does not know (an import, a newer window):
/// it reads as the fallback, so one odd row cannot hide the others.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal),+ $(,)? } else $fallback:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($(#[$doc])* $variant),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }

            pub fn parse_or_default(text: &str) -> Self {
                Self::parse(text).unwrap_or_default()
            }
        }

        impl Default for $name {
            fn default() -> Self { Self::$fallback }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> { serializer.serialize_str(self.as_str()) }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Ok(Self::parse_or_default(&<std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(deserializer)?))
            }
        }

        impl rusqlite::types::FromSql for $name {
            fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                value.as_str().map(Self::parse_or_default)
            }
        }

        impl rusqlite::types::ToSql for $name {
            fn to_sql(&self, assign: rusqlite::types::Assign) -> rusqlite::Result<()> { self.as_str().to_sql(assign) }
        }
    };
}
pub(crate) use text_enum;

text_enum! {
    /// Where a memory is in its life: a tier follows from retrievability and Value (MEM-15), not from a clock.
    MemoryTier { Active = "active", Hot = "hot", Warm = "warm", Cold = "cold", Frozen = "frozen" } else Hot
}

text_enum! {
    EpisodicType {
        UserMessage = "user_message", AssistantMessage = "assistant_message", ToolCall = "tool_call", ToolResult = "tool_result", System = "system",
    } else System
}

text_enum! {
    SemanticCategory {
        Fact = "fact", Preference = "preference", Decision = "decision", Summary = "summary", Insight = "insight",
        CodePattern = "code_pattern", ErrorFix = "error_fix", ProjectContext = "project_context", Workflow = "workflow",
    } else Fact
}

text_enum! {
    EmotionalValence {
        Positive = "positive", Negative = "negative", Neutral = "neutral", Surprise = "surprise", Urgency = "urgency", Curiosity = "curiosity",
    } else Neutral
}

text_enum! {
    /// The two tables that hold memories.
    MemoryKind { Semantic = "semantic", Episodic = "episodic" } else Semantic
}

impl MemoryKind {
    pub const fn table(self) -> &'static str {
        match self {
            Self::Semantic => "brain_semantic",
            Self::Episodic => "brain_episodic",
        }
    }
}

text_enum! {
    /// What a tag or a collection item points at.
    TaggedType { Semantic = "semantic", Episodic = "episodic", Entity = "entity", Procedure = "procedure" } else Semantic
}

text_enum! {
    /// How much of memory enters a prompt.
    MemoryMode { Full = "full", Summarized = "summarized", Selective = "selective" } else Summarized
}

text_enum! {
    MemoryScope { Project = "project", Global = "global" } else Global
}

text_enum! {
    SummaryDetail { Brief = "brief", Detailed = "detailed" } else Detailed
}
