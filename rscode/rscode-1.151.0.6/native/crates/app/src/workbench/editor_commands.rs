//! The editor commands in the command registry under their upstream ids (coreCommands.ts,
//! linesOperations.ts, clipboard.ts, multicursor.ts, folding.ts), so keybindings and
//! `vscode.commands.executeCommand` run them.

use std::path::PathBuf;
use std::time::Duration;

use config::configuration::Overrides;
use gpui::{ClipboardItem, Context, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::editor_options::MULTI_CURSOR_MODIFIER;
use super::model_events::{Cursor, edit_source};
use crate::editor::Reveal;
use crate::commands::Outcome;
use crate::editor::auto_closing::{self, AutoClose};
use crate::editor::auto_indent::{AutoIndent, Strategy};
use crate::editor::word_operations::{self, AutoClosing, WordClassifier, WordDelete};
use crate::editor::{BLOCK_COMMENT_LINES, CaseTransform, ContentChanged, LineCommentKind, OpenEditor, Pasted, Position, Selection, VerticalReveal, clipboard, commands, smart_select};

type EditorCommand = fn(&mut OpenEditor) -> Option<ContentChanged>;

/// Cursor and edit commands: `EditorCommand`s, which run on the focused editor or else the active one.
const EDITOR_COMMANDS: [(&str, EditorCommand); 33] = [
    ("cursorLeft", |editor| { editor.move_horizontally(false, false); None }),
    ("cursorLeftSelect", |editor| { editor.move_horizontally(false, true); None }),
    ("cursorRight", |editor| { editor.move_horizontally(true, false); None }),
    ("cursorRightSelect", |editor| { editor.move_horizontally(true, true); None }),
    ("cursorUp", |editor| { editor.move_vertically(false, false, 1); None }),
    ("cursorUpSelect", |editor| { editor.move_vertically(false, true, 1); None }),
    ("cursorDown", |editor| { editor.move_vertically(true, false, 1); None }),
    ("cursorDownSelect", |editor| { editor.move_vertically(true, true, 1); None }),
    ("cursorHome", |editor| { editor.move_to_line_edge(false, false); None }),
    ("cursorHomeSelect", |editor| { editor.move_to_line_edge(false, true); None }),
    ("cursorEnd", |editor| { editor.move_to_line_edge(true, false); None }),
    ("cursorEndSelect", |editor| { editor.move_to_line_edge(true, true); None }),
    ("cursorTop", |editor| { editor.move_to_document_edge(false, false); None }),
    ("cursorTopSelect", |editor| { editor.move_to_document_edge(false, true); None }),
    ("cursorBottom", |editor| { editor.move_to_document_edge(true, false); None }),
    ("cursorBottomSelect", |editor| { editor.move_to_document_edge(true, true); None }),
    ("expandLineSelection", |editor| { editor.expand_line_selection(); None }),
    ("deleteRight", OpenEditor::delete_right),
    ("deleteAllLeft", OpenEditor::delete_all_left),
    ("deleteAllRight", OpenEditor::delete_all_right),
    ("editor.action.copyLinesUpAction", |editor| editor.copy_lines(false)),
    ("editor.action.copyLinesDownAction", |editor| editor.copy_lines(true)),
    ("editor.action.duplicateSelection", OpenEditor::duplicate_selection),
    ("editor.action.sortLinesAscending", |editor| editor.sort_lines(false)),
    ("editor.action.sortLinesDescending", |editor| editor.sort_lines(true)),
    ("editor.action.removeDuplicateLines", OpenEditor::delete_duplicate_lines),
    ("editor.action.reverseLines", OpenEditor::reverse_lines),
    ("editor.action.deleteLines", OpenEditor::delete_lines),
    ("editor.action.joinLines", OpenEditor::join_lines),
    ("editor.action.transpose", OpenEditor::transpose),
    ("editor.action.moveCarretLeftAction", |editor| editor.move_selected_text(true)),
    ("editor.action.moveCarretRightAction", |editor| editor.move_selected_text(false)),
    ("editor.action.transposeLetters", OpenEditor::transpose_letters),
];

type IndentingCommand = fn(&mut OpenEditor, AutoIndent) -> Option<ContentChanged>;

/// Edit commands that indent by the language's onEnter and indentation rules (`CursorConfiguration.autoIndent`).
const INDENTING_EDITOR_COMMANDS: [(&str, IndentingCommand); 11] = [
    ("lineBreakInsert", OpenEditor::line_break_insert),
    ("tab", OpenEditor::tab),
    ("outdent", OpenEditor::outdent),
    ("editor.action.indentLines", OpenEditor::indent_lines),
    ("editor.action.outdentLines", OpenEditor::outdent),
    ("editor.action.moveLinesUpAction", |editor, auto| editor.move_lines(false, auto)),
    ("editor.action.moveLinesDownAction", |editor, auto| editor.move_lines(true, auto)),
    ("editor.action.insertLineBefore", OpenEditor::insert_line_before),
    ("editor.action.insertLineAfter", OpenEditor::insert_line_after),
    ("editor.action.reindentlines", OpenEditor::reindent_lines),
    ("editor.action.reindentselectedlines", OpenEditor::reindent_selected_lines),
];

/// Commands of the editor with text focus only (`MultiCommand`s and `EditorHandlerCommand`s): elsewhere they
/// belong to the focused input element, the quick input's.
const FOCUSED_EDITOR_COMMANDS: [(&str, EditorCommand); 3] = [
    ("undo", OpenEditor::undo),
    ("redo", OpenEditor::redo),
    ("editor.action.selectAll", |editor| { editor.select_all(); None }),
];

impl Workbench {
    pub(super) fn register_editor_commands(&mut self) {
        for (id, command) in EDITOR_COMMANDS {
            let edit = !id.starts_with("cursor") && id != "expandLineSelection";
            let cursor_edit = id == "deleteRight";
            self.commands.register(id, move |workbench, _, _, cx| {
                if edit && workbench.edit_blocked(cursor_edit, cx) {
                    return Outcome::done();
                }
                workbench.run_on_active_editor(command, cx)
            });
        }
        self.commands.register("deleteLeft", |workbench, _, _, cx| {
            if workbench.edit_blocked(true, cx) {
                return Outcome::done();
            }
            workbench.run_with_auto_closing(OpenEditor::delete_left, cx)
        });
        self.register_word_commands();
        // coreCommands.ts `CursorLineStart`/`CursorLineEnd` (macOS Ctrl+A/Ctrl+E) and their `Select` forms.
        let line_edges = [("cursorLineStart", false, false), ("cursorLineStartSelect", false, true), ("cursorLineEnd", true, false), ("cursorLineEndSelect", true, true)];
        for (id, end, select) in line_edges {
            self.commands.register(id, move |workbench, _, _, cx| workbench.run_on_active_editor(|editor| { editor.move_to_model_line_edge(end, select); None }, cx));
        }
        // coreCommands.ts `ScrollLineUp`/`ScrollLineDown` (Ctrl+Up/Down) and `ScrollPageUp`/`ScrollPageDown`
        // (Alt+PageUp/PageDown): `EditorScroll` by wrapped lines or pages, the cursors where they are (`revealCursor`
        // false), smoothly with `editor.smoothScrolling`.
        let scrolls = [("scrollLineUp", -1., false), ("scrollLineDown", 1., false), ("scrollPageUp", -1., true), ("scrollPageDown", 1., true)];
        for (id, sign, page) in scrolls {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.editors.active().is_none() {
                    return Outcome::done();
                }
                let viewport = workbench.editors.viewport;
                let lines = if page { viewport.page_size() as f32 } else { 1. };
                let delta = sign * lines * viewport.line_height;
                if workbench.scroll_smoothly(cx, |editor, viewport| {
                    editor.set_scroll(editor.scroll.top + delta, editor.scroll.left, viewport);
                }) {
                    workbench.editor_scrolled(cx);
                }
                cx.notify();
                Outcome::done()
            });
        }
        // coreCommands.ts `RevealLine`: scrolls the active editor to a 0-based `lineNumber` (number or numeric string)
        // at `"top"`, `"center"`, `"bottom"`, or minimally (`Simple`), leaving cursors untouched (rscode#1227).
        self.commands.register_with_constraints("revealLine", &[reveal_line_arguments], |workbench, args, _, cx| {
            let Some(arg) = args.first() else {
                return Outcome::error("revealLine requires an argument");
            };
            let Some(editor) = workbench.editors.active() else {
                return Outcome::done();
            };
            let line = match arg.get("lineNumber") {
                Some(Value::Number(number)) => number.as_f64().map_or(0, |n| n as i64),
                Some(Value::String(text)) => parse_int_prefix(text),
                _ => 0,
            };
            let last_line = editor.document().lines.len().saturating_sub(1);
            let line = line.clamp(0, last_line as i64) as usize;
            let last_col = crate::editor::cursor::line_len(&editor.document().lines, line);
            let reveal = match arg.get("at").and_then(Value::as_str) {
                Some("top") => VerticalReveal::Top,
                Some("center") => VerticalReveal::Center,
                Some("bottom") => VerticalReveal::Bottom,
                _ => VerticalReveal::Simple,
            };
            if workbench.scroll_smoothly(cx, |editor, viewport| {
                let left = editor.scroll.left;
                editor.reveal_range(Position::new(line, 0), Position::new(line, last_col), reveal, viewport);
                editor.scroll.left = left;
            }) {
                workbench.editor_scrolled(cx);
            }
            Outcome::done()
        });
        for (id, command) in INDENTING_EDITOR_COMMANDS {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.edit_blocked(false, cx) {
                    return Outcome::done();
                }
                workbench.run_indenting(|editor, auto| command(editor, auto).into_iter().collect(), cx)
            });
        }
        for (id, command) in FOCUSED_EDITOR_COMMANDS {
            let edit = id != "editor.action.selectAll";
            self.commands.register(id, move |workbench, _, window, cx| match workbench.editor_focus.is_focused(window) {
                true if edit && workbench.edit_blocked(false, cx) => Outcome::done(),
                true => {
                    let direction = match id {
                        "undo" => Some(crate::undo_redo::Direction::Undo),
                        "redo" => Some(crate::undo_redo::Direction::Redo),
                        _ => None,
                    };
                    match direction {
                        Some(direction) => workbench.text_undo(direction, window, cx),
                        // coreCommands.ts `SelectAll` sets the cursor states without a reveal (rscode#1687).
                        None => workbench.run_on_active_editor_revealing(command, Reveal::Nothing, cx),
                    }
                }
                // The implementations' priorities: DOM input 1000, explorer 110, custom editor and notebook 105, webview 100.
                false => workbench
                    .input_text_command(id, window, cx)
                    .or_else(|| workbench.explorer_undo(id, window, cx))
                    .or_else(|| workbench.custom_text_editor_undo(id, command, window, cx))
                    .or_else(|| workbench.notebook_undo(id, window, cx))
                    .unwrap_or_else(|| {
                        workbench.run_in_webview(if id == "editor.action.selectAll" { "selectAll" } else { id }, &[]);
                        Outcome::done()
                    }),
            });
        }
        // coreCommands.ts `registerOverwritableCommand`: an extension that registers `type`, as VSCodeVim does, types
        // through `default:type`.
        for id in ["type", "default:type"] {
            self.commands.register(id, |workbench, args, window, cx| {
                let Some(text) = args.first().and_then(|args| args["text"].as_str()).map(str::to_owned) else { return Outcome::done() };
                if !workbench.editor_focus.is_focused(window) || workbench.edit_blocked(true, cx) {
                    return Outcome::done();
                }
                workbench.suggest_will_type(&text, window, cx);
                let overtype = workbench.overtype;
                let outcome = workbench.run_indenting(|editor, auto| editor.type_keyboard(&text, auto, overtype), cx);
                workbench.suggest_typed(cx);
                workbench.parameter_hints_typed(&text, cx);
                workbench.format_on_type(&text, cx);
                outcome
            });
        }
        for &id in commands::IDS {
            // multicursor.ts FocusNextCursor/FocusPreviousCursor do nothing in a read-only editor.
            let writes = matches!(id, "editor.action.focusNextCursor" | "editor.action.focusPreviousCursor");
            let constraints: &[crate::commands::Constraint] = if matches!(id, "editor.unfold" | "editor.fold") { &[folding_arguments] } else { &[] };
            self.commands.register_with_constraints(id, constraints, move |workbench, _, _, cx| {
                if workbench.editors.active().is_some() && !(writes && workbench.active_editor_readonly().is_some()) {
                    workbench.run_editor_command(id, "keyboard", cx);
                }
                Outcome::done()
            });
        }
        for (id, transform) in CaseTransform::ALL {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.edit_blocked(false, cx) {
                    return Outcome::done();
                }
                let Some(classifier) = workbench.word_classifier(false) else { return Outcome::done() };
                workbench.run_on_active_editor(|editor: &mut OpenEditor| editor.transform_case(transform, &classifier), cx)
            });
        }
        let comment_actions = [
            ("editor.action.commentLine", Some(LineCommentKind::Toggle)),
            ("editor.action.addCommentLine", Some(LineCommentKind::ForceAdd)),
            ("editor.action.removeCommentLine", Some(LineCommentKind::ForceRemove)),
            ("editor.action.blockComment", None),
        ];
        for (id, kind) in comment_actions {
            self.commands.register(id, move |workbench, _, _, cx| match workbench.edit_blocked(false, cx) {
                true => Outcome::done(),
                false => workbench.run_comment_action(kind, cx),
            });
        }
        self.commands.register(BLOCK_COMMENT_LINES, |workbench, _, _, cx| {
            if workbench.edit_blocked(false, cx) {
                return Outcome::done();
            }
            let Some(editor) = workbench.editors.active_mut() else { return Outcome::done() };
            let selections_before = editor.selections.clone();
            let change = editor.block_comment_lines(&workbench.languages);
            workbench.editor_command_ran(change, selections_before, cx)
        });
        let unicode_highlight_actions = [
            ("editor.action.unicodeHighlight.disableHighlightingOfAmbiguousCharacters", "editor.unicodeHighlight.ambiguousCharacters"),
            ("editor.action.unicodeHighlight.disableHighlightingOfInvisibleCharacters", "editor.unicodeHighlight.invisibleCharacters"),
            ("editor.action.unicodeHighlight.disableHighlightingOfNonBasicAsciiCharacters", "editor.unicodeHighlight.nonBasicASCII"),
        ];
        for (id, key) in unicode_highlight_actions {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.update_setting(key, false.into());
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("editor.action.unicodeHighlight.showExcludeOptions", |workbench, args, window, cx| {
            workbench.show_unicode_exclude_options(&args.first().cloned().unwrap_or_default(), window, cx);
            Outcome::done()
        });
        // `editor.action.smartSelect.grow` is the expand command's old id (registerCommandAlias).
        for (id, forward) in [("editor.action.smartSelect.expand", true), ("editor.action.smartSelect.grow", true), ("editor.action.smartSelect.shrink", false)] {
            self.commands.register(id, move |workbench, _, _, cx| workbench.run_smart_select(forward, cx));
        }
        self.register_selection_ranges();
        for (id, up) in [("editor.action.inPlaceReplace.up", false), ("editor.action.inPlaceReplace.down", true)] {
            self.commands.register(id, move |workbench, _, _, cx| match workbench.edit_blocked(false, cx) {
                true => Outcome::done(),
                false => workbench.run_in_place_replace(up, cx),
            });
        }
        self.commands.register("editor.action.setSelectionAnchor", |workbench, _, _, cx| {
            if let Some(editor) = workbench.editors.active_mut() {
                editor.set_selection_anchor();
                let position = editor.selection().head;
                workbench.aria_alert(&crate::nls::localize_args("vs/editor/contrib/anchorSelect/browser/anchorSelect#anchorSet", "Anchor set at {0}:{1}", &[&(position.line + 1).to_string(), &(position.column + 1).to_string()]));
                cx.notify();
            }
            Outcome::done()
        });
        // anchorSelect.ts: `setPosition` then `revealPositionInCenterIfOutsideViewport` (1.150.0, #350427), and
        // `setSelection`, which does not reveal; the host hears of it as an API move.
        let anchor_moves: [(&str, fn(&mut OpenEditor), bool); 2] = [
            ("editor.action.goToSelectionAnchor", OpenEditor::go_to_selection_anchor, true),
            ("editor.action.selectFromAnchorToCursor", OpenEditor::select_from_anchor_to_cursor, false),
        ];
        for (id, command, reveals) in anchor_moves {
            self.commands.register(id, move |workbench, _, _, cx| {
                let Some(editor) = workbench.editors.active_mut().filter(|editor| editor.selection_anchor.is_some()) else { return Outcome::done() };
                command(editor);
                let reveal = if reveals { Reveal::CenterIfOutside(editor.selection().head) } else { Reveal::Nothing };
                workbench.cursor_position_changed(Cursor { moved: true, source: "api", reveal }, cx);
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("editor.action.cancelSelectionAnchor", |workbench, _, _, cx| {
            if let Some(editor) = workbench.editors.active_mut() {
                editor.selection_anchor = None;
                cx.notify();
            }
            Outcome::done()
        });
        self.commands.register("editor.action.insertFinalNewLine", |workbench, _, _, cx| workbench.run_on_active_editor(OpenEditor::insert_final_new_line, cx));
        let zooms: [(&str, fn(f32) -> f32); 3] = [
            ("editor.action.fontZoomIn", |level| level + 1.),
            ("editor.action.fontZoomOut", |level| level - 1.),
            ("editor.action.fontZoomReset", |_| 0.),
        ];
        for (id, level) in zooms {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.editor_zoom.set_level(level(workbench.editor_zoom.level())) {
                    cx.notify();
                }
                Outcome::done()
            });
        }
        self.commands.register("editor.action.toggleRenderWhitespace", |workbench, _, _, cx| {
            let next = if workbench.setting("editor.renderWhitespace") == "none" { "all" } else { "none" };
            workbench.update_setting("editor.renderWhitespace", json!(next));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("editor.action.showContextMenu", |workbench, _, window, cx| {
            workbench.show_editor_context_menu_at_cursor(window, cx);
            Outcome::done()
        });
        self.commands.register("editor.action.toggleRenderControlCharacter", |workbench, _, _, cx| {
            let on = workbench.setting("editor.renderControlCharacters") == json!(true);
            workbench.update_setting("editor.renderControlCharacters", json!(!on));
            cx.notify();
            Outcome::done()
        });
        // breadcrumbsControl.ts `ToggleBreadcrumb`.
        self.commands.register("breadcrumbs.toggle", |workbench, _, _, cx| {
            let enabled = workbench.setting("breadcrumbs.enabled") != json!(false);
            workbench.update_setting("breadcrumbs.enabled", json!(!enabled));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("editor.action.toggleMinimap", |workbench, _, _, cx| {
            let enabled = workbench.setting("editor.minimap.enabled") != json!(false);
            workbench.update_setting("editor.minimap.enabled", json!(!enabled));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("editor.action.toggleColumnSelection", |workbench, _, _, cx| {
            let on = workbench.setting("editor.columnSelection") != json!(true);
            workbench.update_setting("editor.columnSelection", json!(on));
            if let Some(editor) = workbench.editors.active_mut() {
                let before = editor.selections.clone();
                let reveal = editor.column_selection_mode_changed(on);
                let moved = editor.selections != before;
                workbench.cursor_position_changed(Cursor { moved, source: "keyboard", reveal }, cx);
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.action.toggleMultiCursorModifier", |workbench, _, _, cx| {
            // toggleMultiCursorModifier.ts reads `configurationService.getValue('editor')`, no `[lang]` block.
            let next = if workbench.global_editor_option(&MULTI_CURSOR_MODIFIER) == "ctrlCmd" { "alt" } else { "ctrlCmd" };
            workbench.update_setting("editor.multiCursorModifier", json!(next));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("cursorUndo", |workbench, _, _, cx| workbench.run_cursor_undo(false, cx));
        self.commands.register("cursorRedo", |workbench, _, _, cx| workbench.run_cursor_undo(true, cx));
        self.commands.register("editor.action.clipboardCopyAction", |workbench, args, window, cx| {
            if workbench.run_in_webview("copy", &args) {
                return Outcome::done();
            }
            workbench.copy_to_clipboard(false, window, cx)
        });
        self.commands.register("editor.action.clipboardCutAction", |workbench, args, window, cx| {
            if workbench.run_in_webview("cut", &args) {
                return Outcome::done();
            }
            workbench.copy_to_clipboard(true, window, cx)
        });
        self.commands.register("editor.action.jumpToBracket", |workbench, _, _, cx| {
            let languages = &workbench.languages;
            let Some(editor) = workbench.editors.active_mut() else { return Outcome::done() };
            let selections_before = editor.selections.clone();
            editor.jump_to_bracket(languages);
            workbench.editor_command_ran(None, selections_before, cx)
        });
        self.commands.register("editor.action.selectToBracket", |workbench, args, _, cx| {
            let select_brackets = args.first().is_none_or(|args| args["selectBrackets"] != json!(false));
            let languages = &workbench.languages;
            let Some(editor) = workbench.editors.active_mut() else { return Outcome::done() };
            let selections_before = editor.selections.clone();
            editor.select_to_bracket(languages, select_brackets);
            workbench.editor_command_ran(None, selections_before, cx)
        });
        self.commands.register("editor.action.removeBrackets", |workbench, _, _, cx| {
            if workbench.edit_blocked(false, cx) {
                return Outcome::done();
            }
            let languages = &workbench.languages;
            let Some(editor) = workbench.editors.active_mut() else { return Outcome::done() };
            let selections_before = editor.selections.clone();
            let changes = editor.remove_brackets(languages);
            workbench.editor_changes_ran(changes, selections_before, cx)
        });
        // textMateTokenizationFeature.contribution.ts, which vscode-colorize-perf-tests times.
        self.commands.register("_workbench.colorizeTextMateTokens", |workbench, args, _, _| {
            let Some(path) = args.first().filter(|uri| uri["path"].is_string()).map(|uri| PathBuf::from(crate::uri::json_fs_path(uri))) else {
                return Outcome::error("Cannot resolve text model for resource undefined");
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                return Outcome::error(format!("Cannot resolve text model for resource {}", crate::editor::uri_string("file", &path)));
            };
            let lines: Vec<&str> = text.split("\r\n").flat_map(|line| line.split(['\r', '\n'])).collect();
            let language = workbench.languages.language_of(&path, lines[0]);
            let Some(grammar) = workbench.languages.grammars.grammar(language) else {
                return Outcome::error(format!("Cannot resolve tokenizer for language {language}"));
            };
            let started = std::time::Instant::now();
            let mut state = None;
            for line in lines {
                if let Ok((_, next)) = grammar.tokenize_line(line, state.as_ref()) {
                    state = Some(next);
                }
            }
            Outcome::Ready(Ok(json!({ "tokenizeTime": started.elapsed().as_secs_f64() * 1000. })))
        });
        // themes.test.contribution.ts, which vscode-colorize-tests compares with colorize-tree-sitter-results.
        self.commands.register("_workbench.captureTreeSitterSyntaxTokens", |workbench, args, _, _| {
            let path = match args.first().and_then(|uri| uri["path"].as_str()) {
                Some(path) => Some(PathBuf::from(path)),
                None => workbench.editors.active().map(|editor| editor.document().path.clone()),
            };
            let Some(path) = path else { return Outcome::done() };
            let content = match std::fs::read_to_string(&path) {
                Ok(content) => content,
                Err(error) => return Outcome::error(format!("{}: {error}", path.display())),
            };
            let language = workbench.languages.language_of(&path, content.split(['\r', '\n']).next().unwrap_or_default()).to_string();
            let themes = crate::theme::default_themes(&workbench.extensions);
            let settings = workbench.settings.lock().unwrap();
            match crate::syntax::tree_sitter::capture_syntax_tokens(workbench.languages.tree_sitter_grammar(&language, &settings), &content, &themes) {
                Ok(tokens) => Outcome::Ready(Ok(Value::Array(tokens))),
                Err(error) => Outcome::error(error),
            }
        });
        self.commands.register("editor.action.forceRetokenize", |workbench, _, _, cx| {
            let Some(editor) = workbench.editors.active_mut() else { return Outcome::done() };
            let started = std::time::Instant::now();
            let mut document = editor.document_mut();
            let document = &mut *document;
            document.tokens.force_retokenize(&document.lines);
            eprintln!("tokenization took {}", started.elapsed().as_secs_f64() * 1000.);
            cx.notify();
            Outcome::done()
        });
        // clipboard.ts `ExecCommandCopyWithSyntaxHighlightingAction`: an editor action, so the active editor without focus too.
        self.commands.register("editor.action.clipboardCopyWithSyntaxHighlightingAction", |workbench, _, window, cx| {
            let Some(editor) = workbench.editors.active() else { return Outcome::done() };
            if !workbench.editor_bool_setting(editor, "editor.emptySelectionClipboard") && editor.selection().is_empty() {
                return Outcome::done();
            }
            window.focus(&workbench.editor_focus, cx);
            workbench.copy_editor_text(true, cx);
            Outcome::done()
        });
        self.commands.register("editor.action.clipboardPasteAction", |workbench, args, window, cx| {
            if workbench.run_in_webview("paste", &args) {
                return Outcome::done();
            }
            if !workbench.editor_focus.is_focused(window) {
                return workbench.input_text_command("editor.action.clipboardPasteAction", window, cx).unwrap_or(Outcome::done());
            }
            if workbench.edit_blocked(true, cx) {
                return Outcome::done();
            }
            let Some((text, metadata, files)) = super::paste_edits::clipboard_contents(cx) else { return Outcome::done() };
            if workbench.try_paste_with_providers(&text, &metadata, &files, window, cx) {
                return Outcome::done();
            }
            workbench.default_paste(&text, &metadata, cx)
        });
    }

    /// `Handler.Paste` with the clipboard's payload: `codeEditorWidget.ts` `_paste`.
    pub(super) fn default_paste(&mut self, text: &str, metadata: &Value, cx: &mut Context<Self>) -> Outcome {
        let multicursor_text: Option<Vec<String>> = serde_json::from_value(metadata["multicursorText"].clone()).ok();
        let Some(editor) = self.editors.active() else { return Outcome::done() };
        let empty_selection_clipboard = self.editor_bool_setting(editor, "editor.emptySelectionClipboard");
        let pasted = Pasted {
            text,
            paste_on_new_line: empty_selection_clipboard && metadata["isFromEmptySelection"] == json!(true),
            multicursor_text: multicursor_text.as_deref(),
            is_block: metadata["isBlock"] == json!(true),
        };
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        let settings = self.settings.lock().unwrap();
        let spread = settings.get_value(Some("editor.multiCursorPaste"), &overrides) != Some(json!("full"));
        let overtype = self.overtype && settings.get_value(Some("editor.overtypeOnPaste"), &overrides) != Some(json!(false));
        let indent_on_paste = settings.get_value(Some("editor.autoIndentOnPaste"), &overrides) == Some(json!(true));
        let within_string = settings.get_value(Some("editor.autoIndentOnPasteWithinString"), &overrides) != Some(json!(false));
        drop(settings);
        self.run_indenting(
            |editor, auto| {
                // codeEditorWidget.ts `_paste`: the pasted range runs from the selection start before to the one after.
                let start = editor.selection().start();
                let mut changes: Vec<_> = editor.paste(pasted, spread, overtype).into_iter().collect();
                if indent_on_paste {
                    let end = editor.selection().start();
                    changes.extend(editor.auto_indent_on_paste(start, end, auto, within_string));
                }
                changes
            },
            cx,
        )
    }

    /// clipboard.ts `registerExecCommandImpl` for the editor with text focus: nothing for an empty selection
    /// without `editor.emptySelectionClipboard`, else the copy, then the cut.
    fn copy_to_clipboard(&mut self, cut: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active().filter(|_| self.editor_focus.is_focused(window)) else {
            let command = if cut { "editor.action.clipboardCutAction" } else { "editor.action.clipboardCopyAction" };
            if let Some(outcome) = self.input_text_command(command, window, cx) {
                return outcome;
            }
            // The browser's copy of the selected text; a cut of it, which cannot be edited, does nothing.
            let selected = self.text_selection.to_text();
            if !cut && !selected.is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected));
            }
            return Outcome::done();
        };
        let empty_selection_clipboard = self.editor_bool_setting(editor, "editor.emptySelectionClipboard");
        if !empty_selection_clipboard && editor.selection().is_empty() {
            return Outcome::done();
        }
        self.copy_editor_text(false, cx);
        match cut && !self.edit_blocked(true, cx) {
            true => self.run_on_active_editor(|editor| editor.cut(empty_selection_clipboard), cx),
            false => Outcome::done(),
        }
    }

    /// clipboardUtils.ts `generateDataToCopy`: the active editor's text with its metadata, and its HTML when
    /// `force` (Copy with Syntax Highlighting) or `editor.copyWithSyntaxHighlighting` and under 65536 long.
    fn copy_editor_text(&mut self, force: bool, cx: &mut Context<Self>) {
        let editor = self.editors.active().expect("the copy commands check for an active editor");
        let empty_selection_clipboard = self.editor_bool_setting(editor, "editor.emptySelectionClipboard");
        let copied = editor.copy_text(empty_selection_clipboard);
        // `sourceText.length`: the pieces when there are several, else the UTF-16 length.
        let length = copied.multicursor_text.as_ref().map_or_else(|| copied.text.encode_utf16().count(), Vec::len);
        let rich_text = (force || (self.editor_bool_setting(editor, "editor.copyWithSyntaxHighlighting") && length < 65536)).then(|| self.rich_text_to_copy(empty_selection_clipboard)).flatten();
        let (html, mode) = rich_text.unzip();
        let mut metadata = json!({
            "version": 1,
            "isFromEmptySelection": copied.from_empty_selection,
            "isBlock": copied.is_block,
            "multicursorText": copied.multicursor_text,
            "mode": mode,
        });
        self.prepare_document_paste(&mut metadata, cx);
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(copied.text, metadata));
        if let Some(html) = html {
            crate::clipboard::write_html(&html, cx);
        }
    }

    /// `ViewModel.getRichTextToCopy` for the active editor with the theme's token colors and the editor font.
    fn rich_text_to_copy(&self, empty_selection_clipboard: bool) -> Option<(String, String)> {
        let editor = self.editors.active()?;
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        let settings = self.settings.lock().unwrap();
        let setting = |key| settings.get_value(Some(key), &overrides);
        let font = clipboard::font_info(setting("editor.fontFamily"), setting("editor.fontWeight"), setting("editor.fontSize"), setting("editor.lineHeight"), 1. + f64::from(self.editor_zoom.level()) * 0.1);
        drop(settings);
        let mut color_map = vec!["#000000".to_string()];
        color_map.extend(self.theme.tokens.color_map().iter().skip(1).map(|color| color[..7].to_lowercase()));
        let document = &editor.document();
        let line_tokens = |line| document.tokens.html_tokens(&self.theme, &document.lines, line);
        clipboard::rich_text_to_copy(&document.lines, &document.language_id, &editor.selections, empty_selection_clipboard, &font, &color_map, document.indentation.tab_size, line_tokens)
    }

    /// A boolean editor setting for the editor's resource and language that defaults to true.
    fn editor_bool_setting(&self, editor: &OpenEditor, key: &str) -> bool {
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        self.settings.lock().unwrap().get_value(Some(key), &overrides) != Some(json!(false))
    }

    /// wordOperations.ts and wordPartOperations.ts.
    fn register_word_commands(&mut self) {
        for (id, word_move) in word_operations::MOVE_COMMANDS {
            self.commands.register(id, move |workbench, _, _, cx| {
                let Some(classifier) = workbench.word_classifier(word_move.default_separators) else { return Outcome::done() };
                workbench.run_on_active_editor(|editor| { editor.move_word(&classifier, word_move.navigation, word_move.right, word_move.select); None }, cx)
            });
        }
        // cursorWordPartStartLeft and its Select are registerCommandAlias ids of the left moves.
        let part_moves = [("cursorWordPartLeft", false, false), ("cursorWordPartLeftSelect", false, true), ("cursorWordPartStartLeft", false, false), ("cursorWordPartStartLeftSelect", false, true), ("cursorWordPartRight", true, false), ("cursorWordPartRightSelect", true, true)];
        for (id, right, select) in part_moves {
            self.commands.register(id, move |workbench, _, _, cx| {
                let Some(classifier) = workbench.word_classifier(false) else { return Outcome::done() };
                workbench.run_on_active_editor(|editor| { editor.move_word_part(&classifier, right, select); None }, cx)
            });
        }
        for (id, word_delete) in word_operations::DELETE_COMMANDS {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.edit_blocked(false, cx) {
                    return Outcome::done();
                }
                workbench.run_word_delete(word_delete, id, cx)
            });
        }
        self.commands.register("deleteInsideWord", |workbench, args, _, cx| {
            if workbench.edit_blocked(false, cx) {
                return Outcome::done();
            }
            let only_word = args.first().is_some_and(|args| args["onlyWord"] == json!(true));
            let Some(classifier) = workbench.word_classifier(false) else { return Outcome::done() };
            workbench.run_on_active_editor(|editor| editor.delete_inside_word(&classifier, only_word), cx)
        });
    }

    /// `getMapForWordSeparators` with the active editor's `editor.wordSeparators` (or the default one) and
    /// `editor.wordSegmenterLocales`.
    pub(super) fn word_classifier(&self, default_separators: bool) -> Option<WordClassifier> {
        let (separators, locales) = self.word_separators(default_separators)?;
        Some(WordClassifier::new(&separators, &locales))
    }

    /// The active editor's `editor.wordSeparators` (or the default one) and `editor.wordSegmenterLocales`.
    pub(super) fn word_separators(&self, default_separators: bool) -> Option<(String, Vec<String>)> {
        let editor = self.editors.active()?;
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        let settings = self.settings.lock().unwrap();
        let configured = settings.get_value(Some("editor.wordSeparators"), &overrides);
        let separators = match configured.as_ref().and_then(Value::as_str) {
            Some(separators) if !default_separators => separators,
            _ => word_operations::DEFAULT_WORD_SEPARATORS,
        };
        let locales = word_operations::segmenter_locales(settings.get_value(Some("editor.wordSegmenterLocales"), &overrides).as_ref());
        Some((separators.to_string(), locales))
    }

    /// `DeleteWordCommand.runEditorCommand`.
    fn run_word_delete(&mut self, word_delete: WordDelete, id: &'static str, cx: &mut Context<Self>) -> Outcome {
        let Some(classifier) = self.word_classifier(false) else { return Outcome::done() };
        self.run_with_auto_closing(|editor, auto_closing| editor.delete_word(&classifier, auto_closing, word_delete, id), cx)
    }

    /// Runs `command` on the active editor with the auto-closing settings and pairs of its language.
    fn run_with_auto_closing(&mut self, command: impl FnOnce(&mut OpenEditor, &AutoClosing) -> Option<ContentChanged>, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active() else { return Outcome::done() };
        let (resource, language) = (editor.document().path.clone(), editor.document().language_id.clone());
        let overrides = Overrides { resource: Some(&resource), override_identifier: Some(&language) };
        let settings = self.settings.lock().unwrap();
        let setting = |key| settings.get_value(Some(key), &overrides).and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
        let (delete, brackets, quotes) = (setting("editor.autoClosingDelete"), setting("editor.autoClosingBrackets"), setting("editor.autoClosingQuotes"));
        drop(settings);
        let language = editor.document().language_id.clone();
        let pairs = self.languages.rules(&language).map(|rules| rules.auto_closing_pairs.clone()).unwrap_or_default();
        let auto_closing = AutoClosing { delete: &delete, brackets: &brackets, quotes: &quotes, pairs: &pairs };
        self.run_on_active_editor(|editor| command(editor, &auto_closing), cx)
    }

    /// Runs an editor command, then tells the host and scrolls the cursor into view as a key press does.
    pub(super) fn run_on_active_editor(&mut self, command: impl FnOnce(&mut OpenEditor) -> Option<ContentChanged>, cx: &mut Context<Self>) -> Outcome {
        self.run_on_active_editor_revealing(command, Reveal::All, cx)
    }

    /// `run_on_active_editor` with the reveal the command itself asks for: most commands reveal their cursors,
    /// `editor.action.selectAll` does not.
    fn run_on_active_editor_revealing(&mut self, command: impl FnOnce(&mut OpenEditor) -> Option<ContentChanged>, reveal: Reveal, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let selections_before = editor.selections.clone();
        let change = command(editor);
        self.editor_command_ran_revealing(change, selections_before, reveal, cx)
    }

    /// Runs an editor command that indents by the language's rules, with `editor.autoIndent` and the auto-closing
    /// settings of the editor's language; each model change it makes reaches the host in turn.
    pub(super) fn run_indenting(&mut self, command: impl FnOnce(&mut OpenEditor, AutoIndent) -> Vec<ContentChanged>, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let document = editor.document();
        let overrides = Overrides { resource: Some(&document.path), override_identifier: Some(&document.language_id) };
        let settings = self.settings.lock().unwrap();
        let setting = |key| settings.get_value(Some(key), &overrides);
        let strategy = Strategy::from_setting(setting("editor.autoIndent").as_ref());
        let word_separators = setting("editor.wordSeparators").and_then(|value| value.as_str().map(str::to_string)).unwrap_or(word_operations::DEFAULT_WORD_SEPARATORS.to_string());
        let (brackets, quotes, comments) = (setting("editor.autoClosingBrackets"), setting("editor.autoClosingQuotes"), setting("editor.autoClosingComments"));
        let overtype = setting("editor.autoClosingOvertype").and_then(|value| value.as_str().map(str::to_string)).unwrap_or("auto".to_string());
        let surround = setting("editor.autoSurround").and_then(|value| value.as_str().map(str::to_string)).unwrap_or("languageDefined".to_string());
        let closing = auto_closing::Options { brackets: AutoClose::from_setting(brackets.as_ref()), quotes: AutoClose::from_setting(quotes.as_ref()), comments: AutoClose::from_setting(comments.as_ref()), overtype: &overtype, surround: &surround, word_separators: &word_separators };
        drop(settings);
        let selections_before = editor.selections.clone();
        drop(document);
        let changes = command(editor, AutoIndent { languages: &self.languages, strategy, closing });
        self.editor_changes_ran(changes, selections_before, cx)
    }

    /// An editor command that made several model changes: each reaches the host in turn.
    fn editor_changes_ran(&mut self, changes: Vec<ContentChanged>, selections_before: Vec<Selection>, cx: &mut Context<Self>) -> Outcome {
        if changes.is_empty() {
            return self.editor_command_ran(None, selections_before, cx);
        }
        for change in changes {
            self.editor_command_ran(Some(change), selections_before.clone(), cx);
        }
        Outcome::done()
    }

    fn editor_command_ran(&mut self, change: Option<ContentChanged>, selections_before: Vec<Selection>, cx: &mut Context<Self>) -> Outcome {
        self.editor_command_ran_revealing(change, selections_before, Reveal::All, cx)
    }

    fn editor_command_ran_revealing(&mut self, change: Option<ContentChanged>, selections_before: Vec<Selection>, reveal: Reveal, cx: &mut Context<Self>) -> Outcome {
        let moved = self.editors.active().is_some_and(|editor| editor.selections != selections_before);
        self.marked_text = None;
        let source = change.as_ref().map_or("keyboard", |change| edit_source(&change.reason));
        self.editor_content_changed(change, Cursor { moved, source, reveal }, cx);
        Outcome::Ready(Ok(Value::Null))
    }

    /// cursorUndo.ts `CursorUndo` and `CursorRedo`: the selections, then the scroll position they had.
    fn run_cursor_undo(&mut self, redo: bool, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let selections_before = editor.selections.clone();
        let Some(scroll) = (if redo { editor.cursor_redo() } else { editor.cursor_undo() }) else { return Outcome::done() };
        let outcome = self.editor_command_ran(None, selections_before, cx);
        let viewport = self.editors.viewport;
        if self.editors.active_mut().expect("still open").set_scroll(scroll.top, scroll.left, viewport) {
            self.editor_scrolled(cx);
        }
        outcome
    }

    /// smartSelect.ts `GrowSelectionAction` and `ShrinkSelectionAction` with the `editor.smartSelect` options.
    fn run_smart_select(&mut self, forward: bool, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let document = editor.document();
        let overrides = Overrides { resource: Some(&document.path), override_identifier: Some(&document.language_id) };
        let settings = self.settings.lock().unwrap();
        let enabled = |key| settings.get_value(Some(key), &overrides) != Some(json!(false));
        let options = smart_select::Options { select_leading_and_trailing_whitespace: enabled("editor.smartSelect.selectLeadingAndTrailingWhitespace"), select_subwords: enabled("editor.smartSelect.selectSubwords") };
        drop(settings);
        let selections_before = editor.selections.clone();
        drop(document);
        if !editor.smart_select_state_valid() && let Some(outcome) = self.smart_select_with_providers(forward, options, cx) {
            return outcome;
        }
        let editor = self.editors.active_mut().expect("checked above");
        editor.smart_select(forward, &self.languages, options, None);
        self.editor_command_ran(None, selections_before, cx)
    }

    /// The end of a smart select whose extension providers answered; nothing when the editor moved meanwhile.
    pub(super) fn finish_smart_select(&mut self, forward: bool, options: smart_select::Options, model_id: u32, selections_before: Vec<Selection>, provided: &[Vec<smart_select::Span>], cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active_mut().filter(|editor| editor.model_id == model_id && editor.selections == selections_before) else { return };
        editor.smart_select(forward, &self.languages, options, Some(provided));
        drop(self.editor_command_ran(None, selections_before, cx));
    }

    /// inPlaceReplace.ts `InPlaceReplaceController.run`: the replaced value stays outlined for 350 ms.
    fn run_in_place_replace(&mut self, up: bool, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let selections_before = editor.selections.clone();
        let Some((change, (line, range))) = editor.in_place_replace(up, &self.languages) else { return Outcome::done() };
        let version = editor.text_model().version_id;
        editor.value_set_replacement = Some((version, line, range));
        let (scheme, path) = (editor.document().scheme.clone(), editor.document().path.clone());
        cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(Duration::from_millis(350)).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let Some(editor) = workbench.editors.model_mut(&scheme, &path) else { return };
                if editor.value_set_replacement.as_ref().is_some_and(|(set_at, ..)| *set_at == version) {
                    editor.value_set_replacement = None;
                    cx.notify();
                }
            });
        })
        .detach();
        self.editor_command_ran(Some(change), selections_before, cx)
    }

    /// comment.ts `CommentLineAction` and `BlockCommentAction` with the `editor.comments` options, on the
    /// language at each cursor.
    fn run_comment_action(&mut self, kind: Option<LineCommentKind>, cx: &mut Context<Self>) -> Outcome {
        let Some(editor) = self.editors.active_mut() else { return Outcome::done() };
        let document = editor.document();
        let overrides = Overrides { resource: Some(&document.path), override_identifier: Some(&document.language_id) };
        let settings = self.settings.lock().unwrap();
        let insert_space = settings.get_value(Some("editor.comments.insertSpace"), &overrides) != Some(json!(false));
        let ignore_empty_lines = settings.get_value(Some("editor.comments.ignoreEmptyLines"), &overrides) != Some(json!(false));
        drop(settings);
        drop(document);
        let selections_before = editor.selections.clone();
        let change = match kind {
            Some(kind) => editor.comment_lines(kind, insert_space, ignore_empty_lines, &self.languages),
            None => editor.block_comment(insert_space, &self.languages),
        };
        self.editor_command_ran(change, selections_before, cx)
    }
}

/// folding.ts `foldingArgumentsConstraint`: an object whose `levels`, `direction` and `selectionLines` have their types.
fn folding_arguments(args: &Value) -> bool {
    let Some(args) = args.as_object() else { return false };
    let wrong = |key: &str, right: fn(&Value) -> bool| args.get(key).is_some_and(|value| !right(value));
    !wrong("levels", Value::is_number) && !wrong("direction", Value::is_string) && !wrong("selectionLines", |lines| lines.as_array().is_some_and(|lines| lines.iter().all(Value::is_number)))
}

/// coreCommands.ts `isRevealLineArgs`: an object with a number or string `lineNumber`, and an optional string `at`.
fn reveal_line_arguments(args: &Value) -> bool {
    let Some(args) = args.as_object() else { return false };
    args.get("lineNumber").is_some_and(|line| line.is_number() || line.is_string()) && args.get("at").is_none_or(Value::is_string)
}

/// Leading integer prefix of `text`, matching JavaScript's `parseInt` in `coreCommands.ts::RevealLine` (base 16
/// after `0x`/`0X`, else base 10) with saturating overflow so large positive prefixes still clamp to the last line.
fn parse_int_prefix(text: &str) -> i64 {
    let trimmed = text.trim_start_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}');
    let negative = trimmed.starts_with('-');
    let sign = (negative || trimmed.starts_with('+')) as usize;
    let body = &trimmed[sign..];
    let (radix, rest) = match body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some(hex) if hex.starts_with(|c: char| c.is_ascii_hexdigit()) => (16, hex),
        _ => (10, body),
    };
    let digits = rest.find(|c: char| !c.is_digit(radix)).unwrap_or(rest.len());
    if digits == 0 {
        return 0;
    }
    let prefix = &rest[..digits];
    let parsed = if negative { format!("-{prefix}") } else { prefix.to_owned() };
    i64::from_str_radix(&parsed, radix).unwrap_or(if negative { i64::MIN } else { i64::MAX })
}

#[cfg(test)]
mod tests;
