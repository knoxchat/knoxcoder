# Editor and text model

The editor is the text model, the cursors and edits on it, the tokens, and the view that draws them. This file goes one level under [ARCHITECTURE.md](../ARCHITECTURE.md). Upstream is `src/vs/editor`.

## Model, editor, group

Three types in `app/src/editor.rs` carry the state:

- `app/src/editor.rs::TextDocument`: the text of one resource as lines (`lines`), its line ending, encoding and language, and its tokens.
- `app/src/editor.rs::TextModel`: a document plus what belongs to the resource and not to one editor: the version id, the undo stack, indent guides, marker decorations, the edit log. Every editor of a resource shares one model through `app/src/editor.rs::SharedModel`.
- `app/src/editor.rs::OpenEditor`: one editor of a model in one group, with its own view state: selections, folding, scroll position, word wrap, view zones, injected text, decorations.

`app/src/editor.rs::EditorGroup` holds the editors of the active group and the other groups ([workbench.md](workbench.md), "Editor groups").

**Invariant:** text changes go through the edit functions of `app/src/editor/edit.rs` (`execute_edits`, `execute_commands`). They update the version id, the undo stack, the tokens and the edit log, and they return a `app/src/editor/edit.rs::ContentChanged`. Code that writes `lines` directly leaves all of those stale.

**Invariant:** the caller of an edit hands the returned `ContentChanged` to `app/src/workbench/model_events.rs::model_content_changed`, and a cursor move without an edit goes to `app/src/workbench/model_events.rs::cursor_position_changed`. The host hears the change first, then the listeners of the model and of the active code editor run. An edit the host does not see breaks every language feature of the document.

An editor that shares its model with another editor follows the other's edits from the model's edit log: `app/src/editor/edit.rs::sync_with_model` moves its cursors and folds to the new version. It runs at the top of the Workbench's `render` (`app/src/workbench/folding_providers.rs::sync_editors`), before any step reads a cursor: a cursor left past the end of a shortened line panics the first word lookup (rscode#909). It visits every code editor `app/src/editor.rs::EditorGroup::active` can return: the tabs of every group, the models without a tab, the diff and multi diff side editors, the merge input editors and the peek editors, which share the model of the file they preview.

## Positions and units

A position is a 0-based line and a column counted in chars. Upstream counts 1-based lines and UTF-16 units. Each module header in `app/src/editor` states its unit. Folding and sticky scroll keep upstream's 1-based lines because their tests do.

Conversion to UTF-16 happens where a position leaves for the extension host or arrives from it (`app/src/host_sync.rs`, `app/src/workbench/host_requests.rs`). Do not convert inside the editor.

## Editing features

Each editor feature is one file in `app/src/editor`, named after its upstream contribution, with upstream's tests beside it: `app/src/editor/cursor.rs`, `app/src/editor/word_operations.rs`, `app/src/editor/multicursor.rs`, `app/src/editor/auto_closing.rs`, `app/src/editor/auto_indent.rs`, `app/src/editor/folding.rs`, `app/src/editor/word_wrap.rs`, `app/src/editor/snippet_session.rs`, `app/src/editor/find.rs`. Almost none of these files import GPUI. A feature takes the editor and returns edits or selections.

The commands that bind these features to upstream's command ids are in `app/src/workbench/editor_commands.rs` and `app/src/editor/commands.rs`.

Undo is one service for the window (`app/src/undo_redo.rs`). A model pushes its edit stack elements into it (`app/src/editor/edit_stack.rs`), beside the file operations of the Explorer, so one undo order covers text and files.

## Tokens and colors

- Syntax tokens come from the `textmate` crate: `textmate/src/grammar.rs::Grammar` tokenizes a line from the state at the end of the line before.
- `app/src/syntax.rs::Tokenization` keeps the tokens per line. Lines are tokenized as far as the view reads them, and the rest in the background, as upstream's `textModelTokens.ts`. An edit clears the affected lines’ tokens because their old byte offsets may fall inside a UTF-8 character in the new text.
- Semantic tokens from extensions are in `app/src/semantic_tokens.rs`.
- Bracket pair colors and matching are in `app/src/brackets`.
- A token's color comes from the theme: `textmate/src/theme.rs::Theme` resolves scopes to styles, and `app/src/theme.rs` loads the theme file with upstream's color defaults.

**Invariant:** tokenization never runs for the whole file on the main thread. A command that needs tokens for a far line uses the cheap paths upstream uses (`tokenizeIfCheap`). Comment at line 49000 of a 52000-line file took 5.3 s before this rule and 13 ms after (`port/notes.md`, "Scheduling differences").

## The view

`app/src/workbench/editor_view.rs` draws the editor part: tabs, breadcrumbs and the code editor's view parts in upstream's order (margin, current line, selections, indent guides, text, cursors, overview ruler). `app/src/editor/view.rs` computes the viewport: which lines are in view, the scroll size, reveal. The minimap is `app/src/editor/minimap.rs`.

- The view shapes and draws only the lines in view (`app/src/workbench/editor_view.rs::editor_lines`).
- Non-ASCII lines cache shaped glyph cluster positions (`app/src/editor/injected_text.rs::ShapedLineCache`) measured with GPUI (`app/src/workbench/editor_view/injected_text_view.rs::measure_line_text_x`) so cursor placement, selections, word wrapping and hit-testing follow shaped clusters while basic ASCII lines keep monospace column math.
- Injected text (inlay hints, ghost text, color boxes) moves every later x of its line. Every column-to-x conversion goes through the line layout of `app/src/editor/injected_text.rs`.
- Text input from the OS (IME, dead keys) arrives through GPUI's input handler in `app/src/workbench/text_input.rs`, after keybindings.
- A scroll of the editor notifies only the editor part view ([workbench.md](workbench.md), "Layout").

**Invariant:** a row's listeners carry the model line of the frame the row was drawn in, so they check it against the model before they use it (`app/src/workbench/editor_view.rs::row_line_active`). An input message that arrives after an edit and before the next frame reaches the old row, whose line the model may no longer have; laying that line out panics, and on Windows the listener runs inside the window procedure, where a panic cannot unwind and aborts the app.

## Language features

Hover, completion, code actions, rename and the others are requests to the extension host. The workbench asks through `app/src/host_sync.rs::call` and draws the answer: `app/src/workbench/content_hover.rs`, `app/src/workbench/suggest_controller.rs`, `app/src/workbench/code_actions.rs`, `app/src/workbench/rename.rs`. Request timing follows upstream's debounce (`app/src/language_feature_debounce.rs`).

A late answer is handled as the feature's upstream controller handles it: dropped after a version check, or moved through the model's edit log. A request made with `app/src/host_sync.rs::call_cancellable` is cancelled in the host when its receiver is dropped.

## The budget

Typing in a 52000-line file must take under 16 ms per edit at p95. The check is `app/src/syntax.rs::typing_latency_on_a_large_file`. A scroll frame of the editor must take under 8 ms: `app/src/workbench/scroll_frame_time.rs::editor_scroll_frame_time`. [performance.md](performance.md) has the commands.
