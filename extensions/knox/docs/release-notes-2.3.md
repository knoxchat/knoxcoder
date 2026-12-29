# Knox 2.3

Full detail is in `CHANGELOG.md`; upgrade steps in [upgrade.md](upgrade.md); caveats in [known-issues.md](known-issues.md).

## 2.3.6

- **Memory Brain repairs.** Memory injects what answers the question and learns from what helped: changed facts supersede old ones, earlier conversations of the project are searchable, a deleted chat erases its turns, and the Memory Brain switch is honoured on every path.
- **Memory Brain recall.** Standing preferences in every prompt, "where did we leave off?", memories tied to the code they describe, memories found by words they do not contain, and the turns around a recalled turn. Retrieval stays local and lexical.
- **Memory Brain learning.** Extraction once a conversation is idle, single-valued facts replaced by a new value, derived memories forgotten with their source, and credit only for citations the answer uses.
- **Project identity.** A project's memories survive a moved, renamed, or re-cloned folder. Two clones of one repository share one memory.
- **Editor host VS Code 1.151.1.** Electron 43.8.13, npm, no Copilot, chat, or telemetry.
- **knoxos.com.** The Knox provider, sign-in, and links use knoxos.com. A saved knox.chat or knoxstudio.ai API base keeps working.

## 2.3.5

- **Editor host VS Code 1.150.0.** Electron 43.8.13, npm (not pnpm), no Copilot, chat, or telemetry. Knox Agent stays isolated from upstream AI.
- **Knox chrome after the host merge.** Title bar keeps Knox Settings and the sidebar / panel / secondary-side-bar toggles. Knox fills the secondary side bar without a chat-icon tab.
- **Updates.** Help > Check for Updates reads GitHub `latest-*.json` again and uses the centered KnoxCoder dialog.
- **Auto write-then-run.** Auto no longer prompts Deny / Always / Approve for a terminal command after a file write.
- **Editor tab close.** Compact close X on the filename row (the 1.150 `close-small` glyph is missing from the Knox icon font).
- **Packaging.** Desktop tunnel compiles without leftover agent-host CLI; Linux desktop CI vendors four tree-sitter wasm files.

## 2.3.4

- **Knox Department (experimental, off by default).** Turns Knox into a small software organisation inside the editor. Head of Engineering files work; standing seats ship through tickets, reviews, and a merge queue. Off until `knoxchat.org.enabled`.
- **Editor host VS Code 1.148.0.** Electron 43.8.10, npm (not pnpm), no Copilot, chat, or telemetry. Knox Agent stays isolated from upstream AI.
- **Settings > Models Connect.** Connect appears on the hovered catalog row, not as a toolbar button.
- **npm 11 project config.** Native node-gyp pins live in `package.json#nativeBuild`.
- **Packaging and CI.** Darwin ARM64 minify skips npm `.bin` shims; macOS signing uses the login keychain; Windows npm ci uses Electron header overlays; tree-sitter wasm tests fetch binaries under `ignore-scripts`.

## 2.3.3

- **Agent-only Knox Agent.** Chat session mode and Ask permission are gone. The permission bar is Edits / Auto. The composer model is used for every action.
- **Add Model in Settings > Models.** The catalog no longer overlays chat. Connect is one-shot per model. The Models tab is a compact catalog.
- **Harness judgments.** TypeSafe Jev and Google Gemini Decision 1. Settings and the status bar chip describe judgments rather than Jev alone.
- **tsrs 0.25.0.** Native TypeScript 7 CLI, gulp compile, and the layers checker use [tsrs](https://github.com/oxc-project/tsrs) `0.25.0-ts7.1.0-beta`, which ships `@tsrs/win32-arm64`.
- **Composer IME and reasoning effort.** Chinese IME composition stays intact. Reasoning effort None is honored; user parts are no longer flattened to `[object Object]`.

## 2.3.2

- **Memory Brain Rev 2.** Write path, forgetting, calibration, erasure, and a release gate on the 2.3.0 rewrite. Retrieval stays local lexical (no embeddings). Overview shows `ε_Ω` and the five invariant chips.
- **tsrs typecheck.** Native TypeScript 7 CLI, gulp compile, and the layers checker run [tsrs](https://github.com/oxc-project/tsrs) instead of Go `tsc`.
- **Editor host VS Code 1.145.2.** Electron 43.8.3, without Copilot or telemetry. Knox Agent stays isolated from upstream AI.
- **Update Available popup.** Centered dialog with version, size, GitHub release notes, and Skip Version / Later / Download & Install.
- **Retrieve stays O(log N).** Graph, trigram, semantic, episodic, and ripgrep no longer `COUNT(*)` the store. Rec-vs-N gates growth on p50.

## 2.3.1

- **Title-bar History and Settings.** Conversation History and Settings sit with Memory and Checkpoint. Tools, Prompts, Rules, and Models live in the Settings sidebar; the composer stays a send row.
- **Composer chrome.** Hide-panel and transcript scroll sit between New chat and Auto. Gathering context is on the agent meter. Model and Send icons match the Memory brain size.
- **Send during a live turn or Ask User.** Send and Cancel stay on the composer while a turn streams. A generated question no longer looks like a live turn or blocks submit.
- **README.** Product brief for KnoxCoder and native Knox (no gallery / data-directory packaging note).

## 2.3.0

- **Memory Brain rewrite.** Stored memory is unbounded (`C_addr`); each model call is a bounded context (`C_use ≤ W` of the routed model). Success is measured recall, not a bigger inject number. Retrieval stays local lexical — no embeddings.
- Lossless store: archive + tombstone instead of DELETE; summaries are pointers; original `content` stays.
- Value / R tiers and FSRS on cited+helpful or harmful use only. Retrieve and inject do not raise stability.
- Four-channel RRF (lexical, ripgrep, graph, tree). Importance cannot resurrect `rel=0`.
- Inject against the routed window (`W_mem` after system, goal, recent turns, and output). Recipes and checkpoints count as Memory Brain leaves.
- Overview is stored-vs-window (`C_addr` vs `C_use / W`) with Rec / `H_0.85` / `σ` / `ε_*`. Disk default is 1 GiB.
- Chat recipe save/skip notices stay on Memory → Recipes.
- Rec-vs-N leftover scan and latency gates, Jev status bar matches the Settings toggle, and pinning an editor no longer trips ResizeObserver.

## Not in 2.3

MCP, vector embeddings, env API keys, and P4 extras (browser, headless CLI).

## Verification

SHA-256 sums for every asset are in `SHA256SUMS` on the Release page.
