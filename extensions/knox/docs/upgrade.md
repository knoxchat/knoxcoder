# Upgrading to Knox 2.1

Applies to upgrades from `1.138.x`, `2.0.0-beta`, `2.0.0`, `2.0.1`, `2.1.0`, `2.1.1` and `2.1.2`. From 2.0.x and 2.1.x there are no data migrations: your `~/.knoxcoder` data is used as is.

2.3.6 notes: Memory Brain repairs and new recall (standing preferences, "where did we leave off?", code-aware memories, extraction once a conversation is idle). A project is also known by its repository origin, so two clones share one memory; `brain.sqlite` gains tables and columns on first open and older readers still open it. Editor host VS Code 1.151.1 (Electron 43.8.13) without Copilot, chat, or telemetry. Knox endpoints move to knoxos.com; a saved `api.knox.chat` or `api.knoxstudio.ai` base keeps working. 2.3.5 notes: editor host VS Code 1.150.0 (Electron 43.8.13) without Copilot, chat, or telemetry. Knox stays on npm. Auto write-then-run no longer prompts. Title-bar Knox chrome after 1.150. GitHub update check and Knox update modal. Compact tab close X. 2.3.4 notes: Knox Department (experimental, off by default). Editor host VS Code 1.148.0 (Electron 43.8.10) without Copilot, chat, or telemetry. Knox stays on npm. Settings Models Connect on the hovered catalog row. 2.3.3 notes: Knox Agent is Agent-only (Chat and Ask modes are gone). One composer model for every action. Add Model lives in Settings > Models. Harness judgments add Gemini Decision 1. tsrs 0.25.0 ships Windows ARM64. Chinese IME composition and reasoning effort None stay intact. 2.3.2 notes: Memory Brain Rev 2 (write path, forgetting, calibration, erasure, proof gate), typecheck/emit with tsrs, editor host VS Code 1.145.2 (Electron 43.8.3) without Copilot or telemetry, and a centered Update Available popup. Retrieve stays O(log N). 2.3.1 notes: History and Settings sit in the title bar with Memory and Checkpoint; Tools, Prompts, Rules, and Models live in Settings so the composer stays a send row. Send stays available during a live turn and Ask User. 2.3 notes: Memory Brain rewrite — unbounded stored memory (`C_addr`), inject against the routed model window (`C_use ≤ W`), four-channel RRF (no embeddings), recipes/checkpoints as leaves, and measured Rec vs N. Opening a pre-2.3 `brain.sqlite` adds theorem columns plus `brain_summary_tree` and `brain_attribution`; older readers still open. Chat recipe save/skip notices stay on Memory → Recipes. 2.2 notes: Plan mode, background start, oracle-hold, auto-context, CJK sqlite FTS bigrams, and LSP promoted on classified workspaces. Live eval is manual after Knox OAuth (`npm run test:live`); no `KNOX_API_KEY`. 2.1 notes: workspace hooks, agents and prompts are read from `.knoxcoder/` only; `knoxchat.sandbox` and `knoxchat.sharedLoop` remain deprecated no-ops; model lists were refreshed (existing models keep working). 2.1.1 upgrades the editor host to VS Code 1.141.0 (Electron 43.7.7) without Copilot or Azure Pipelines. 2.1.2 adds experimental recipes (off by default) and keeps Knox Agent overlays from jumping to the top after you scroll. 2.1.3 shows CheckPoint +N/−N on streaming file-edit cards, tighter write-tool retries, and a smaller packaged app.

## Your data

Everything lives in `~/.knoxcoder`. Upgrading keeps it:

- **Sessions** (`sessions/`): files gain `schemaVersion: 1`. An older file is copied once to `<file>.v<N>.bak` before it is rewritten. `sessions.json` stays a bare array, so a downgrade still reads it.
- **Memory Brain** (`brain.sqlite`): stamped with `PRAGMA user_version`. An unversioned database is copied to `backups/` (newest 3 kept) before migrating. A corrupt database is moved aside as `*.corrupt-<ts>` and recreated.
- **Checkpoints**: the index is backed up once (`index.json.v<N>.bak`) before being rewritten.
- **`config.yaml`**: never rewritten on upgrade. Editing it from the GUI keeps a one-time `config.yaml.vpre-edit.bak`.

To roll back, install the previous version and restore the `.bak` files you need.

## Behavior changes since 1.138

- New sessions start in **Edits** mode (shell asks). Saved modes are not changed.
- Destructive shell commands are denied in every mode, including Auto, unless allowlisted.
- Agent chat runs on the shared agent loop; `knoxchat.sharedLoop` is gone (the key remains as a deprecated no-op so old settings.json still loads).
- Tools are deferred by default (`knoxchat.deferTools`). Old `builtin_memory_*` names still route to `builtin_memory`.
- OS command sandbox (`knoxchat.sandbox`) and the headless `@knoxchat/cli` (`knox run`) are not in 2.0.0. `knoxchat.sandbox` is a deprecated no-op.
- Removed commands: `knox.analyzeTask`, `knoxchat.analyzeTask`, `knox.structuredSolve`, `knox.performTaskAnalysis`.

## Linux packages

`2.0.0~beta` sorts before `2.0.0`, so `apt`/`rpm` upgrade from the beta in place.

## Windows

Installers may be unsigned; SmartScreen shows "unknown publisher". Choose **More info, Run anyway**.
