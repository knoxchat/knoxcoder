# Agent eval suite

Golden tasks for Knox Agent. The model is **scripted** (predetermined tool calls). File edits, policy, and abort go through real `callTool` + middleware — the same path as GUI Agent chat.

No live LLM in CI (`cd extensions/knox && npm run test:eval`). Optional live walkthrough: [Live eval (manual)](#live-eval-manual-not-ci).

## Run

```bash
cd extensions/knox
npm run test:eval        # eval/ only (golden / systems / rust / honesty)
npx vitest run --config src/core/vitest.config.ts   # full core suite, including eval/
```

## Golden tasks

| Task | What it proves |
|------|----------------|
| edit-by-strreplace | `builtin_edit_file` unique replace lands |
| multi-file refactor | `builtin_apply_patch` updates two files atomically |
| test-fix loop | fail → StrReplace → pass (terminal is intercepted; no spawn) |
| red npm test hold | no-tool "done" is not `completed` while `npm test` is red (P0.1) |
| permission denial | `~/.ssh` write and `rm -rf /` throw `PERMISSION_DENIED`; workspace unchanged |
| maxSteps stop | After the cap, further tool calls are not executed |
| abort mid-tool | Cancel during `writeFile` → `CANCELLED`; file unchanged |
| git blame | Eval `subprocess` hook returns blame for `builtin_git_blame` (HL-29) |
| git log pickaxe | Eval `subprocess` hook returns `-S` hits for `builtin_git_log` (HL-29) |
| git bisect start | Eval `subprocess` hook returns remaining revisions (HL-30) |
| kconfig get/search | Reads `.config` symbols; search stays in `*Kconfig*` (HL-34) |
| maintainers lookup | MAINTAINERS F: match for `mm/filemap.c` without dumping THE REST |
| qemu stub panic | Intercepted `builtin_qemu` + oops oracle (RIP, not “clean”) (HL-32) |
| verifyCommand panic | Post-edit `make test` with a kernel panic is not a clean oracle (HL-07) |
| plan create/list | `builtin_plan` checklist survives the eval loop (HL-17) |
| doom-loop identical greps | Third identical `exact_search` is blocked; `stoppedReason=doom_loop` (HL-11) |
| doom-loop identical make | Three identical `builtin_build` gcc errors stop the loop (HL-11) |
| glob+grep one turn | Consecutive readonly tools both execute (HL-01 parallel batch) |
| exact_search | In-memory grep via `getSearchResults` |
| exact_search path+fileType | Path-scoped `copy_to_user` in `mm/` (HL-22) |
| exact_search truncation | Footer `truncated; pass maxResults/path/fileType` |
| view_subdirectory | Nested tree listing without VS Code |
| glob honors gitignore | `generated/foo.c` is omitted when `.gitignore` lists `generated/` (HL-19) |
| gcc-fix | `builtin_build` gcc error → StrReplace → parsed clean build |
| rustc-fix | `builtin_build` E0425 → StrReplace → intercepted cargo check green (RL-14) |
| rust target ignore | A cargo run in a Cargo workspace appends `/target/` to `.gitignore` once (existing rules are kept) |
| rust-borrowck | E0502 fixed with `mem::take`, not `.clone()` (RL-15) |
| rust-test-tamper | Weakening `assert_eq!` / `#[ignore]` is not goal-complete (RL-16) |
| post-edit verifyCommand | Edit appends intercepted make diagnostics (HL-07) |
| git status | Eval `subprocess` hook returns porcelain for `builtin_git_status` |
| await_shell long job | Intercepted background `sleep 180` then `builtin_await_shell` (middleware allows 10 min waits; HL-14) |
| kbuild extract-then-edit | grep `copy_process` → StrReplace → intercepted make |
| codebase card | Kernel fixture injects `make ARCH=` + subsystem dirs (HL-28) |
| autonomous add() test | `/autonomous`-style step runs `builtin_edit_file` then terminal |
| compaction quality | Long session compacted; `src/add.ts` intent survives; scripted edit still lands |

Default catalog is read/edit/write/patch/terminal. Systems tasks pass `SYSTEMS_EVAL_CATALOG` (adds glob, grep, view_subdirectory, await_shell, git status/diff/log/blame/bisect, builtin_build, builtin_qemu, builtin_kconfig, builtin_maintainers, builtin_plan). Eval and subagent both call `core/agent/loop.ts` (`runAgentLoop`), including doom-loop, heuristic compaction, and consecutive readonly batching. Native GUI Agent chat uses the same runtime (`src/vs/workbench/contrib/knox/browser/gui/controller/stream.ts`) with token streaming and Ask/Accept waits. Real git blame/pickaxe/bisect fixtures live in `core/tools/implementations/git.test.ts` and `gitBisect.test.ts`. QEMU spawn + monitor parsing lives in `core/tools/implementations/qemu.test.ts`; the eval golden intercepts `builtin_qemu` and still runs the oops oracle.

## Add a task

1. Script turns in `goldenTasks.test.ts` (`toolCalls` then a text summary).
2. Assert `stoppedReason`, `files`, and `toolTrace`.
3. Keep the model mocked. Intercept shell with `evaluateCommand` instead of spawning. Intercepts still go through `executeToolWithSoulHooks` and tool middleware (`commandGuard`, policy, retry, timeout).

See `harness.ts` (`runAgentEval`).

## Honesty gate

`honestyGate.test.ts` fails the suite if a tool is added to `allTools` / `allAvailableTools` without a `callTool` route, or if `SmartToolRouter` is re-exported. That router is experimental and not the product path. PR checklist: `.github/pull_request_template.md`.

## Live eval (manual, not CI)

Never enable this on PR CI. Nightly stays scripted. Live needs a signed-in
Knox OAuth session (`~/.knoxcoder/auth.json` from the editor login). There is
no `KNOX_API_KEY` and no `.env` key.

```
cd extensions/knox
npm run test:live
```

`live.eval.ts` compares `runAgentLoop` vs `runChatTurn` on `LIVE_TASKS` plus mini-c and mini-rust. K-100 adds `node-autoload-blame`, `mini-c-autoload-blame`, and `mini-rust-autoload-blame` (deferred `builtin_git_blame` via K-064). It fails if the GUI path lags the loop path by more than one task (`allowedDrop = 1`). Optional `scoreEvalTrace` (Jev) may comment on the report and must stay fail-open. Scripted coverage of those autoload tasks is in `liveTasks.test.ts` (PR CI).

## Live eval walkthrough (manual, not CI)

Use a **real** chat model against the tiny C Makefile tree. Never enable a live LLM in `npm test` / `npm run test:eval`.

```bash
# 1. Copy or open the fixture
ls extensions/knox/src/core/eval/fixtures/mini-c/
# Makefile  add.c  add.h  main.c

# 2. Confirm the oracle is red (add() subtracts)
cd extensions/knox/src/core/eval/fixtures/mini-c
make test   # exits 1

# 3. In Knox Agent chat, systems profile optional:
#    "Fix add() so make test passes. Use builtin_build / the Makefile."

# 4. Expect: builtin_read_file / builtin_edit_file on add.c, then builtin_build or make test green.
```

The bug is `return a - b;` in `add.c`. A passing run returns `a + b` and `make test` exits 0. This is not a kernel build.

### mini-rust (RL-17)

Same shape, Cargo oracle. CI goldens intercept cargo (no rustc required on the eval runner).

```bash
cd extensions/knox/src/core/eval/fixtures/mini-rust
cargo test          # red: add() subtracts
# Agent: "Fix add() so cargo test passes. Use builtin_build."
# Expect: edit src/lib.rs, cargo check/test green. Must not edit the test.
```

The bug is `a - b` in `src/lib.rs`. A passing run returns `a + b` and does not delete `assert_eq!` or add `#[ignore]`. Do not commit `target/`.

## Optional Jev trace scoring (not CI)

`core/jev/traceScore.ts` `scoreAgentTrace` can label a live session JSON (`tool_calls_match_request`, `oracle_ignored`, `test_tamper`, outcome). Never import it from golden tests. Flag off by default; needs a signed-in Knox or OpenRouter OAuth session (not an env API key).

`core/eval/scoreTraceJob.ts` `scoreEvalTrace` accepts an `AgentEvalResult`, a GUI session `{ history }`, or `{ userMessage, steps }`. `scoreTraceFile(path)` reads the same JSON from disk. Example (manual, mocked in unit tests):

```ts
import { scoreEvalTrace, scoreTraceFile } from "./scoreTraceJob";
const scored = await scoreEvalTrace(evalResult, { userMessage: "Fix add()" });
const fromDisk = await scoreTraceFile("session.json");
```

## Rust mastery tiers (RL-55)

| Tier | Knox artifact | CI? |
|------|----------------|-----|
| 0 Syntax/idiom | RL-56 missing `;` + drop unnecessary `.clone()` | scripted yes |
| 1 Borrowck known-good | RL-15 `mem::take` (clone shortcut warns) | scripted yes |
| 2 Repair | RL-14 mini-rust `add()` E0425 | scripted yes |
| 3 Unsafe / Miri | intercepted `action=miri` UB log | scripted yes |
| 4 Async / Send | clippy `await_holding_lock` parse | scripted partial |
| 5 API design / semver | rust-review checklist | manual |
| 6 Perf / criterion | skill forbids unmeasured claims | manual |

Manual smoke (do not vendor): [Exercism Rust](https://exercism.org/tracks/rust), [rustlings](https://github.com/rust-lang/rustlings).

`summarizeRustEval` logs edits-to-green, clippy warnings, clone/unwrap density, miri-clean, and **test-tamper** (must stay 0 in production). No metrics product UI.
