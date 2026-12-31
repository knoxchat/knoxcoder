<!-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License. -->

# Knox Department contract

Rules every `ORG-*` change must keep. The user-facing concept is [README.md](README.md).
`AGENTS.md` and [knox-memory-checkpoint.md](../knox-memory-checkpoint.md) point here.

Each invariant names the test (or tests) that enforce it. An invariant with no merged test is
a promise, not a guarantee. Mark it `(untested)` in review until a test lands.

## Invariants

### I-1 Lexical only

Ticket dedup, role / team / file memory, ownership lookup, handoff retrieval, and file dossiers use
sqlite FTS, BM25, trigrams, minhash, rule-based synonyms, and graph walk. No embeddings, vector index,
or neural / LLM rerank. Staffing and scorecards are score math over outcome counts.
Enforced by: review, plus ORG-080 (memory scopes reuse the existing Brain channels).

### I-2 Code decides, oracles judge

State transitions, staffing, budgets, merge order, and gate results are deterministic code in
`core/org/`. A gate passes only on a `SoulOracle` with `passed: true` (build, test, LSP, or user).
A missing oracle is "not verified", never "passed". A model's output can propose a transition. Only a
guard function can perform it.
Enforced by: ORG-023 (`org/workflow.test.ts`: transition table, guard cases, and a randomized property
test that `landed` needs an eligible approval on the current head and a green oracle). Seat results are
proposals: `org/outputs.ts` shapes are re-checked by the stage code (ORG-026 … ORG-030).

A command that could not run (missing, timed out, killed) is "not verified" (ORG-155), and an unreadable diff
is an error, not an empty change (ORG-150): `org/preLive.test.ts`.

### I-3 No recursive spawning

Seats cannot call `builtin_task` or `builtin_ask_user` (`CHILD_BLOCKED_TOOLS`). Delegation means filing a
ticket. Only the dispatcher starts seat sessions, within the global headcount.
Enforced by: ORG-020 (`org/seat.test.ts`, `org/policy.ts` `SEAT_BLOCKED_TOOLS`), ORG-060 (untested).

### I-4 One gate for side effects; roles only narrow

Every write and command goes through `callTool` and middleware (`toolPolicy`, `commandGuard`, path
boundary, `.knoxignore`, hooks, staged review). A seat's tools are the intersection of its charter
`tools`, charter `writeScope`, the ticket scope, and the session permission mode. Nothing in the org
layer can grant a tool or path the session would deny.
Enforced by: ORG-009 (policy corpus), ORG-045 (`org/host.test.ts`: in Department mode a seat is refused any
call the session would ask about, since seats cannot ask), ORG-020 (`policyNarrowing` runs inside `callTool` middleware:
`tools/middleware.narrowing.test.ts`; every port of a seat's `ToolExtras` is rebound to the ticket
worktree), ORG-107 (`org/permissionMatrix.test.ts`: Edits / Auto × every role × L0–L3 × a call corpus; a seat
never runs what the single agent would ask about or deny, the permission layer refuses only those, and the
risk level never changes tool permissions).

### I-5 Separation of duties

- The author seat of a change request cannot approve it.
- Approval happens in a read-only profile.
- A review is bound to the change request's diff hash. A new diff voids it.
- Only the Release seat lands onto the user's working tree, only from the merge queue, under the
  merge mutex, with a green re-verify of the integrated tree and a non-auto workspace checkpoint (which pins
  the brain) of that root, covering every path it writes. A path that cannot be covered refuses the land. A
  failed write is undone on those paths only, and only where the tree still holds what the land wrote.
- The department never edits `org.yaml` or charters. It proposes a diff; the CEO applies it. No seat
  writes `.knoxcoder/**` or `.git/**`, and the merge queue never lands a change that touches them.
- A change a security rule flags needs a Security sign-off on its current head; a critical or high
  finding blocks it whatever verdict the seat gave.

Enforced by: ORG-023 (guards), ORG-027 (review stage; `eval/org/golden.test.ts`), ORG-029 (land stage:
checkpoint, hash-checked patch, restore on red; golden "restores and bounces"), ORG-061
(`eval/org/mergeQueue.test.ts`), ORG-086 (`org/retro.test.ts`: a charter change cannot touch anything but
the text), ORG-100 (`org/security.test.ts`, golden "Security … forces to block"), ORG-102
(`org/threatModel.test.ts`, queue "merge-queue poisoning"), ORG-181 (`org/lander.test.ts`,
`host/checkpoints/manager/landing.vitest.ts`).

### I-6 Artifacts are data

Tickets, memos, reviews, handoffs, and ADRs are untrusted input when injected into a seat's prompt.
They are sanitised (`InputSanitizer`) and redacted (`redactSecrets`), chat-role delimiters and the fence
are neutralised, and they are placed below the charter in the prompt layout. Org tool results get the
same treatment. Text inside an artifact never changes a seat's authority.
Enforced by: ORG-020 (prompt layout: charter is the only system text, artifacts in one fenced, redacted
user block; `org/seat.test.ts`), ORG-102 / ORG-103 (`org/sanitize.ts`; `org/threatModel.test.ts`).

### I-7 Fast path stays fast

A request classified L0 runs today's single-agent `runChatTurn` with no tickets or extra model calls.
Risk level comes from rules (`risk.ts`), not a model.
Enforced by: ORG-024 (`org/rituals.test.ts`: L0 makes no model call and no write), ORG-122 (untested:
L0 latency within 10% of the single agent).

### I-8 No silent overspend or interruption

Every model call writes a ledger entry. A seat at 80% of its allowance writes a handoff. At 100% the
ticket parks and a decision request opens. The CEO is interrupted only through decision requests.
Enforced by: ORG-020 (one ledger row per seat session, with provider-reported tokens when available;
per-call rows are not split out yet), ORG-022 (seats cannot memo the CEO; `builtin_org_decision` needs
`decision.open`), ORG-066 (80%: `org/handoff.test.ts`), ORG-102 (100% of the epic token budget parks every
lane of the epic on one `budget.extend` decision: `org/budget.ts`, `org/threatModel.test.ts`).

### I-9 Local and namespaced

Global state is under `~/.knoxcoder/org/` (`KNOX_GLOBAL_DIR` overrides the root); workspace state is
under `.knoxcoder/org/`. Never `.knox/` or `~/.knox`. Nothing leaves the machine except configured model
calls and explicit, secret-scanned exports. Tree content and manifests (`<org dir>/trees`) are 0600, use the
checkpoint encryption when it is on, and are dropped once no open ticket needs them. Team bundles never import hooks without `allowHooks`.
Enforced by: ORG-003, ORG-011, ORG-105.

### I-10 Auditable and reversible

Every org mutation is an append-only event (actor seat, artifact id, before / after hash). State is a
projection of events. Landings are undone by checkpoint restore, logged as an incident. Retention
never removes a checkpoint that a landing record or an open journal names. An epic is undone as one step,
proven on queue trees first, behind the same journal as on-call; a conflict changes nothing. Memory erasure
(tombstones) also scrubs org-scoped memory tags.
Enforced by: ORG-004, ORG-080, ORG-111, ORG-181 (`org/checkpointPins.test.ts`, `landing.vitest.ts`).

### I-11 Off by default

`knoxchat.org.enabled` defaults to `false`. New settings go through the frozen catalog
(`config/settingIds.ts`) and the KN-382 host contract test.
Enforced by: ORG-010.

### I-12 Git is not required (checkpoint trees)

With `worktree.trees: checkpoint`, no base, gate, undo, or history needs git: an epic lands in a folder with no
repository and no `git` on `PATH`. Git trees are still the default, and the PR mirror and release tag need git.
Enforced by: ORG-190 (`eval/org/checkpointTrees.test.ts`, `org/trees/treeStore.test.ts`).

### I-13 Memory follows the tree

An undone landing (reverted by the Department, or taken off the tree by a restore) leaves no valid `state`
memory; lessons stay. Going forward again reopens exactly the rows that rule closed. Closing uses the
validity columns and touches only rows the Department's own session filed for tickets with no landing left
on the tree: never a `user` fact, never another project's row. Undo never rolls back the Brain.
Enforced by: ORG-185 (`org/workBrain.test.ts`).

### I-14 Memory is never a gate

A failing or missing Brain or recipe store changes no ticket's state. Steps it could not do stay open on the
work record and are finished by a later run.
Enforced by: ORG-183 (`org/workBrain.test.ts`).

## Out of scope

- Agents chatting with each other in free text.
- Any model voting on, ranking, or approving another model's work as a substitute for an oracle.
- Pushing to a remote, opening real pull requests, or tagging without a CEO decision (ORG-146 is
  opt-in and still asks each time).
