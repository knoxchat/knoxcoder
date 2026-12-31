//! Every context key the `when` clauses of the default keybindings (all three platforms' tables) and the workbench
//! menus name is set somewhere in the port. A key nothing sets reads as undefined: a binding that needs it never
//! fires, and one that needs it negated (`!key`, `key != 'x'`) fires where upstream's would not. `UNSET` lists, by
//! area, the keys the port knowingly leaves unset, each because the feature that sets it upstream is not ported or
//! because unset reads as upstream's value in the port; the test also fails when one of them gets set or stops being
//! named, so the list only ever shrinks.
//!
//! "Set" is static: a key the running workbench's context has (every `config.*` key of the registered settings among
//! them), or a string literal equal to the key in the crate's non-test source outside the menu tables, or one of the
//! keys the source builds with `format!`. A key set only in some state (a focused view, a visible widget) has its
//! literal where the state's code sets it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use gpui::TestAppContext;
use serde_json::Value;

use crate::contextkey::Expr;
use crate::menus::{Entry, workbench_menus};
use crate::workbench::editor_groups::tests::workbench_with;

/// The keys named but knowingly unset, by area, each with why.
const UNSET: &[&str] = &[
    // Chat, agents and AI: the port has no chat (`workbench.contrib.chat`, inline chat, quick chat, chat editing,
    // agent sessions, voice, speech), so every key of theirs stays false as in a window without them.
    // `focusedCustomEditorIsEditable` belongs to custom editors, but only chat editing's bindings read it.
    "agentSessionChildCanArchive", "agentSessionHasMultipleSelected", "agentSessionIsArchived", "agentSessionIsChild",
    "agentSessionsViewerFocused", "agentsVoiceConnected", "agentsVoiceConnecting", "agentsVoiceEntitled",
    "agentsVoiceInitiatedHere", "aiSettingResultsAvailable", "chatAgentKind",
    "chatAttachmentResource", "chatCursorAtTop", "chatEditingSentRequest", "chatEdits.cursorInChangeRange",
    "chatEdits.hasEditorModifications", "chatEdits.isCurrentlyBeingModified", "chatEdits.isRequestInProgress",
    "chatFindInputFocused", "chatFindSupported", "chatFindWidgetFocused", "chatFindWidgetVisible",
    "chatHasCreatedSessionInAgentsWindow", "chatHasElicitationRequest", "chatHasQuestionCarousel",
    "chatHasToolConfirmation", "chatInAgentSessionProjection", "chatInputBlocked", "chatInputHasFocus",
    "chatInputHasSendableContent", "chatInputHasText", "chatInputInlineAttachmentActive", "chatIsEnabled",
    "chatIsReadonly", "chatLocation", "chatQuestionCarouselHasTerminal", "chatRemoteJobCreating",
    "chatSessionCurrentlyEditing", "chatSessionCurrentlyEditingInput", "chatSessionHasActiveRequest",
    "chatSessionHasSuggestedRequest",
    "chatSessionOptionsValid", "chatSessionRequestInProgress", "chatSessionSupportsRename", "chatSessionType",
    "chatSetupDisabledInWorkspace", "chatSetupHidden", "chatSpeechToTextConfigured", "chatSpeechToTextRecording",
    "chatTranscriptProgressActive", "chatViewNewChatsOpenInEditor", "config.notebook.experimental.cellChat",
    "editorDictation.inProgress", "focusedCustomEditorIsEditable", "hasAIResultProviderKey",
    "hasUndecidedChatEditingResource", "inChat", "inChatEditor", "inChatInput", "inChatQuestionCarousel", "inChatTip",
    "inChatTodoList", "inModelsEditor", "inModelsSearch", "inlineChatAffordanceVisible", "inlineChatFileBelongsToChat",
    "inlineChatFocused", "inlineChatHasEditsAgent", "inlineChatHasNotebookAgent", "inlineChatHasNotebookInline",
    "inlineChatOuterCursorPosition", "inlineChatPossible", "inlineChatVisible", "modelRouterFormChanged",
    "notebookChatAgentRegistered", "quickChatHasFocus", "scopedChatSynthesisInProgress", "scopedVoiceChatGettingReady",
    "scopedVoiceChatInProgress", "sessionWorkspaceEditorColorsVisible", "speechToTextInProgress",
    "terminalChatActiveRequest", "terminalChatAgentRegistered", "terminalChatFocus",
    "terminalChatResponseContainsCodeBlock", "terminalChatResponseContainsMultipleCodeBlocks", "terminalChatVisible",
    "textToSpeechInProgress", "voiceChatInProgress", "withinEditSessionDiff",
    // Their settings, which KnoxCoder does not have.
    "config.agents.voice.enabled", "config.agents.voice.showButton", "config.agents.voice.useBYOKVoiceModel",
    "config.chat.agent.enabled", "config.chat.appWindowScreenshots.enabled",
    "config.chat.requestQueuing.defaultAction", "config.dictation.showButton", "config.inlineChat.affordance",
    "config.inlineChat.askInChat",
    // The agents window's layout and mode: unset in a window without them upstream too ("Unset in windows without
    // layout modes"), where `!layoutMode` and `workbenchMode != 'agents'` hold as they do here.
    "layoutMode", "workbenchMode",
    // Next edit suggestions (inline edits and their preview editor), not ported.
    "inInlineEditsPreviewEditor", "inlineEditIsVisible", "inlineSuggestionAlternativeActionVisible",
    "tabShouldAcceptInlineEdit", "tabShouldJumpToInlineEdit",
    // The appearance customization widget's hex color input (VS Code 1.151's Escape binding), not ported.
    "appearanceCustomizationHexInputFocus",
    // The integrated browser editor (`workbench.contrib.browserView`), not ported.
    "browserCanGoBack", "browserCanGoForward", "browserElementSelectionMode", "browserFindWidgetFocused",
    "browserFindWidgetVisible", "browserFocused", "browserHasError", "browserHasUrl", "browserStorageScope",
    // Notebook editor gaps: output focus and collapse, cell-level focus of the cell's parts, multi-cursor and
    // multi-selection, the cursor navigation mode, the embedded diff editor of the notebook diff, the composite
    // editor flag of cell editors (its Format Cell is not ported; Format Document formats the cell meanwhile), the
    // cell's error diagnostics action.
    "inCompositeEditor", "isEmbeddedDiffEditor", "isNotebookMultiSelect", "notebookCellFocused",
    "notebookCellHasErrorDiagnostics", "notebookCellOutputIsCollapsed", "notebookCursorNavigationMode",
    "notebookMultiSelectCursorState", "notebookOutputFocused", "notebookOutputInputFocused",
    // Testing: the result peek takes no focus of its own; Escape closes it through `testing.isPeekVisible`.
    "testing.isInPeek",
    // Terminal: the tabs list takes no keyboard focus; contributed web extension profiles are a web feature; the
    // rerun of a task terminal is not ported.
    "taskTerminalActive", "terminalTabsFocus", "terminalTabsSingularSelection", "terminalWebExtensionContributedProfile",
    // Debug: the Breakpoints view's focus and its inline edit box, step into targets.
    "breakpointInputFocused", "breakpointsFocused", "stepIntoTargetsSupported",
    // Accessibility: the accessible view's code blocks and go to symbol, widget navigation.
    "accessibleViewContainsCodeBlocks", "accessibleViewGoToSymbolSupported", "accessibleViewInCodeBlock",
    "navigableContainerFocused",
    // Suggest: tab completion (`editor.tabCompletion`) and the focusable details pane.
    "atEndOfWord", "hasOtherSuggestions", "suggestWidgetDetailsFocused",
    // Remote: the ports view and the local file dialogs of a remote window.
    "remoteFileDialogVisible", "tunnelCloseable", "tunnelType", "tunnelViewFocus", "tunnelViewMultiSelection",
    // Editor parts: the modal part's navigation, split in group, moved code in the diff editor, the image carousel's
    // mark up, the issue reporter.
    "activeEditorCanSplitInGroup", "comparingMovedCode", "editorPartModalNavigation", "imageCarouselMarkingUp",
    "issueReporterOpen", "sideBySideEditorActive",
    // Lists: trees have no sticky scroll, so its focus is false as unset reads.
    "treestickyScrollFocused",
    // Open Editors selects one row (`listDoubleSelection` is false), so Compare Selected waits for multi-selection.
    "openEditorsSelectedFileOrUntitled",
    // Set where the source cannot spell them: a webview page's `data-vscode-context` (webview_panels.rs), the
    // built-in emmet extension's setting (registered with its manifest, which the test workbench does not load).
    "config.emmet.triggerExpansionOnTab", "preventDefaultContextMenuItems",
    // Unset reads as upstream's value here: a built product is no development build, a desktop window no iOS one,
    // upstream never sets `inSettingsJSONEditor` (preferences.ts declares it only) nor `neverMatch` (a clause that
    // must never hold).
    "inSettingsJSONEditor", "isDevelopment", "isIOS", "neverMatch",
];

/// The source files whose literals are no keys the port sets: this test and the command coverage test.
const NOT_SETTERS: &[&str] = &["context_key_coverage.rs", "command_coverage.rs"];

/// Each key `expr` names, `true` where it reads negated.
fn expr_keys(expr: &Expr, out: &mut BTreeMap<String, bool>) {
    let mut add = |key: &str, negated: bool| *out.entry(key.to_string()).or_default() |= negated;
    match expr {
        Expr::False | Expr::True => {}
        Expr::Defined(key) | Expr::Equals(key, _) | Expr::Regex(key, _) | Expr::Greater(key, _) | Expr::GreaterEquals(key, _) | Expr::Smaller(key, _) | Expr::SmallerEquals(key, _) => add(key, false),
        Expr::Not(key) | Expr::NotEquals(key, _) | Expr::NotRegex(key, _) => add(key, true),
        Expr::In(key, values) => {
            add(key, false);
            add(values, false);
        }
        Expr::NotIn(key, values) => {
            add(key, true);
            add(values, false);
        }
        Expr::And(terms, _) | Expr::Or(terms, _) => terms.iter().for_each(|term| expr_keys(term, out)),
    }
}

/// Each key the three default tables' and the workbench menus' clauses name: whether some clause reads it negated,
/// and where it is named.
fn named_keys() -> BTreeMap<String, (bool, BTreeSet<String>)> {
    let tables = [
        ("linux", include_str!("../keybindings/default-linux.json")),
        ("macos", include_str!("../keybindings/default-macos.json")),
        ("win", include_str!("../keybindings/default-win.json")),
    ];
    let mut named: BTreeMap<String, (bool, BTreeSet<String>)> = BTreeMap::new();
    let mut add = |expr: Option<&Expr>, source: &str| {
        let mut keys = BTreeMap::new();
        if let Some(expr) = expr {
            expr_keys(expr, &mut keys);
        }
        for (key, negated) in keys {
            let entry = named.entry(key).or_default();
            entry.0 |= negated;
            entry.1.insert(source.to_string());
        }
    };
    for (os, table) in tables {
        let rules: Vec<Value> = serde_json::from_str(table).unwrap();
        for rule in &rules {
            let command = rule["command"].as_str().unwrap_or_default();
            // A `-id` rule removes a binding; its clause matches nothing to run.
            if command.starts_with('-') {
                continue;
            }
            if let Some(when) = rule["when"].as_str() {
                add(Expr::deserialize(when).as_ref(), &format!("{command} [{os}]"));
            }
        }
    }
    for item in workbench_menus() {
        let source = match &item.entry {
            Entry::Command { id, .. } => format!("{id} [menu]"),
            Entry::Submenu { submenu, .. } => format!("{submenu:?} [menu]"),
        };
        add(item.when.as_ref(), &source);
        match &item.entry {
            Entry::Command { precondition, toggled, alt, .. } => {
                add(precondition.as_ref(), &source);
                add(toggled.as_ref().map(|toggled| &toggled.condition), &source);
                add(alt.as_ref().and_then(|alt| alt.precondition.as_ref()), &source);
            }
            Entry::Submenu { toggled, .. } => add(toggled.as_ref(), &source),
        }
    }
    named
}

/// The text of `file` the port runs: without its inline test module, and for menus.rs without the tables of
/// `when` clauses (from `WORKBENCH_MENUS` to `build_workbench_menus`).
fn runtime_source(file: &Path) -> String {
    let mut text = std::fs::read_to_string(file).unwrap();
    if let Some(start) = text.find("#[cfg(test)]\nmod tests {") {
        text.truncate(start);
    }
    if file.ends_with("src/menus.rs") {
        let start = text.find("const WORKBENCH_MENUS").expect("menus.rs has the table");
        let end = text.find("fn build_workbench_menus").expect("menus.rs builds the menus");
        text.replace_range(start..end, "");
    }
    text
}

/// The string literals of the crate's non-test source that could be keys: `"..."` of key characters only.
fn source_literals(dir: &Path, out: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                source_literals(&path, out);
            }
            continue;
        }
        if !name.ends_with(".rs") || name == "tests.rs" || NOT_SETTERS.contains(&name.as_str()) {
            continue;
        }
        let text = runtime_source(&path);
        let bytes = text.as_bytes();
        let key_char = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-:/".contains(&byte);
        let mut index = 0;
        while let Some(offset) = text[index..].find('"') {
            let start = index + offset + 1;
            let end = start + bytes[start..].iter().take_while(|byte| key_char(**byte)).count();
            // A literal given to `Expr::deserialize` is a clause, not a key being set.
            let clause = text[..start - 1].ends_with("deserialize(");
            if end > start && bytes.get(end) == Some(&b'"') && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') && !clause {
                out.insert(text[start..end].to_string());
            }
            index = start;
        }
    }
}

/// The keys the source builds with `format!` (view_containers.rs, scm_actions.rs, output_actions.rs).
fn formatted(key: &str) -> bool {
    let between = |prefix: &str, suffix: &str| key.len() > prefix.len() + suffix.len() && key.starts_with(prefix) && key.ends_with(suffix);
    between("viewContainer.", ".enabled") || between("", ".active") || between("scmRepositoryVisible:", "") || between("output.filter.", "")
}

#[gpui::test]
fn every_context_key_a_default_key_or_a_menu_names_is_set(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = workbench_with("context-key-coverage", &[], cx);
    let mut set: BTreeSet<String> = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window).iter().map(|(key, _)| key.clone()).collect());
    source_literals(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut set);
    let is_set = |key: &str| set.contains(key) || formatted(key);
    let named = named_keys();
    let allowed: BTreeSet<&str> = UNSET.iter().copied().collect();
    let unset: Vec<String> = named
        .iter()
        .filter(|(key, _)| !is_set(key) && !allowed.contains(key.as_str()))
        .map(|(key, (negated, sources))| {
            let shown: Vec<&str> = sources.iter().take(3).map(String::as_str).collect();
            format!("unset: {}{key} [{}]", if *negated { "!" } else { "" }, shown.join(", "))
        })
        .collect();
    let stale: Vec<&str> = allowed.iter().copied().filter(|key| is_set(key) || !named.contains_key(*key)).collect();
    assert!(unset.is_empty(), "{} named context keys are set nowhere (! = read negated):\n{}", unset.len(), unset.join("\n"));
    assert!(stale.is_empty(), "UNSET lists keys that are set now, or that nothing names any more: {stale:?}");
}
