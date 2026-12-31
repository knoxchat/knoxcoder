// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The ids and groups of the settings Knox adds to the editor.
//!
//! The ids are frozen (KN-382): the settings a person syncs, and their own keybindings, name them.

pub const SECTION: &str = "knoxchat";
pub const CHECKPOINTS_SECTION: &str = "knox.checkpoints";

/// Settings that people change, `knoxchat.` first.
pub const SETTING_IDS: &[&str] = &[
    "knoxchat.showInlineTip",
    "knoxchat.enableInlineCompletions",
    "knoxchat.inlineCompletionModel",
    "knoxchat.disableQuickFix",
    "knoxchat.enableQuickActions",
    "knoxchat.editAssist.codeLens",
    "knoxchat.editAssist.nextEdit",
    "knoxchat.enablePostEditVerification",
    "knoxchat.agentProfile",
    "knoxchat.jev.enabled",
    "knoxchat.jev.model",
    "knoxchat.jev.showStatusBar",
    "knoxchat.memoryBrain.maxBytes",
    "knoxchat.memoryBrain.enabled",
    "knoxchat.memoryBrain.workspaceEnabled",
    "knoxchat.recipes.enabled",
    "knoxchat.recipes.autoReplay",
    "knoxchat.selfImprove.enabled",
    "knoxchat.org.enabled",
    "knoxchat.org.preset",
    "knoxchat.org.gitHosted",
    "knoxchat.org.recipeReplay",
    "knoxchat.networkMode",
    "knoxchat.networkAllowlist",
    "knoxchat.compatInstructions",
    "knoxchat.fallbackModel",
    "knoxchat.deferTools",
    "knoxchat.enableCompositeTools",
    "knoxchat.permissionDefault",
    "knoxchat.verifyCommand",
    "knoxchat.verifyMode",
    "knoxchat.verifyMaxIterations",
    "knoxchat.enableShadowPreview",
    "knoxchat.shadowPreviewLargeFiles",
    "knox.checkpoints.maxCheckpoints",
    "knox.checkpoints.retentionDays",
    "knox.checkpoints.maxStorageBytes",
    "knox.checkpoints.maxFilesPerCheckpoint",
    "knox.checkpoints.maxFileSizeBytes",
    "knox.checkpoints.captureBinaryFiles",
    "knox.checkpoints.enableCompression",
    "knox.checkpoints.encryptAtRest",
    "knox.checkpoints.trackedExtensions",
    "knox.checkpoints.autoCleanup",
    "knox.checkpoints.cleanupIntervalHours",
    "knox.checkpoints.enableAutoCheckpoints",
    "knox.checkpoints.autoStashOnCheckout",
    "knox.checkpoints.auto.enabled",
    "knox.checkpoints.auto.minIntervalMs",
    "knox.checkpoints.auto.maxIntervalMs",
    "knox.checkpoints.auto.fileChangeThreshold",
    "knox.checkpoints.auto.checkpointBeforeRisky",
    "knox.checkpoints.auto.maxUndoStack",
    "knox.checkpoints.auto.showNotifications",
    "knox.checkpoints.auto.debounceMs",
    "knox.checkpoints.smart.enabled",
    "knox.checkpoints.smart.agentModeOnly",
    "knox.checkpoints.smart.maxTrackedFiles",
    "knox.checkpoints.smart.maxMemoryUsageMB",
    "knox.checkpoints.smart.maxFileSizeKB",
    "knox.checkpoints.smart.verboseLogging",
    "knox.checkpoints.smart.enableMetrics",
    "knox.checkpoints.inlineDiff.enabled",
    "knox.checkpoints.inlineDiff.showLineDecorations",
    "knox.checkpoints.inlineDiff.showGutterIcons",
    "knox.checkpoints.inlineDiff.showHoverPreviews",
    "knox.checkpoints.inlineDiff.showCodeLens",
    "knox.checkpoints.inlineDiff.highlightWordChanges",
    "knox.checkpoints.blame",
];

/// Settings that do nothing any more. They stay known, so that an old `settings.json` has no errors.
pub const REMOVED_SETTING_IDS: &[&str] = &["knoxchat.sandbox", "knoxchat.sharedLoop", "knoxchat.trustedGitRemotes", "knox.checkpoints.smart.maxCheckpoints"];

/// Commands with a default key.
pub const KEYBINDING_COMMANDS: &[&str] = &[
    "knoxchat.focusKnoxInput",
    "knoxchat.focusKnoxInputWithoutClear",
    "knoxchat.acceptDiff",
    "knoxchat.rejectDiff",
    "knoxchat.acceptVerticalDiffBlock",
    "knoxchat.rejectVerticalDiffBlock",
    "knoxchat.focusEdit",
    "knoxchat.focusEditWithoutClear",
    "knoxchat.exitEditMode",
    "knoxchat.debugTerminal",
    "knoxchat.applyCodeFromChat",
    "knox.checkpoints.create",
    "knox.checkpoints.undo",
    "knox.checkpoints.redo",
    "knox.checkpoints.list",
    "knox.checkpoints.fileHistory",
];

/// A page of the settings picker (`knox.openSettings`).
#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Beginnings of the ids in the group.
    prefixes: &'static [&'static str],
}

/// The first group that has an id takes it.
pub const GROUPS: &[Group] = &[
    Group {
        id: "assist",
        label: "Editor assist",
        description: "Inline tips, completions, quick actions, CodeLens edits",
        prefixes: &[
            "knoxchat.showInlineTip",
            "knoxchat.enableInlineCompletions",
            "knoxchat.inlineCompletionModel",
            "knoxchat.disableQuickFix",
            "knoxchat.enableQuickActions",
            "knoxchat.editAssist.",
            "knoxchat.enableShadowPreview",
            "knoxchat.shadowPreviewLargeFiles",
        ],
    },
    Group {
        id: "agent",
        label: "Agent and models",
        description: "Profile, harness judgments, fallback model, tool loading",
        prefixes: &[
            "knoxchat.agentProfile",
            "knoxchat.jev.",
            "knoxchat.fallbackModel",
            "knoxchat.deferTools",
            "knoxchat.enableCompositeTools",
            "knoxchat.permissionDefault",
        ],
    },
    Group {
        id: "verify",
        label: "Verification",
        description: "Post-edit checks and verify loop",
        prefixes: &["knoxchat.enablePostEditVerification", "knoxchat.verify"],
    },
    Group {
        id: "memory",
        label: "Memory and instructions",
        description: "Memory Brain, verified recipes, self-improvement, and instruction file compatibility",
        prefixes: &["knoxchat.memoryBrain.", "knoxchat.recipes.", "knoxchat.selfImprove.", "knoxchat.compatInstructions"],
    },
    Group {
        id: "department",
        label: "Department",
        description: "Experimental multi-role Knox Department: standing roles, tickets, review, merge queue",
        prefixes: &["knoxchat.org."],
    },
    Group { id: "network", label: "Network and privacy", description: "Network mode and allowlist", prefixes: &["knoxchat.network"] },
    Group { id: "checkpoints", label: "Checkpoints", description: "Storage, retention, automatic checkpoints, inline diff", prefixes: &["knox.checkpoints."] },
    Group {
        id: "deprecated",
        label: "Deprecated",
        description: "Removed keys kept so old settings.json still loads; they are ignored",
        prefixes: &["knoxchat.sandbox", "knoxchat.sharedLoop", "knoxchat.trustedGitRemotes"],
    },
];

/// For settings that no group has.
const OTHER: Group = Group { id: "other", label: "Other", description: "Ungrouped", prefixes: &[] };

pub fn group_of(id: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|group| group.prefixes.iter().any(|prefix| id.starts_with(prefix)))
}

/// The groups that have settings, with their ids in the order given.
pub fn group<'a>(ids: &[&'a str]) -> Vec<(&'static Group, Vec<&'a str>)> {
    let of = |group: &Group| ids.iter().copied().filter(|id| group_of(id).unwrap_or(&OTHER) == group).collect();
    GROUPS.iter().chain([&OTHER]).map(|group| (group, of(group))).filter(|(_, ids): &(_, Vec<_>)| !ids.is_empty()).collect()
}

/// What to type into the settings editor to see just these settings.
pub fn search_query(ids: &[&str]) -> String {
    format!("@id:{}", ids.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeSet;

    fn manifest() -> Value {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../extensions/builtin/knox/package.json");
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    fn is_own(id: &str) -> bool {
        id.starts_with("knoxchat.") || id.starts_with("knox.checkpoints.")
    }

    #[test]
    fn the_manifest_has_the_frozen_ids() {
        let manifest = manifest();
        let configuration = &manifest["contributes"]["configuration"];
        let groups = configuration.as_array().map_or(std::slice::from_ref(configuration), Vec::as_slice);
        let settings = groups.iter().filter_map(|group| group["properties"].as_object()).flat_map(|settings| settings.keys());
        let settings: BTreeSet<&str> = settings.map(String::as_str).filter(|id| is_own(id)).collect();
        assert_eq!(settings, SETTING_IDS.iter().chain(REMOVED_SETTING_IDS).copied().collect());
        assert_eq!((SETTING_IDS.len(), REMOVED_SETTING_IDS.len()), (34 + 35, 4));

        let keybindings = manifest["contributes"]["keybindings"].as_array().unwrap();
        let commands: BTreeSet<&str> = keybindings.iter().filter_map(|key| key["command"].as_str()).filter(|id| is_own(id)).collect();
        assert_eq!(commands, KEYBINDING_COMMANDS.iter().copied().collect());
    }

    #[test]
    fn every_setting_has_a_group() {
        let ids: Vec<&str> = SETTING_IDS.iter().chain(REMOVED_SETTING_IDS).copied().collect();
        let grouped = group(&ids);
        assert_eq!(grouped.iter().map(|(_, ids)| ids.len()).sum::<usize>(), ids.len());
        assert!(grouped.iter().all(|(group, _)| group.id != "other"));
        let others: Vec<&str> = group(&["knoxchat.zzz", "knox.checkpoints.autoCleanup"]).iter().map(|(group, _)| group.id).collect();
        assert_eq!(others, ["checkpoints", "other"]);
        assert_eq!(search_query(&["a.b", "c.d"]), "@id:a.b,c.d");
    }
}
