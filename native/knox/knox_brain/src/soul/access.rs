// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a child agent may do with memory: read it.

const READS: [&str; 21] = [
    "recall",
    "read",
    "recent",
    "search",
    "build_context",
    "get_stats",
    "search_by_tag",
    "list_collections",
    "get_health_score",
    "get_audit_log",
    "list_checkpoints",
    "diff_checkpoint",
    "checkpoint_strategy_config",
    "search_entities",
    "explore_graph",
    "get_graph_stats",
    "list_sessions",
    "get_session",
    "search_backlogs",
    "get_session_topics",
    "find_related_sessions",
];

pub fn is_read_action(action: &str) -> bool {
    READS.contains(&action)
}

pub fn write_blocked_message(action: &str) -> String {
    format!("Memory action \"{action}\" writes the brain. This child agent may only recall, search, or build_context.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_recalls_and_does_not_store() {
        assert!(is_read_action("recall") && is_read_action("search_entities") && !is_read_action("store") && !is_read_action(""));
        assert_eq!(write_blocked_message("store"), "Memory action \"store\" writes the brain. This child agent may only recall, search, or build_context.");
    }
}
