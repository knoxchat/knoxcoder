<!-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License. -->

# Department on Memory and Checkpoint (design)

Status: **phases A to D are built (ORG-180 … ORG-196); E and F in part. Checkpoint trees are opt-in:
the ORG-192 speed gate is not met reliably, so git trees stay the default.** Items are ORG-180 … ORG-199. Rules in [contract.md](contract.md) and
[knox-memory-checkpoint.md](../knox-memory-checkpoint.md) still hold; the changes are under
[Contract changes](#contract-changes).

## Principle

The Department runs on what Knox owns:

- **Checkpoint holds the work:** every base, round, landing, revert, and release.
- **Memory holds the knowledge:** why it was done, what was learned, what worked, and how often.
- **The work record joins them:** from any line of a landed change you can reach its ticket, its
  checkpoints, the memories it used and produced, its recipe, and the check that passed.

**Git is an optional adapter.** No base, gate, undo, or history depends on it. A folder with git and one
without behave the same. Pull requests and tags are exports.

What this gives that a repository plus pull requests does not:

| | Repository + PR | Department |
| --- | --- | --- |
| Unit of history | Commit: what changed | Work record: what, why, evidence, lessons |
| Between commits | Nothing | Every engineer round, resumable and comparable |
| Undo | Revert a commit | Revert the files, and the knowledge that depended on them |
| Doing it again | Do it again | Replay verified bytes, then the same gates |
| New worker | Reads the log | Starts with the file's owners, incidents, lessons, and playbook |
| Needs | A repository, a remote | A folder |

Non-goals: embeddings or neural rerank (I-1), checkpoints as a retrieval channel or prompt context, a
second memory store, reading git history, or stopping anyone from using git beside Knox.

## Today

The store, workflow, gates, landing journal, `merge3` rebase, and on-call revert are git-free already.
Git is needed by ticket and queue trees (`org/worktrees.ts`, `org/ports.ts`), the preflight, and dependency
links. `gitHosted.ts` and the release tag are exports.

Memory is connected at the start (scoped recall, dossiers, playbooks) and at the end (the Librarian). The
middle and the way back are missing.

Reproduced by tests on the real engine and the real Brain (ORG-180): G1–G4, G6, G7, M1, M2, M7. G5 follows from
what a whole-tree restore is; M3–M6 are missing code, checked by reading. **Fixed in phase A: G1–G6, M1, M8, and M2 across projects. Fixed in phase B: M3–M6. G7 stays in `materializeWorktree`, which phase C does not use: its trees are byte-exact.**
The text below describes the code before that. Tests: `host/checkpoints/manager/landing.vitest.ts`,
`core/org/{lander,checkpointPins,memoryBrain}.test.ts`.

### Memory gaps

| # | Gap | Consequence |
| --- | --- | --- |
| M1 | `createBrainMemoryPort()` is built without a session (`host.ts:143`), so Librarian rows have no `source_session_id`. Default `memory_scope` is `project`, whose filter drops such rows (`projectScope.ts` `filterSemanticByProjectScope`). | What the Librarian files is not recalled. With no chat session open, recall has no project and returns only user-global rows. |
| M2 | Scope tags are not project-qualified (`file:src/a.ts`, `team:web`, `ticket:KX-1`). | Under `memory_scope: global`, two projects share `KX-1`. In one multi-repo org, two repos share a path. |
| M3 | Seats get memories as `(memory 41)`, not `[mem:semantic:41]`, and nothing in `org/` writes attribution or outcomes. | The Brain never learns which memories helped a ticket land. |
| M4 | Only chat turns capture recipes (`host/extension/recipeCapture.ts`). | Landings are the best-verified work Knox does, and none becomes a recipe. |
| M5 | A revert leaves the memories filed from that landing valid. | Seats are told about code that is no longer there. |
| M6 | `seatMemoryBlock` needs a ticket. | Sessions without one, such as drafting a plan, get no memory. |
| M7 | A brain rewind replaces the knowledge tables for **every** project (`restoreKnowledgeTables`). | Rewinding memory to undo one landing also drops later knowledge from other projects. |

| M8 | Chat turns name the folder to the Brain as a URI, the Department as a path, and the project id is a hash of that string. | Even with a session, the two would not share a project. |

The org tests use a fake memory port and the scope-tag test passes a session, so neither shows M1.

### Checkpoint gaps

| # | Gap | Consequence |
| --- | --- | --- |
| G1 | `createAgentCheckpoint` uses the bound session id as `messageId`, and an id seen before returns the old checkpoint (`create.ts:91`, `:282`). The lander passes no session, so an agent-mode session applies. | The second landing in a session gets the first landing's checkpoint. A failed write then restores the tree to before the first landing, dropping landed work and the user's edits. |
| G2 | The same call filters capture to AI-tracked files when any are tracked (`create.ts:56`, `:283`). | Files outside the set are missing or stale in the landing checkpoint. |
| G3 | Capture runs on the active folder only. Manual and turn checkpoints cover all roots; agent ones do not (`CheckpointManager.ts:1140`). Blame and file history can switch the active folder. | A landing in a second repo checkpoints the wrong folder. Its restore cannot undo it and may rewind another repo. |
| G4 | Not captured: files over the size limit, never-tracked extensions (`.zip`, `.jar`, `.so`, …), ignored paths, symlinks, file modes. | A landing that touches one is not undone by restore. |
| G5 | Restoring after a failed write restores the whole workspace. | Edits the user saved in other files since the checkpoint are lost (the engine's backup checkpoint still holds them). |
| G6 | Landing checkpoints are not pinned. Default retention is 7 days / 1000. | A landing record can name a checkpoint that is gone. |
| G7 | `materializeWorktree` decodes every encoding but UTF-16LE as UTF-8 (`worktree.ts:91`). | PNGs (base64) and UTF-16BE files are written corrupt. Also capped at 4 trees. |

The org evals miss these because `eval/org/hostFixtures.ts` fakes a perfect checkpoint.

## Design

### 1. The work record

One per landing, written by code, never by a model. It extends `LandingRecord` (old records still parse):

| Field | From |
| --- | --- |
| `ticketId`, `crId`, `epicId`, `author`, `reviewers` | org store |
| `base`, `before`, `after` | `base`: the change request; `before`: the landing checkpoint and per-file hashes; `after`: per-file hashes (manifests come with phase C) |
| `rounds` | round snapshots (section 2) |
| `oracle` | the green re-verify: kind, command, time |
| `memoriesUsed` | memories injected, and which the seat cited |
| `memoriesMade` | rows the Librarian stored |
| `recipeId` | recipe replayed or captured |
| `status` | `live`, `reverted`, or `off_tree` |

It holds ids and hashes only. One episodic pointer leaf per landing checkpoint (MEM-38 shape, plus each ticket id and title of the batch)
makes it findable by words: "which ticket changed the retry limit". It adds no storage channel and is not
counted twice in `C_addr`.

### 2. Trees are checkpoints

**One implementation.** `TicketWorktreeManager` and `queueTree` keep their interfaces and move onto a
`CheckpointTrees` service:

```ts
interface CheckpointTrees {
  base(root: string, purpose: "ticket" | "queue"): Promise<TreeBase>;   // freeze the tree as it is now
  checkout(base: TreeBase, dest: string, sparse?: readonly string[]): Promise<void>;
  snapshot(base: TreeBase, dest: string, label: string): Promise<Round>; // after each engineer round
  capture(base: TreeBase, dest: string, exclude: readonly string[]): Promise<CapturedChange>;
  readBase(base: TreeBase, rel: string): Promise<Buffer | undefined>;    // undefined = absent
  listPaths(root: string): Promise<string[]>;
  remove(dest: string): Promise<void>;
}
```

- A `TreeBase` is a **manifest**: per path a sha-256, kind (file or symlink), and executable bit. Bytes are
  in the blob store. `manifestHash` identifies it and fits `baseCommit`; a CR `source` field (default
  `git`) marks old rows. Core reaches the engine through optional `IDE` methods only.
- Checkouts are written **from blobs, not disk**, so a save during checkout cannot mix two states.
- **Coverage is wider than the user's checkpoints:** any non-ignored file up to a per-file cap (default
  64 MB), whatever its extension, with modes and symlinks. A larger file is copied from disk and read-only
  to the change.
- **Incremental:** a stat cache (size, mtime, inode, ctime) skips unchanged files, and reflink is used where the
  disk has it.
- **Change text** stays a unified diff with `diff --git` headers, so review, security rules, docs-follow,
  and hashing do not change. Binary files carry before and after hashes. Landing writes whole files, as bytes.
- **Rounds:** after each engineer round code saves a snapshot on the ticket's **lane**. A lane is a hidden
  line of manifests in the org store, not in the user's graph. A handoff names its round, so a crashed seat
  resumes with the exact tree and the handoff. A reviewer can see "round 2 → 3". Open tickets keep all
  rounds, landed ones the last three.
- The checkout has no `.git`. `GIT_CEILING_DIRECTORIES` stops `git` from finding a parent repository. Seats
  are told in the prompt. A test command that itself needs a repository fails preflight with that reason.

**As built (phase C).** In `core/org/trees/` and `core/org/checkpointTrees.ts`; opt in with `worktree: { trees: checkpoint }` in
org.yaml. It differs from the design above in these points:

- The store is the Department's own (`<org dir>/trees`), not the checkpoint engine's object store, so open tickets never push the
  user's checkpoints out of their quota. The engine supplies its encryption only (`IDE.checkpointCipher`). Cap: 2 GB.
- Blobs are stored plain and checked on every read; reflink is used only for files too large to store.
- A symlink that points out of the folder is left out of the tree, and a change cannot add, alter, or remove a symlink.
- When git happens to be there, paths it tracks despite an ignore rule are kept. Nothing depends on it.
- In the pipeline a binary file is named by the hash of its bytes, so two binaries that read as the same text are never confused.

**ORG-192** (4-core ARM, ext4, three runs; "second" = freeze + checkout with a warm cache; git = `git worktree add` alone, without the
seeding a git ticket tree also needs):

| Tree | git | freeze | checkout | second / git | checkout / git | capture |
| --- | --- | --- | --- | --- | --- | --- |
| 200 files | 19 ms | 10–12 ms | 26–29 ms | 1.9–2.2 | 1.4–1.5 | 10–12 ms |
| 10,000 files | 283–296 ms | 182–187 ms | 293–327 ms | 1.7–1.8 | 1.0–1.2 | 0.16 s |
| 85,000 files, 1.3 GB | 3.1–3.5 s | 2.0 s | 4.7–7.1 s | 2.0–3.0 | 1.4–2.3 | 1.6 s |

The first freeze stores the whole tree once (kernel size: 8–9 s, 1.3 GB). Run it again with
`KNOX_TREE_BENCH=<dir> npx vitest run --config src/core/vitest.config.ts treeBench`.

### 3. Landing and undo

`IDE.createLandingCheckpoint({ root, description, tags, paths })` replaces the agent-checkpoint call:

- Captures `root` whatever folder is active, under a lock, unfiltered, never deduplicated (G1–G3).
- **Force-includes every path it will write**, so undo covers the landing. A path that still cannot be
  captured refuses the land before anything changes (G4).
- Protected by reference while a kept work record, open journal, or open epic names it (G6). This needs a
  new checkpoint-level provider; today's protects blobs only.
- **Scoped restore:** a failed write restores only the batch's paths, and only over bytes equal to the
  journal's `before` or `after` (G5). Anything else is left and reported.
- Non-auto, so the brain is pinned as today. Undoing a landing never uses that pin (M7).

**Undo an epic** reverts its landings newest first with `revertLandings` on a queue tree, verifies, and lands
the result under one checkpoint. Later user edits survive; a conflict stops it and names the files.

### 4. Memory follows the tree

Knowledge is corrected, not rolled back. Each Librarian entry has a `kind`, checked by code:

| Kind | Example | When its landing is undone |
| --- | --- | --- |
| `state` | "Retry limit is in `http/retry.ts`, default 5" | Closed (`valid_to`), reason = the incident or restore |
| `lesson` | "Retrying POST here double-charges" | Kept |

- **Revert or undo** sets the work record to `reverted`, closes its `state` rows, quarantines the recipe it
  captured, and lets the postmortem file a `lesson`.
- **The user restores an old checkpoint:** code compares each live record's `after` with the files. A
  landing no longer there becomes `off_tree` and its `state` rows close. Going forward again reopens exactly the
  rows this rule closed. A landing is never re-applied.
- **Which kind:** `lesson` from a landing must cite a review, handoff, scope decision, or bounce; anything else is `state`. Retros and postmortems
  file lessons only.
- **Later landings supersede:** when one rewrites a file, `state` rows with that `file:` tag are offered to
  the Librarian to keep or supersede, under the existing trust order. Undoing that landing brings the older fact back. `user` facts are never closed by code.
- Closing uses the validity columns, so "as of" queries still answer. Erasure stays erasure (I-10).

### 5. Memory through the whole pipeline

| Stage | Gets | Writes |
| --- | --- | --- |
| Intake, planning (M6) | Project memory, similar past tickets, incidents on those paths | — |
| Design review | ADRs, incidents, `lesson` rows on the paths | ADR pointer |
| Engineer | Dossier, scoped memory, playbook or replay, last round + handoff | Round snapshot |
| Review, security, QA | Dossier, lessons from past findings on those files | Findings (org store) |
| Land | — | Work record, attribution, recipe candidate |
| Librarian | Work record and findings | `state` / `lesson` rows with citations |
| On-call | Work records touching the failing files, newest first | Closures, incident lesson |
| Retro, hiring, staffing | Outcome counts | Proposals (unchanged) |

- **Identity (M1, M8):** the Department opens one Brain session per project (`org:<project id>`) and uses it for
  every read and write. A backfill finds existing hidden rows from the Librarian's memos, which list their ids.
- **Scopes (M2):** tags stay as they are. A row owned by another project (`scope_key`) is never a scope match.
  `file` tags in multi-repo orgs still need the repo; that part is open.
- **Attribution (M3):** seats see `[mem:semantic:41]` and list the ones they relied on. A cited memory
  is helpful when its ticket lands green. If that landing is reverted, the credit is withdrawn, but the
  memory is marked harmful only when the postmortem names it. Injected but not cited keeps the MEM-57 weight.
- Memory stays a hint: no gate reads it, and a failing Brain only means fewer sections. Closed rows, snapshot
  JSON, and file bytes never enter a prompt.

### 6. Verified work becomes reusable

- **Capture (M4):** each landing builds a candidate recipe from `before` → `after` with the existing
  `buildCandidateInput` and its filters (secrets, size, noise). The re-verify on the integrated tree is the
  oracle. Promotion rules do not change: two passes or a user accept. Duplicates count as a pass.
- **Replay** (`knoxchat.org.recipeReplay`, off by default)**:** when a ticket matches a verified recipe exactly (the same request text, no slots, no
  command steps, every path in scope), code replays it **in the ticket tree** before
  any engineer session, then review, QA, security, and the queue run as usual. Drift or a red check discards the
  attempt and the engineer starts from the playbook. The author is recorded as the assignee, so separation
  of duties holds.
- Replay into the user's tree is unchanged, with its ask rules.
- **Two attempts:** an L2+ ticket that failed verify twice may fork from its base and try again, rather
  than pile onto a bad tree. The oracle picks; if both pass, the smaller diff goes to review. It uses the
  ticket's own budget and headcount.

### 7. What the user sees

- **Board → ticket history:** base, rounds, reviews, landing, with a diff between any two.
- **Checkpoint graph:** epic start and close, landings, reverts, and releases, tagged `org`, `epic:`,
  `ticket:`, `incident:`, `release:`. Lanes appear only with the Department filter on.
- **"Why is this here?"** on a file: work records → ticket, decision, lessons, owner.
- **After an epic:** what was learned, what was reused (tokens saved by replay), what was closed as no longer true.

### 8. Git at the edge

| Adapter | When | Does |
| --- | --- | --- |
| PR mirror (`gitHosted`) | Setting on and a git remote exists | As today, built from the change; asks for every push |
| Release tag | A git repository exists | Commit and tag from the labelled checkpoint, after the CEO's decision |

Both are off without git and neither can block work. Submodules and LFS files are ordinary files. The
Department never commits to the user's branch on its own.

**Sharing without git:** a signed bundle of an epic (diffs, work records, recipes as candidates) built on the
team bundle. Importing it files tickets; its changes pass the importer's own review, queue, and checks. This
is later work (ORG-199).

## Failure handling

| Case | Result |
| --- | --- |
| Checkpoints off or engine not ready | Preflight stops with the reason |
| Brain closed or failing | Work continues without memory; the record is marked `memory: missing` and the Librarian retries later |
| Blob missing, corrupt, or no key | Checkout throws and the tree is removed; never a partial tree |
| Crash during checkout | The sidecar is written last; a tree without one is recreated |
| Crash between landing and memory writes | The work record is the to-do list: attribution, recipe, and Librarian steps are idempotent per landing |
| Crash during a land | Landing journal, unchanged |
| Storage cap reached | Pause before capture; a referenced blob is never evicted |
| Path traversal or a symlink out of the tree | `isSafeWorktreeApplyPath`; capture refuses it |
| User rewinds the whole brain | Work records are in the org store, so they survive; closures are re-applied from them |

Blobs hold the user's source: they use the engine's encryption setting, manifests are 0600, and a privacy wipe
removes manifests, rounds, and lanes.

## Contract changes

Applied when their tests land:

- **I-5:** the landing checkpoint is "of that root and covers every path it writes"; a red re-verify uses the
  scoped restore.
- **I-9:** names manifests, rounds, and lanes.
- **I-10:** work records; referenced checkpoints outlive retention.
- **I-12 (new) Git is never required.** Enforced by running the org suites with `git` off `PATH`.
- **I-13 (new) Memory follows the tree.** An undone landing leaves no valid `state` memory. Undo never rolls
  back the brain, and never touches another project's rows.
- **I-14 (new) Memory is never a gate.** The same ticket reaches the same states with the Brain off.

## Plan

| Item | Work | Done when |
| --- | --- | --- |
| **A. Make today's promises true** | | |
| ORG-180 (done) | Failing tests for G1–G7 and M1–M7 on the real engine and the real Brain | Each is confirmed or struck |
| ORG-181 (done) | Landing checkpoint, force-include, reference pins, scoped restore | A second-root landing is undone correctly |
| ORG-182 (done) | Department Brain session, project check on scope matches, backfill | A Librarian row is recalled by the next ticket under default settings |
| **B. The knowledge loop** | | |
| ORG-183 (done) | Work record and pointer leaf | Found by title words; old records parse |
| ORG-184 (done) | Memory in planning and review; cite tokens; attribution | Counts move on land and revert |
| ORG-185 (done) | `state` / `lesson`, close and reopen | Revert, restore back, restore forward |
| ORG-186 (done) | Recipe capture from landings | Candidates from scripted landings; secrets never |
| ORG-187 (done) | Exact replay in the ticket tree | Zero engineer tokens on a repeat; drift falls back |
| **C. Checkpoint trees** | | |
| ORG-188 (done) | Engine capture and materialize: byte-exact, modes, symlinks, stat cache (fixes G7) | Round-trip property test |
| ORG-189 (done) | Byte-safe `FileVersions`, unified diff with binary and mode sections | Same files as git on a corpus |
| ORG-190 (done) | `CheckpointTrees` behind the existing interfaces, pins, GC | `hostSmoke` with no `.git` |
| ORG-191 (done) | Preflight, `listPaths`, git ceiling, settings page (en / zh) | No repo, no commit, subfolder, no `git`; GUI suite |
| ORG-192 (measured, not met) | Speed and disk gate on small, large, and kernel-size trees | Second checkout at most 2× `git worktree add`; otherwise C does not become the default |
| **D. Experience** | | |
| ORG-193 (done) | Rounds, lanes, resume | Crash and resume; reviewer delta |
| ORG-194 (done) | Board ticket history, graph tags, "Why is this here?" | Board tests and the GUI suite |
| ORG-195 (done) | Undo epic | Keeps user edits; a conflict stops clean |
| ORG-196 (done) | Fork and retry | Oracle picks; budget cap holds |
| **E. Git to the edge** | | |
| ORG-197 (part) | Adapters for PR and tag; open epics finish on the tree kind they started with; remove git trees one release later | Suites pass with `git` off `PATH` |
| **F. Proof** | | |
| ORG-198 (part) | Golden, queue, on-call, multi-repo, threat-model, soak; bench with memory on / off and first / repeat work | Repeat work costs less at the same green rate, or the claim is dropped |
| **Later** | | |
| ORG-199 | Epic bundles | Import never skips a gate |

**As built (phase D).** Rounds work on both kinds of tree and are kept in the Department's tree store. Not built: epic start and close
checkpoints and lanes in the checkpoint graph (rounds are on the board's ticket history instead), the "what was learned" summary after an
epic, and more than one fork per ticket. A fork starts from the tree as it is now, after the first attempt stayed red twice, so two green
attempts never compete. Undoing an epic files one resolved incident per landing and cancels the tickets and the epic.

**What is left.** ORG-197: adapters refuse what they cannot carry (a binary file in a checkpoint-tree change is not mirrored), and open
tickets keep the kind of tree they started with; removing git trees waits for the ORG-192 decision. ORG-198: on-call, epic undo, rounds,
and a landing soak run on checkpoint trees; golden, queue, and threat-model still run on in-memory ports, linked repos on git, and the bench (memory on / off, first / repeat) needs a live model.

A comes first: B and C both depend on undo and recall working. B and C can then run in parallel. D follows
C, E follows D.

## Decisions

Settled by the owner (2026-11-30): Memory and Checkpoint are the foundation; git and PRs are optional features.
The recommendations below were accepted:

1. **Recipes while the Department is on.** Recipes are off by default today. Capture candidates
   whenever the Department is on, and make replay in ticket trees a separate opt-in until ORG-198 has numbers.
2. **Storage.** Referenced checkpoints may exceed the checkpoint quota up to 2 GB, then the
   Department pauses. Otherwise cleanup could delete an open ticket's base.
3. **Retiring git trees.** Remove them one release after ORG-192 passes. Keeping them
   means testing two tree implementations forever.
