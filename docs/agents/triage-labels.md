# Triage Labels

The skills speak in terms of five canonical triage roles. This file maps those roles to the actual label strings used in this repo's issue tracker.

| Label in mattpocock/skills | Label in our tracker | Meaning                                  |
| -------------------------- | -------------------- | ---------------------------------------- |
| `needs-triage`             | `needs-triage`       | Maintainer needs to evaluate this issue  |
| `needs-info`               | `needs more info`    | Waiting on reporter for more information |
| `ready-for-agent`          | `ready-for-agent`    | Fully specified, ready for an AFK agent  |
| `ready-for-human`          | `ready-for-human`    | Requires human implementation            |
| `wontfix`                  | `wontfix`            | Will not be actioned                     |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the corresponding label string from this table.

Edit the "Label in our tracker" column to match whatever vocabulary you actually use.

## Platform, layer and signal labels

An issue that shows on some platforms only gets one label per affected platform: `platform:linux`, `platform:macos`, `platform:windows`. An issue on every platform, including one filed as All/Cross-platform, gets none. `port/rscode/github/workflows/issue-labels.yml` sets `platform:*` and `area:*` from the bug report's Platform and Area fields (no area when the answer is Unsure). The same workflow adds `bug` or `feat` and `needs-triage` to an issue opened with a form's text outside the web form (`gh`, the API), which GitHub leaves unlabeled.

`area:performance` is the performance label. The bare names `linux`, `macos`, `windows` and `performance` are outside this taxonomy. The review bot may still add those bare names to a pull request from its file names (`.agents/skills/pr/SKILL.md`).

Layer labels, from the tree the change edits: `layer:native` (`native`), `layer:port` (`port`, `extensions`), `layer:infra` (`.github`, `nix`, `site`, `flake.nix`, `flake.lock`).

Signal labels, set by a person or an agent, not by path: `risk:high` when the change touches `unsafe`, the extension-host protocol, updates, signing, or a hot path in `docs/performance.md`; `needs-repro` when a bug has no minimal reproduction and no clear expected behavior.

`port/rscode/github/workflows/labeler.yml` adds `layer:*` and the high-confidence `area:*` labels on a pull request, including a pull request from a fork. It reads `port/rscode/github/labeler.yml` from the base branch and does not check out the pull request. `area:ai` and `area:remote` have no path rule: those parts are removed (`port/notes.md`, Copilot Chat).

## Area-to-codebase map

The nineteen `area:*` labels, the directories to open, and the first command to run. Paths match `native/Cargo.toml` and the files under `native/crates`. Commands match `docs/testing.md` and `port/rscode/github/workflows/ci.yml`: `port/tools/checks/cargo-test` fails when the filter matches nothing, and a GUI command runs as `port/tools/infra/studio --lane '<command>'`. A change that also edits a ledger row runs `bun port/tools/ledger/ledger-check.ts`. A change to a document runs `bun port/tools/ci/docs-check.ts`. The file-level rules are `port/rscode/github/labeler.yml`.

| Label | Meaning | Code | Verify |
|---|---|---|---|
| `area:editor` | Code editor, diff and merge editors, minimap, decorations | `native/crates/app/src/editor.rs`, `native/crates/app/src/editor`, `native/crates/app/src/workbench/editor_view.rs`, `native/crates/diff`, `docs/editor.md` | `port/tools/checks/cargo-test -p app editor::` and `port/tools/checks/cargo-test -p diff` |
| `area:workbench` | Tabs, editor groups, side bar, activity bar, menus, title bar, themes | `native/crates/app/src/workbench/layout.rs`, `native/crates/app/src/workbench/part_view.rs`, `native/crates/app/src/workbench/editor_groups.rs`, `native/crates/app/src/editor_grid.rs`, `native/crates/app/src/menus.rs`, `native/crates/app/src/theme.rs`, `docs/workbench.md` | `port/tools/checks/cargo-test -p app workbench::layout` |
| `area:extensions` | Extensions view, marketplace, extension host, extension API | `native/crates/exthost`, `native/crates/app/src/extensions_model.rs`, `native/crates/app/src/host_sync.rs`, `port/patches`, `port/tools/extensions`, `docs/extension-host.md`, `docs/extensions.md` | `port/tools/checks/cargo-test -p exthost`. The API suite is `port/tools/extensions/api-tests` on a GUI lane |
| `area:webviews` | Webviews and webview panels or views | `native/crates/app/src/webview.rs`, `native/crates/app/src/webview`, `docs/webviews.md` | `port/tools/checks/cargo-test -p app webview::` |
| `area:window-platform` | Native window and OS integration | `native/crates/app/src/win32.rs`, `native/crates/app/src/x11.rs`, `native/crates/app/src/dialog.rs`, `native/crates/app/src/launch.rs`, `native/crates/app/src/windows_state.rs`, `docs/platform.md` | `port/tools/checks/cargo-test -p app dialog::` |
| `area:performance` | CPU or memory that is not one feature | `native/crates/app/src/perf.rs`, `native/crates/app/src/workbench/scroll_frame_time.rs`, `port/tools/perf`, `port/budgets.json`, `docs/performance.md` | `port/tools/checks/cargo-test -p app scroll_frame_time`. A whole-app run is `port/tools/perf/bench` |
| `area:workspace-files` | Files, folders, watching, session restore, CLI | `native/crates/files`, `native/crates/app/src/explorer.rs`, `native/crates/app/src/backups.rs`, `native/crates/app/src/file_dialog.rs`, `docs/files-and-search.md` | `port/tools/checks/cargo-test -p files` and `port/tools/checks/cargo-test -p app explorer::` |
| `area:terminal` | Integrated terminal, PTY, terminal input | `native/crates/app/src/terminal.rs`, `native/crates/app/src/terminal`, `native/crates/ghostty_vt`, `native/crates/app/src/workbench/terminal_view.rs`, `docs/terminal.md` | `port/tools/checks/cargo-test -p app terminal::` and `port/tools/checks/cargo-test -p ghostty_vt` |
| `area:localization` | Display language, translations, language packs | `native/crates/app/src/nls.rs`, `native/crates/app/src/nls`, `native/crates/exthost/src/language_packs.rs`, `port/tools/translation` | `port/tools/checks/cargo-test -p app nls::` and `port/tools/checks/cargo-test -p exthost language_packs` |
| `area:install-updates` | Packaging, installers, distribution, updates | `native/crates/app/src/update.rs`, `native/crates/app/src/update`, `port/tools/release`, `port/tools/package`, `port/product.json`, `docs/packaging.md` | `port/tools/checks/cargo-test -p app update::` |
| `area:git-scm` | Source Control, Git, staging, blame, SCM graph | `native/crates/app/src/scm.rs`, `native/crates/app/src/scm_history.rs`, `native/crates/app/src/workbench/scm_view.rs`, `docs/scm.md` | `port/tools/checks/cargo-test -p app scm::` |
| `area:settings-keybindings` | Settings, keybindings, keyboard layouts | `native/crates/config`, `native/crates/storage`, `native/crates/app/src/keybindings.rs`, `native/crates/app/src/settings_editor.rs`, `docs/settings-and-storage.md` | `port/tools/checks/cargo-test -p config`, `port/tools/checks/cargo-test -p storage` and `port/tools/checks/cargo-test -p app keybindings::` |
| `area:debug-tasks` | Debugging, tasks, testing, Problems | `native/crates/app/src/debug.rs`, `native/crates/app/src/debug`, `native/crates/app/src/tasks.rs`, `native/crates/app/src/testing.rs`, `docs/debug.md`, `docs/test-explorer.md` | `port/tools/checks/cargo-test -p app debug::` and `port/tools/checks/cargo-test -p app tasks::` |
| `area:rendering` | GPUI drawing and drawing primitives | `native/vendor/gpui-fast`, `native/crates/pixeldiff`, `native/crates/app/src/workbench/part_view.rs`, `port/tools/ui/pixel-check` | `port/tools/checks/cargo-test -p pixeldiff`. A picture change also runs `port/tools/ui/pixel-check` on a GUI lane |
| `area:ai` | AI chat and agent extensions | No folder of its own. Chat, language models, MCP and Copilot are removed. What remains is the editor surface `native/crates/app/src/workbench/inline_completions.rs` and `native/crates/app/src/ghost_text.rs` | `port/tools/checks/cargo-test -p app inline_completions` |
| `area:notebooks` | Notebooks and Jupyter | `native/crates/app/src/notebook.rs`, `native/crates/app/src/notebook`, `docs/notebooks.md` | `port/tools/checks/cargo-test -p app notebook::` |
| `area:languages` | Grammars and language features | `native/crates/textmate`, `native/crates/treesitter`, `native/crates/app/src/languages.rs`, `native/crates/app/src/syntax.rs`, `docs/tree-sitter.md` | `port/tools/checks/cargo-test -p textmate`, `port/tools/checks/cargo-test -p treesitter` and `port/tools/checks/cargo-test -p app syntax::` |
| `area:remote` | Remote-SSH, WSL, remote servers | No folder of its own. Remote, SSH, WSL and tunnels are removed | `port/tools/checks/cargo-test -p app the_status_bar_has_no_remote_indicator` |
| `area:search` | Search and replace across files | `native/crates/search`, `native/crates/app/src/search_model.rs`, `native/crates/app/src/workbench/search_view.rs`, `docs/files-and-search.md` | `port/tools/checks/cargo-test -p search` and `port/tools/checks/cargo-test -p app search_model::` |

## Definition of ready for `ready-for-agent`

Add `ready-for-agent` only when every item below is true. Otherwise leave the issue on `needs-triage` or `needs more info`, or move it to `ready-for-human`.

- The expected behavior is stated. A bug also has a minimal reproduction: steps, the application version, and the platform. When either is missing, add `needs-repro` instead of `ready-for-agent`.
- One `area:*` label is set. A `layer:*` label is set when the side of the tree is known. A `platform:*` label is set only for a platform that actually shows the bug.
- Acceptance is a command from the map, or a narrower filter of that command, and the issue says what passing means.
- The work does not need a product decision, a signing secret, or a machine only a person can run. That work is `ready-for-human`. A pull request that is otherwise ready but still needs a run on macOS, Linux or Windows gets `pr:needs-verification`.
- `risk:high` is already set when the change touches `unsafe`, the extension-host protocol, updates, signing, or a hot path. An agent may still take that issue when the acceptance command is concrete, and the pull request carries the same label.
