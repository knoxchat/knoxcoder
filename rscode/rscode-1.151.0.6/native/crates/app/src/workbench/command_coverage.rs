//! Every command id the default keybindings (all three platforms' tables) and the workbench menus name has a
//! handler in the command registry once the workbench is up. A key or a menu item whose command nobody registered
//! does nothing, without an error the user sees: Ctrl+PageDown was such a key. `MISSING` lists, by area, the ids
//! whose whole feature the port does not have yet; the test also fails when one of them gets registered, so the
//! list only ever shrinks.

use std::collections::{BTreeMap, BTreeSet};

use gpui::TestAppContext;
use serde_json::Value;

use crate::menus::{Entry, workbench_menus};

/// The ids named but knowingly without a handler, by area, each with the feature it waits for. An id leaves the list
/// in the change that registers it.
const MISSING: &[&str] = &[
    // Chat, agents and AI: the port has no chat (`workbench.contrib.chat`, inline chat, quick chat, chat editing,
    // agent sessions, voice); each id needs the chat service with its views and widgets.
    "agentSession.archive", "agentSession.exitAgentSessionProjection", "agentSession.markRead",
    "agentSession.markUnread", "agentSession.rename", "agentSession.unarchive", "agentsVoice.cancelActiveRequest",
    "agentsVoice.disconnect", "agentsVoice.startVoiceInChat", "agentsVoice.toggleMute",
    "chat.action.focus", "chat.inlineResourceAnchor.copyResource", "chat.inlineResourceAnchor.openToSide",
    "chat.models.action.clearSearchResults", "chatEditing.acceptAllFiles", "chatEditing.discardAllFiles",
    "chatEditor.action.accept", "chatEditor.action.acceptAllEdits", "chatEditor.action.acceptHunk",
    "chatEditor.action.navigateNext", "chatEditor.action.navigatePrevious", "chatEditor.action.reject",
    "chatEditor.action.showAccessibleDiffView", "chatEditor.action.toggleDiff", "chatEditor.action.undoHunk",
    "imageCarousel.cancelMarkUp", "inlineChat.askInChat", "inlineChat.dismissEditorAffordance", "inlineChat.focus",
    "inlineChat.start", "inlineChat2.cancel", "inlineChat2.close", "inlineChat2.keep", "modelRouterForm.keepChanges",
    "notebook.cell.chat.start", "search.action.searchWithAI", "sessions.workspaceEditor.hideColors",
    "settings.action.toggleAiSearch", "workbench.action.browser.addElementCommentToChat",
    "workbench.action.browser.addElementToChat", "workbench.action.chat.acceptElicitation",
    "workbench.action.chat.acceptTool", "workbench.action.chat.applyInEditor",
    "workbench.action.chat.attachAppWindowScreenshot", "workbench.action.chat.attachContext",
    "workbench.action.chat.cancel", "workbench.action.chat.cancelSpeechToText",
    "workbench.action.chat.dismissSuggestedRequest", "workbench.action.chat.editRequests",
    "workbench.action.chat.find", "workbench.action.chat.findNext", "workbench.action.chat.findPrevious",
    "workbench.action.chat.focusConfirmation", "workbench.action.chat.focusInput",
    "workbench.action.chat.focusQuestionCarousel", "workbench.action.chat.focusQuestionCarouselTerminal",
    "workbench.action.chat.focusTip", "workbench.action.chat.focusTodosView", "workbench.action.chat.hideFind",
    "workbench.action.chat.holdToVoiceChatInChatView", "workbench.action.chat.insertCodeBlock",
    "workbench.action.chat.newChat", "workbench.action.chat.nextCodeBlock", "workbench.action.chat.nextFileTree",
    "workbench.action.chat.nextQuestion", "workbench.action.chat.nextUserPrompt", "workbench.action.chat.open",
    "workbench.action.chat.openInlineAttachment", "workbench.action.chat.openModePicker",
    "workbench.action.chat.openModelPicker", "workbench.action.chat.openSessionInEditorGroup",
    "workbench.action.chat.openSessionInNewEditorGroup", "workbench.action.chat.openagent",
    "workbench.action.chat.previousCodeBlock", "workbench.action.chat.previousFileTree",
    "workbench.action.chat.previousQuestion", "workbench.action.chat.previousUserPrompt",
    "workbench.action.chat.queueMessage", "workbench.action.chat.restoreCheckpoint",
    "workbench.action.chat.run-in-new-chat.prompt.current", "workbench.action.chat.run.prompt",
    "workbench.action.chat.run.prompt.current", "workbench.action.chat.runInTerminal",
    "workbench.action.chat.sendToNewChat", "workbench.action.chat.showUpdateRequired",
    "workbench.action.chat.skipTool", "workbench.action.chat.startVoiceChat",
    "workbench.action.chat.steerWithMessage", "workbench.action.chat.stopListening",
    "workbench.action.chat.stopListeningAndSubmit", "workbench.action.chat.stopReadChatItemAloud",
    "workbench.action.chat.submit", "workbench.action.chat.submitWithCodebase",
    "workbench.action.chat.submitWithoutDispatching", "workbench.action.chat.takeSuggestedRequestIntoInput",
    "workbench.action.chat.toggleFindCaseSensitive",
    "workbench.action.chat.toggleFindRegex", "workbench.action.chat.toggleFindWholeWord",
    "workbench.action.chat.toggleSpeechToText", "workbench.action.chat.toggleThinkingContentAccessibleView",
    "workbench.action.chat.undoEdits", "workbench.action.chat.voiceInputMode.holdToTalk",
    "workbench.action.editorDictation.start", "workbench.action.openAgentsWindow", "workbench.action.openChat",
    "workbench.action.quickchat.toggle", "workbench.action.speech.stopReadAloud",
    "workbench.action.terminal.chat.close", "workbench.action.terminal.chat.focusMostRecentChatTerminalOutput",
    "workbench.action.terminal.chat.insertCommand", "workbench.action.terminal.chat.insertFirstCommand",
    "workbench.action.terminal.chat.rerunRequest", "workbench.action.terminal.chat.runCommand",
    "workbench.action.terminal.chat.runFirstCommand", "workbench.action.terminal.chat.start",
    "workbench.chat.action.focusLastFocused", "workbench.edit.chat.cancel", "workbench.panel.chat",
    // The integrated browser editor (`workbench.contrib.browserView`), not ported.
    "workbench.action.browser.findNext", "workbench.action.browser.findPrevious",
    "workbench.action.browser.focusUrlInput", "workbench.action.browser.goBack", "workbench.action.browser.goForward",
    "workbench.action.browser.hardReload", "workbench.action.browser.hideFind", "workbench.action.browser.newTab",
    "workbench.action.browser.openOrList", "workbench.action.browser.quickOpen", "workbench.action.browser.reload",
    "workbench.action.browser.resetZoom", "workbench.action.browser.showFind", "workbench.action.browser.showHistory",
    "workbench.action.browser.stopElementSelection", "workbench.action.browser.toggleDevTools",
    "workbench.action.browser.toggleFavorite", "workbench.action.browser.zoomIn", "workbench.action.browser.zoomOut",
    // Notebook editor gaps: cell output focus, page moves and multi-cursor inside cells, execute and insert,
    // format, diff actions (notebook contributions not ported).
    "noteMultiCursor.deleteLeft", "noteMultiCursor.deleteRight", "noteMultiCursor.exit",
    "notebook.addFindMatchToSelection", "notebook.cell.collapseCellInput", "notebook.cell.collapseCellOutput",
    "notebook.cell.copyUp", "notebook.cell.cursorPageDown", "notebook.cell.cursorPageDownSelect",
    "notebook.cell.cursorPageUp", "notebook.cell.cursorPageUpSelect", "notebook.cell.detectLanguage",
    "notebook.cell.executeAndInsertBelow", "notebook.cell.executeAndSelectBelow", "notebook.cell.expandCellInput",
    "notebook.cell.expandCellOutput", "notebook.cell.focusInOutput", "notebook.cell.focusOutOutput",
    "notebook.cell.nullAction", "notebook.cell.openFailureActions", "notebook.cell.output.selectAll",
    "notebook.cell.pasteAbove", "notebook.cell.toggleOutputScrolling", "notebook.centerActiveCell",
    "notebook.commentSelectedCells", "notebook.diff.action.next", "notebook.diff.action.previous", "notebook.format",
    "notebook.formatCell", "notebook.selectAllFindMatches",
    // Testing: the results peek (messages, history, output), rerun and debug of failed tests, last-run coverage,
    // inline output.
    "testing.coverageLastRun", "testing.debugFailTests", "testing.goToNextMessage", "testing.goToPreviousMessage",
    "testing.openOutputPeek", "testing.reRunFailTests", "testing.toggleInlineTestOutput",
    "testing.toggleTestingPeekHistory",
    // Terminal contributions not ported: pane resize, tabs list and hover focus, detected links picker, search
    // workspace, select to command, suggest explain mode.
    "terminalSuggestToggleExplainMode",
    "workbench.action.terminal.focusHover", "workbench.action.terminal.focusTabs",
    "workbench.action.terminal.openDetectedLink",
    "workbench.action.terminal.resizePaneDown", "workbench.action.terminal.resizePaneLeft",
    "workbench.action.terminal.resizePaneRight", "workbench.action.terminal.resizePaneUp",
    "workbench.action.terminal.searchWorkspace", "workbench.action.terminal.selectToNextCommand",
    "workbench.action.terminal.selectToPreviousCommand",
    // Debug: the breakpoints view keys, REPL console switching, the step-into-targets picker.
    "debug.openBreakpointToSide", "debug.removeBreakpoint", "debug.toggleBreakpoint",
    "workbench.action.debug.nextConsole", "workbench.action.debug.prevConsole", "workbench.action.debug.stepIntoTarget",
    // Accessibility: accessible view actions, the accessible diff viewer (F7 in a diff editor), widget navigation.
    "editor.action.accessibleDiffViewer.next", "editor.action.accessibleDiffViewer.prev",
    "editor.action.accessibleViewAcceptInlineCompletion", "editor.action.accessibleViewGoToSymbol",
    "editor.action.accessibleViewNextCodeBlock", "editor.action.accessibleViewPreviousCodeBlock",
    "widgetNavigation.focusNext", "widgetNavigation.focusPrevious",
    // Suggest widget: tab completion (`editor.tabCompletion`), focusing the details, copy, explain mode.
    "insertBestCompletion", "insertNextSuggestion", "insertPrevSuggestion", "suggestWidgetCopy", "toggleExplainMode",
    "toggleSuggestionFocus",
    // Next edit suggestions: jump to the edit and its alternative action.
    "editor.action.inlineSuggest.commitAlternativeAction", "editor.action.inlineSuggest.jump",
    // Remote and web: the port opens local `file` workspaces only (ports view, remote menu, local file dialogs of
    // a remote window, the web's open folder via workspace).
    "remote.tunnel.closeInline", "remote.tunnel.copyAddressInline", "remote.tunnel.label",
    "workbench.action.files.openFolderViaWorkspace", "workbench.action.files.openLocalFile",
    "workbench.action.files.openLocalFileFolder", "workbench.action.files.openLocalFolder",
    "workbench.action.files.saveLocalFile", "workbench.action.remote.showMenu",
    // Window: UI zoom (`window.zoomLevel`, a GPUI scale for the whole window), developer tools (there is no DOM),
    // the issue reporter's recording.
    "workbench.action.issueReporter.captureScreenshot", "workbench.action.issueReporter.toggleRecording",
    "workbench.action.toggleDevTools", "workbench.action.zoomIn", "workbench.action.zoomOut",
    "workbench.action.zoomReset",
    // macOS and Windows native Copy/Cut/Paste (electron's `webContents`); the editor's clipboard actions are
    // bound on every platform.
    "execCopy", "execCut", "execPaste",
    // Split Editor in Group: the side by side editor exists for the default settings only; any editor's needs a
    // side by side input of itself and the `activeEditorCanSplitInGroup` and `sideBySideEditorActive` keys.
    "workbench.action.joinEditorInGroup", "workbench.action.splitEditorInGroup",
    // The modal editor part's navigation between its editors.
    "workbench.action.navigateModalEditorNext", "workbench.action.navigateModalEditorPrevious",
    // Moving the focused view with the keyboard (`moveFocusedView`).
    "views.moveViewDown", "views.moveViewLeft", "views.moveViewRight", "views.moveViewUp",
    // Lists: sticky scroll of trees, the REPL's find input.
    "list.find.replInputFocus", "list.stickyScroll.collapse", "list.stickyScrollselect",
    "list.stickyScrolltoggleExpand",
    // Search: add cursors at the search results (Ctrl+Shift+L in the search view).
    "addCursorsAtSearchResults",
    // Others: moved code in the diff editor, the refactor preview's check, the quick input's hover toggle, find
    // in the extension editor, rerun of the active terminal's task.
    "diffEditor.exitCompareMove", "editor.action.extensioneditor.findNext",
    "editor.action.extensioneditor.findPrevious", "editor.action.extensioneditor.showfind", "quickInput.toggleHover",
    "refactorPreview.toggleCheckedState",
    "workbench.action.tasks.rerunForActiveTerminal",
];

/// Each id the three default tables and the workbench menus name, with where it is named.
fn named_commands() -> BTreeMap<String, BTreeSet<&'static str>> {
    let tables = [
        ("linux", include_str!("../keybindings/default-linux.json")),
        ("macos", include_str!("../keybindings/default-macos.json")),
        ("win", include_str!("../keybindings/default-win.json")),
    ];
    let mut named: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for (os, table) in tables {
        let rules: Vec<Value> = serde_json::from_str(table).unwrap();
        for command in rules.iter().filter_map(|rule| rule["command"].as_str()) {
            // terminal.clipboard.contribution.ts registers Paste Selection only on Linux.
            if !cfg!(target_os = "linux") && os == "linux" && command == "workbench.action.terminal.pasteSelection" {
                continue;
            }
            // A `-id` rule removes a binding; it runs nothing.
            if !command.is_empty() && !command.starts_with('-') {
                named.entry(command.to_string()).or_default().insert(os);
            }
        }
    }
    for item in workbench_menus() {
        if let Entry::Command { id, alt, .. } = item.entry {
            named.entry(id).or_default().insert("menu");
            if let Some(alt) = alt {
                named.entry(alt.id).or_default().insert("menu");
            }
        }
    }
    named
}

#[gpui::test]
fn every_command_a_default_key_or_a_menu_names_is_registered(cx: &mut TestAppContext) {
    // Registering update actions requires the global AppState supplied by the update fixture.
    let (workbench, cx) = super::update::tests::workbench(cx);
    // main.rs registers these after `Workbench::new`, for every window.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.register_update_actions(window, cx);
        workbench.start_tasks();
    });
    let registered: BTreeSet<String> = workbench.read_with(cx, |workbench, _| workbench.commands.ids().map(str::to_string).collect());
    let named = named_commands();
    let allowed: BTreeSet<&str> = MISSING.iter().copied().collect();
    let unregistered: Vec<String> = named
        .iter()
        .filter(|(id, _)| !registered.contains(*id) && !allowed.contains(id.as_str()))
        .map(|(id, sources)| format!("missing: {id} [{}]", sources.iter().copied().collect::<Vec<_>>().join(",")))
        .collect();
    let stale: Vec<&str> = allowed.iter().copied().filter(|id| registered.contains(*id) || !named.contains_key(*id)).collect();
    assert!(unregistered.is_empty(), "{} named commands have no handler:\n{}", unregistered.len(), unregistered.join("\n"));
    assert!(stale.is_empty(), "MISSING lists ids that are registered now, or that nothing names any more: {stale:?}");
}
