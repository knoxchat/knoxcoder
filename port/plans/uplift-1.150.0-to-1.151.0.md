# Uplift from VS Code 1.150.0 to 1.151.0

Issue: rscode#663 (`wayfinder:map`), with rscode#664 (research, @vscode/diff), rscode#665 (grilling, `withLock`), rscode#666 (setup) and rscode#667 to rscode#678 (one per milestone below). Ledger: "M33 uplift to VS Code 1.151.0" in `port/ledger/done.md`. AI, agents, sessions, telemetry, sign-in, remote, experiments and the integrated browser are skipped by decision (section 4).

## 1. Summary

The 1.151.0 tag points to `b0a88f1ae0e`, the same commit of `release/1.151` used for the plan. Its merge base with 1.150.0 is `87593d0f2b5`. Rerunning `bun port/tools/ledger/uplift-diff.ts b0a88f1ae0e 1.150.0` gave the same six groups below.

323 commits reach `release/1.151` after 1.150.0 (`git log --no-merges 1.150.0..origin/release/1.151`); 303 touch `src/vs`, `src/vscode-dts`, `extensions` or `product.json`, and 182 of those touch only agents, sessions or chat. Upstream changes 1,770 files there (+116,321/-17,410). Each item below names its upstream pull request (`#NNNNNN`), so `git -C upstream log --grep '#NNNNNN' 1.150.0..origin/release/1.151` finds the commit to read.

`bun port/tools/ledger/uplift-diff.ts origin/release/1.151 1.150.0` (lines added plus deleted, tests included):

| group | rows | lines |
|-------|------|-------|
| to port (row not removed) | 95 | 12,044 |
| new upstream unit, no ledger row | 2 | 194 (`MainThreadExtensionLocks`, `MainThreadGitExtensionService`) |
| removed by decision | 26 | 46,064 |
| tests only | 6 | test files only |
| API typings | 3 | 73 |
| not mapped | 41 folders | `src/vs/sessions` 247 files (37,976 lines, agents window), workbench shell files |

Seven commits of the range are already in 1.150.0 as cherry-picks of `release/1.150` (`git cherry 1.150.0 origin/release/1.151 87593d0f2b5`), among them the 1.149.1 security fixes (#352617) and Markdown Editor 0.0.2-193 (#352376): their net diff is empty and they are not items. Every commit that touches a file outside "removed by decision" (118 commits, 594 files) has a verdict below; shared files that only agents, sessions or chat use (quick tree, `actionList` toggles, `shouldInlineSubmenu` toolbars, `dockToBottom` quick input, command walkthroughs) are skip.

Triage counted per upstream commit without tests:

```
port      about 9,600 lines: about 5,300 TypeScript lines in kept units to mirror in Rust
          (6,100 with ExtensionContext.withLock, rscode#665),
          about 4,300 that arrive with the reference's extensions
          (pdf-preview, Markdown Editor 0.0.2-198, mermaid flowchart editing, github, npm, git,
          Modern icons, KaTeX 0.16.47), and js-debug 1.140.1 to 1.151.0
skip      about 3,000 lines inside kept rows (testing chat integration, Copilot managed settings,
          agents configuration, telemetry, aiToolUsage, notifications of the Agents window, Level Up walkthrough)
          + 37,976 src/vs/sessions + 46,064 removed rows
n/a       about 3,500 lines (the editorView GPU renderer, the unused management modal 2,837,
          web extension host, Electron main, IPC, Windows watcher, test runners)
```

No `MainContext` or `ExtHostContext` proxy is added or removed. Changed shapes: `MainThreadCustomEditorsShape` and `ExtHostCustomEditorsShape` (`supportsOutline`, `$onDidChangeCustomEditorOutline`, `$resolveCustomEditorOutline`, `$revealCustomEditorOutlineSymbol`), `MainThreadExtensionServiceShape` and `ExtHostExtensionServiceShape` (`$acquireExtensionLock`, `$releaseExtensionLock`, `$drainExtensionLocks`), `ExtHostTreeViewsShape.$getChildren` (per-item `ITreeChildrenErrorDto`), the open options of `$openUri` (`openInModal`), and `MainThreadGitExtensionService` loses `$diffBetweenWithStats*` (removed row). Stable `vscode.d.ts` does not change.

The larger items: named layouts get settings per layout with a Layout tab in the Settings editor and a single layout control button in the title bar; the PDF Preview gets a toolbar, a find widget and sections as symbols (the new `customEditorOutline` proposal: Go to Symbol in Editor, breadcrumbs and the Outline of a custom editor); the default diff algorithm becomes `advanced-wasm` (@vscode/diff); editor group arrow chords repeat for a second; a context menu on the comment gutter glyph and a growing floating comment input; the terminal tab's Edit Tab... opens an Appearance editor.

## 2. Setup

1. On the Studio: check out the 1.151.0 tag (or `release/1.151` until it exists) in the reference checkout, `npm ci`, compile it and its extensions (port/notes.md "Reference"). Run `port/tools/build/fetch-builtin-extensions` again: it brings js-debug 1.151.0 (from 1.140.1, #353203), pdf-preview, markdown-language-features (Markdown Editor 0.0.2-198, KaTeX 0.16.47), markdown-math, mermaid-markdown-features, github, npm, git, theme-modern-icons and typescript-language-features.
2. Move upstream: `git -C upstream fetch origin tag 1.151.0 --no-tags`, then `git -C upstream checkout 1.151.0`.
3. Patches: `git -C upstream apply --check port/patches/*.patch`, then `port/tools/build/build-exthost`.
4. `bun port/tools/generate/gen-proxy-ids.ts`: no proxy moves; the changed signatures are items of section 3. Check: `port/tools/checks/cargo-test -p exthost`, then exthost-probe on Bun and Node.
5. Reference dumps again (`port/tools/generate/dump-settings`, `ref-commands`, `ref-contextmenu`, `ref-menubar`). New settings: `workbench.editor.openLinksInModalOnMiddleClick` (default false), `markdown.editor.insertActions.enabled` (default false); removed: `workbench.appearanceCustomization.layout`; changed default: `diffEditor.diffAlgorithm` to `advanced-wasm`. New Markdown Editor commands and keys: Toggle Bold, Italic, Inline Code, Link, Open Insert Menu (Cmd+., Alt+Insert). The imageCarousel settings only move files.
6. Refresh the pixel-check baseline and the api-tests reference numbers (`port/results/extensions/api-tests-reference.md`); the api-tests add `withLock.test.ts` (rscode#665) and `browser.cdp.test.ts` cases (integrated browser, skipped).
7. Bump the version to 1.151.0: `VERSION` in `native/crates/app/src/main.rs`, the ledger header, `release` in `port/product.json` back to 1. `bun port/tools/ledger/gen-ledger.ts` for the new row of section 3.
8. `bun port/tools/ledger/uplift-diff.ts 1.151.0 1.150.0` once more and compare with section 1.

## 3. Work items by milestone

### M7 Syntax colors and themes

- [x] rscode#681: `platform/theme`, `editor/contrib/find`, `codeAction`, `notebook`, `searchEditor`, about 55 lines (#352678): high contrast themes get find match colors (`editor.findMatchHighlightBackground` and its border from `contrastActiveBorder`, `editor.findMatchForeground` and `editor.findMatchHighlightForeground` white or black); the find match foregrounds paint as inline classes, also on the quick fix edit highlight; notebook find uses `findMatchHighlightBackground` for other matches and `findMatchBackground` for the current one (they were swapped). Check: `port/tools/checks/cargo-test -p app theme` with defaultThemeColors.test.ts; ui-pair of the find widget in HC Dark and HC Light.
- [x] rscode#682: `extension/theme-defaults`, `modernUI`, 6 lines: Dark 2026 tab and panel borders `#2A2B2C` to `#242526` (#353057). Check: ui-pair of the panel in Dark 2026.

### M8 Editor and editing commands

- [x] rscode#683: `workbench/parts/editor`, about 80 lines: Fit tabs are as wide as their label up to 400px and truncate past it, also with wrapped and sticky tabs (#350299). Check: `port/tools/checks/cargo-test -p app tabs` with the multiEditorTabsControl.test.ts cases; ui-pair of a long tab label with `workbench.editor.tabSizing` fit.
- [x] rscode#684: `editor/contrib/comment`, `editor/contrib/linesOperations`, 10 lines: no second space after a comment token that ends with a space, such as `@REM ` (#352902); Reverse Lines no longer fails on an empty file or duplicates the last line of a one-line selection (#350940). Check: `port/tools/checks/cargo-test -p app line_comment lines_operations` with the new upstream cases.
- [x] rscode#685: `workbench/services/editor`, `editorTypePicker.ts`, `contextkeys.ts`, about 150 lines: Reopen Editor With on an untitled file lists only editors that can open it (#352732); the editor type picker hides when the active editor is not among the matched ones, omits Set Default for resources without an extension, and tells text-backed from binary custom editors (`EditorInputCapabilities.UsesTextModel`, #352734). Check: `port/tools/checks/cargo-test -p app editor_type_picker reopen_with`.
- [x] rscode#686: `workbench.editor.openLinksInModalOnMiddleClick` (#352736, default false): with it on, a middle click on a link in rendered markdown (hovers, the Markdown Editor) opens the target in the modal editor; `$openUri` takes `openInModal`. Check: `port/tools/checks/cargo-test -p app modal_editor hover` with a middle-click case.
- [x] rscode#687: Default diff algorithm `advanced-wasm` (#352926, @vscode/diff 0.0.2-176): diff editor, merge editor, quick diff, notebook diff, test results diff. Port the package mode of `dist/api.js` into `native/crates/diff` (port/notes.md "VS Code 1.151.0: @vscode/diff"). Check: `port/tools/checks/cargo-test -p diff` against @vscode/diff's output.
- n/a: the editorView GPU renderer (#353031, #353029, #353019); `animation-duration: 0` to `0s` (#350222), the same in both.

### M9 Keybindings and lists

- [x] rscode#688: `platform/keybinding`, `workbench/services/keybinding`, `editorActions.ts`, about 240 lines (#352455): default keybindings get a `repeat` context; after Cmd+K Cmd+arrow (Focus editor group) or Cmd+K arrow (Move editor group) the last chord pressed alone, or another arrow with the same modifiers, runs again for one second, each repeat restarts the second, any other key or a mouse down ends it; user and extension keybindings never repeat; the editor accessibility help names it. The session grid half is skipped. Check: `port/tools/checks/cargo-test -p app keybinding` with keybindingRepeat.test.ts and abstractKeybindingService.test.ts cases.
- [x] rscode#689: `base/browser` list, `listCommands.ts`, about 35 lines: Shift+Arrow from a selectable item outside the selection starts a new selection from it (#352020). Check: `port/tools/checks/cargo-test -p app list` with listCommands.test.ts cases.
- Skipped: quick tree active items (#352265, `createQuickTree` has only chat callers), Reset Menu of inlined submenus (#352391, only chat inlines submenus), `dockToBottom` and anchored quick input changes (#352516, #353036, phone and sessions).

### M10 Settings and variables

- [x] rscode#690: Named layouts settings per layout (#352790, about 1,170 lines across `layout.ts`, `preferences`, `configuration`, `namedLayouts`): with `workbench.namedLayouts.enabled` (experimental, default off) each named layout holds its own settings, written by the Settings editor's new Layout tab and stored with the layout; a layout that hides the status bar or activity bar applies once the grid exists. Check: `port/tools/checks/cargo-test -p app named_layouts settings_editor` and `-p config` with the configurationModels.test.ts, configurationEditing.test.ts and namedLayouts tests.
- [x] rscode#691: `configurationResolver`: `${pathListSeparator}` and its alias `${:}` (#352913); `${input:}`, `${env:}`, `${config:}` values containing `$&` or `$$` are inserted as they are (#350976). Check: `port/tools/checks/cargo-test -p config variables` with configurationVariables.test.ts and configurationResolverService.test.ts cases.
- [x] rscode#692: Icon pickers (profiles, appearance) drop small and compact codicon variants (#352674). Check: `port/tools/checks/cargo-test -p app profile_icon` with iconPicker.test.ts.

### M11 Workbench layout, editors and dialogs

- [x] rscode#693: Named layouts in the title bar (#352187, about 275 lines): while named layouts are on, the layout control is one button titled with the active layout; its menu lists the layouts (active checked), the side bars and the panel, Layout Density (moved from the Manage menu) and save, new, rename, delete, customize. Check: `port/tools/checks/cargo-test -p app named_layouts title_bar`; ui-pair of the menu with two layouts.
- [x] rscode#694: `editorPart.ts`, `editorGroupView.ts`, about 135 lines: applying an editor part state disposes the unsaved editors it restored a copy of, once the copy holds the document, and keeps them when the copy closes or fails (#352387, #352608). Check: `port/tools/checks/cargo-test -p app editor_part` with the editorGroupsService.test.ts cases.
- [x] rscode#695: Custom dialogs take `&&` access keys (#352093): outside macOS Alt+key presses the button, the key is underlined while Alt is held, `aria-keyshortcuts` names it. With M23 and M24. Check: `port/tools/checks/cargo-test -p app dialog` with dialog.test.ts cases.
- Skipped: notifications in the Agents window (#352495, #353058); their shared changes (center positioning by the activity bar column, a closing transition) only act in the Agents window.

### M12 Files, dialogs and links

- [x] rscode#696: Simple file dialog keeps what was typed at the create folder prompt (#352577); an external link longer than 1,000 characters is confirmed in the custom dialog (#353022); a dropped native path is read as a file path, not a URI (#352441). Check: `port/tools/checks/cargo-test -p app simple_file_dialog open_external` with simpleFileDialog.test.ts and trustedDomainsValidator.test.ts cases.
- [x] rscode#697: Modern Color file icons (#352486): arrives with the extension. Check: ui-pair of the Explorer with the color variant.
- n/a: Windows watcher backslash excludes (#352438), no counterpart in the Rust watcher; recheck under M24.

### M13 Comments and hovers

- [x] rscode#698: `workbench/contrib/comments`, about 340 lines: a context menu on the comment gutter glyph (#352925, new `MenuId.CommentGlyphContext` with Toggle Editor Commenting, Collapse All Comments and Expand All Comments); the floating comment input grows with its text (#351593); a restored draft survives the reply editor's init (#351997). The comment usage telemetry (#352895) is skipped. Check: `port/tools/checks/cargo-test -p app comments` with commentsController.test.ts, commentReply.test.ts and commentThreadFloatingWidget.test.ts cases; ui-pair of the floating widget with a long draft.
- [x] rscode#699: `platform/hover` `hoverWidget.ts`: Tab in a hover whose actions render after it shows sets up the focus trap then (#352029, shared part of a sessions commit). Check: `port/tools/checks/cargo-test -p app hover`.

### M14 Source control

- [x] rscode#700: `workbench/contrib/scm`, `base/common/resourceTree.ts`: no duplicate-timestamp bar on focused and selected artifacts of the Repositories view (#352542); a folder that holds its own element keeps it when its last child is deleted (#349880). Check: `port/tools/checks/cargo-test -p app scm scm_tree` with resourceTree.test.ts.
- [x] rscode#701: github and git extensions: Copy vscode.dev Link only for files in a repository (#352589); git ignores setting changes outside `git.*` (#352614). They arrive with the extensions. Check: `port/tools/extensions/extension-tests git`, `port/tools/extensions/extension-tests github` and `port/tools/checks/cargo-test -p app the_github_share_items`.
- Skipped: open structural changes at the first change (#352806, `scm.structuralDiff.enabled` stays skipped as in M29).

### M15 Terminal

- [x] rscode#702: Link ranges of wrapped wide characters (#352446, about 280 lines): UTF-16 link offsets map to the rows and cells xterm renders, so a wrapped file name is clickable through its last character. Check: `port/tools/checks/cargo-test -p app terminal_links` with terminalLinkHelpers.test.ts cases.
- [x] rscode#703: Appearance customization (#352304, about 1,800 lines, experimental `workbench.appearanceCustomization.enabled`): the terminal tab menu item becomes Edit Tab..., which opens an Appearance editor (`AppearanceEditorInput`, a modal editor with name, color and icon and a Save button); `workbench.appearanceCustomization.layout` goes away. The session group half is skipped. Check: `port/tools/checks/cargo-test -p app appearance_customization` with appearanceCustomization.test.ts and terminalActions.test.ts cases.
- [x] rscode#704: npm audit terminal quick fixes (#352910): arrives with the extension; the port's terminal quick fix side answers it. Check: run `npm audit` in a project with a vulnerability.
- n/a: the terminal decoration menu leak (#352274), the port registers no menu items per decoration.

### M16 Debug

- [x] rscode#678: js-debug 1.140.1 to 1.151.0 (#353203): arrives with `fetch-builtin-extensions`. Check: api-tests debug suites and a Node launch with a breakpoint.

### M17 Custom editors, PDF, Markdown, notebooks

- [x] rscode#705: `customEditorOutline` proposal (#352742, about 580 lines): a custom editor provides symbols; Go to Symbol in Editor, the breadcrumbs and the Outline show them with the symbol at the top of the view active, reveal them in place or to the side; pdf-preview lists PDF sections and Go to Section runs Go to Symbol in Editor. Check: `port/tools/checks/cargo-test -p app custom_editors outline` with mainThreadCustomEditors.test.ts, customEditorOutline.test.ts and gotoSymbolQuickAccess.test.ts cases; open a PDF with bookmarks.
- [x] rscode#706: PDF Preview (#352740, #352741, #352258, #351787, #352282, #352283): page and zoom toolbar, a find widget like the editor's, zoom with Ctrl and the wheel only, theme colors follow theme changes, no Save As button. Arrives with the extension. Check: open a `.pdf`, find, zoom, switch theme.
- [x] rscode#707: Markdown Editor 0.0.2-198 (#342135, #352788): insert actions behind `markdown.editor.insertActions.enabled`, the formatting commands and keys of setup step 5, contributed block snippets (`markdown.codeBlockEditorProviders` `insertActions`); its telemetry is skipped. Mermaid interactive flowchart editing (#352005, experimental). Arrive with the extensions.
- [x] rscode#708: A restored webview whose extension is unavailable shows an error instead of loading forever (#352573). Check: `port/tools/checks/cargo-test -p app webview_panels` with the mainThreadWebviewPanels.test.ts case.
- [x] rscode#709: Notebook accessible view with "Cell X of Y" and next and previous cell navigation (#351845). The port has no notebook provider in `workbench/accessible_view.rs` (notebookAccessibleView.ts was not ported before 1.151): port it with this change or record the gap on the notebook row. Check: `port/tools/checks/cargo-test -p app accessible_view` with notebookAccessibleView.test.ts cases.
- n/a: the notebook cell language cache leak (#352273): `notebook_status_bar.rs` keys its items by cell and drops them with the cell; confirm while porting.

### M18 Extensions and the extension host

- [x] rscode#710: Tree views (#352406, #352575): `$getChildren` answers a per-item `ITreeChildrenErrorDto` so one failing item does not fail the others; an empty tree with a drop controller replaces the no-data-provider message once its provider arrives and accepts drops. Check: `port/tools/checks/cargo-test -p app tree_view` with mainThreadTreeViews.test.ts and treeview.test.ts cases; api-tests `tree.test.ts`.
- [x] rscode#711: `ExtensionContext.withLock` (#352863, `mainThreadExtensionLocks.ts` on `mainthread/MainThreadExtensionService`): only `vscode-api-tests` uses it. Ported (Artur on rscode#665): one app-wide lock table in the Rust process. Check: api-tests `withLock.test.ts`.

## 4. Skipped

- Agents mode, sessions and chat: `src/vs/sessions` 37,976, `workbench/contrib/chat` 16,124, `platform/agentHost` 15,568, `workbench/contrib/sessions` 12,632, `services/agentHost`, `services/sessions`, `sessionChanges`, `parts/sessions`, `extension/copilot`, testing chat integration (#352586), model picker policies (#352599), Level Up with Copilot and its command walkthroughs (#352808), agents configuration (#351574), the session grid half of #352455, the sessions parts of shared files (#352516, #353036, #352497, #352505, #352391, #352495, #353058, #352415).
- Telemetry: crash attribution to experiments (#353007), GPU renderer at startup (#353016), ShipIt update telemetry (#352954), comment usage (#352895), Markdown Editor telemetry, pseudonymized endpoints (#352396).
- AI tool usage: `aiToolUsage` (#352622, #352598).
- Remote and tunnels: `remoteTunnel`, `platform/tunnel` (#353111 certificates), the web remote extension host (#353117).
- Sign-in and accounts: `platform/github` SSO retries (#352590), `services/accounts`, `microsoft-authentication`.
- Microsoft services and experiments: `assignment`, `customizationMarketplace`, `networkFilter`, Copilot managed settings in `platform/policy`.
- Integrated browser: `platform/browserView` CDP targets (#352820), api-tests `browser.cdp.test.ts`.
- n/a: editorView GPU renderer, the management modal (#352659, no consumer outside Automations), IPC decode (#351601), test runner cleanups (#352811, #352592, #352623), macOS 13/14 and Linux arm32 update switches (#353143, the port has its own feed), KaTeX snapshots of `workbench/contrib/markdown` (the port renders math only through the extensions).
- Already in 1.150.0: the 1.149.1 security fixes (#352617), Markdown Editor 0.0.2-193 (#352376), @vscode/diff 0.0.2-175 (#352377).

## 5. Sessions

About 5,300 TypeScript lines to read (6,100 with `withLock`), about 2,500 Rust lines to write, plus the setup. Three sessions:

| session | scope | starts after |
|---------|-------|--------------|
| 1 | setup (section 2), then M7, M8 (without the diff algorithm), M9, M12, M14, M16 | the 1.151.0 tag |
| 2 | M10, M11 (named layouts both halves), M13 | session 1's upstream move |
| 3 | M15, M17, M18, then the diff algorithm (M8) after rscode#664 | session 1's upstream move |

Sessions 2 and 3 can run in parallel worktrees.

## 6. Done when

The ledger header names 1.151.0. Every item of section 3 is `verified`, `removed` or `n/a` in its row again. The full check passes against the 1.151.0 reference: api-tests whole folder, pixel-check, `cargo test`, settings-check.

Checked on 2026-12-15 at 7f374f3c56c with VS Code 1.151.0 (b0a88f1ae0e). 4,906 Rust tests passed across all 11 crates, with 32 ignored in the app. Workspace Clippy passed with warnings denied, as did the ledger, documentation and whitespace checks. See `port/results/extensions/api-tests.md` for the scope of the API and settings checks, `port/results/appearance/pixels.md` for the visual comparison and `port/ledger/done.md` for each of the 39 rows.
