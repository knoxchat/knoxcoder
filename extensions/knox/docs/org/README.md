<!-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License. -->

# Knox Engineering Department

Status: **experimental, off by default** (`knoxchat.org.enabled`).

The runtime, the Department view, and the parallel dispatcher with its merge queue exist. Scripted
end-to-end evals cover them (`core/eval/org/`), including a ten-epic bench. The live-model bench and the
GUI test suite have not been run yet.

The rules every implementation must keep are in [contract.md](contract.md).
How the Department is measured, and the latest results, are in [bench.md](bench.md).
The proposed design for running on Memory and Checkpoint, with git optional, is in
[memory-checkpoint.md](memory-checkpoint.md) (phases A to C, dependable undo, the knowledge loop, and trees without git, are built).

## The idea

Today Knox is one agent. It can call short-lived helper agents (`builtin_task`), which return a summary
and are forgotten.

The Department turns Knox into a small software organisation that works inside your editor:

- **You are the CEO / product owner.** You state what you want, answer decision requests, and approve
  high-risk work.
- **The chat is the Head of Engineering.** It turns your request into an epic and tickets. It reports
  back to you. It does not write code.
- **Standing roles do the work:** product manager, architect, engineering manager, tech lead,
  engineers, QA, security, release manager, SRE, tech writer, librarian (memory), and scouts
  (fast read-only search).
- **Work moves through tickets,** each with acceptance criteria, a scope of paths, an estimate, and an
  owner. Agents do not chat with each other. They pass typed records: tickets, design records,
  change requests, reviews, test reports, memos, handoffs, and decision requests.
- **Code makes the decisions.** Ticket states, staffing, budgets, and merge order are ordinary
  program logic. Whether a step passed is decided by a build, a test run, LSP diagnostics, or you,
  never by a model's opinion.

## What you will see

| Surface | What it shows |
| --- | --- |
| Chat (Department mode) | The Head of Engineering. Replies link to tickets. |
| Board | Tickets by state, grouped by team, with owner, risk level, budget, and check status. |
| Org chart | Each seat, what it is working on, and whether it is working, waiting, or parked. |
| Inbox | Questions only you can answer: decisions, high-risk design approvals, budget overruns. |
| Ticket detail | Acceptance criteria with evidence, timeline, diff, reviews, test report, spend. |
| Ledger | Tokens, cost, and time per epic, seat, and model. |
| Knox Settings → Department | The settings, every org.yaml key, roles, actions, the active roadmap, and scorecards. |

## How much process a request gets

Rules (not a model) sort each request into a risk level from the paths it touches, its size, new
dependencies, public API changes, and security-sensitive code.

| Level | Example | What happens |
| --- | --- | --- |
| L0 | Typo, rename, small doc fix | The normal single-agent turn. No tickets. As fast as today. |
| L1 | Bug fix in one module | Ticket → engineer → tech lead review → QA check → land |
| L2 | Feature across modules | Adds a design note and product-manager acceptance |
| L3 | Auth, sandbox, migration, public API, CI, dependencies | Adds a design record you approve and a security sign-off |

## Guarantees

- **Nobody approves their own work.** A reviewer is a different seat, runs read-only, and its approval
  covers one exact diff. Any later change voids it.
- **Your tree stays green.** Changes reach your working tree only through a merge queue that applies
  each change on top of the current tree and re-runs your check first. Every landing takes a checkpoint
  that covers each file it writes, so one restore undoes it. If a file cannot be covered, the change does
  not land. Those checkpoints are kept while the landing is on record (the last 200 per repo).
- **A red tree is someone's job.** If your tree goes red after a landing (or your own build fails and
  the Department's check reproduces it), the SRE bisects the recent landings on throwaway copies,
  reverts only the one that broke it under a new checkpoint, files a fix ticket, and writes a blameless
  postmortem. High-risk (L3) changes land alone and also run the full test command first.
- **Docs follow code.** A landing that changes exported API, settings, or commands, or breaks a doc
  link, files a docs ticket for the Tech Writer.
- **Permissions do not grow.** A role can only narrow what your permission mode (Edits / Auto) allows.
  Command guard, path boundary, `.knoxignore`, hooks, and review mode still apply to every write.
- **Bounded fan-out.** Agents never start other agents. Managers file tickets and one scheduler
  staffs them, within a headcount and a budget you can see.
- **Local.** Department state lives in `~/.knoxcoder/org/` and the shareable parts in
  `.knoxcoder/org/` in your repo. Memory stays local lexical search, with no embeddings.
- **You can stop it.** "Pause department" stops all seats and writes a handoff for each one.

## Configuration

| Path | What it holds |
| --- | --- |
| `.knoxcoder/org/org.yaml` | Teams, seats, owned paths, risky paths, headcount |
| `.knoxcoder/org/roles/*.md` | Workspace overrides of role charters |
| `~/.knoxcoder/org/roles/*.md` | Global overrides of role charters |
| `.knoxcoder/org/adr/` | Architecture decision records |

Presets: `solo`, `standard`, `systems` (kernel / QEMU), and `rust`. Existing custom agents in
`.knoxcoder/agents/*.md` keep working and can fill engineer seats.

The settings are `knoxchat.org.enabled` (default off) and `knoxchat.org.preset` (`auto` picks
`systems` on kernel or QEMU trees, `rust` with a root `Cargo.toml`, else `standard`). `org.yaml`
overrides the preset. Team bundles (**Export Team Bundle**, `knox.team.export`) carry `org.yaml`, `roles/*.md`, and
`adr/*.md`, never the org database.

The event log can be exported for an auditor (`org/auditExport`, a time range): every event with its
chain hashes, secrets redacted in every reason and body, signed with this machine's key
(`~/.knoxcoder/org/hmac.key`). The file lands in `~/.knoxcoder/org/<project>/exports/`. Verifying it
refuses a file from another project and reports edits, a bad signature, or a broken chain. A link whose
reason was redacted is listed as unverifiable. Nothing is ever imported into the log.

### Settings page

Knox Settings has a **Department** tab below Rules. It turns the Department on, edits org.yaml (limits,
checkouts, risk and dependency rules, models, teams, seats), lists the role charters, and runs the
Department commands. It works before the Department is turned on.

An edit keeps the comments in org.yaml and is saved only if the whole file is then a valid org. An edit
made on an older copy of the file is refused. The first change to a team or seat copies the preset's rows
into org.yaml and names the preset there. Seats cannot use this page.

### org.yaml

```yaml
version: 1
preset: standard                 # base when teams / seats are left out
headcount: { seatsInFlight: 3, worktrees: 6, background: 2 }   # seatsInFlight ≤ 8
riskyPaths: ["src/billing/**"]   # added to the built-in risky paths (CI, auth, deps, ...)
dependencies:                    # the dependency gate (added to the defaults)
  allowLicenses: ["GPL-3.0-only"]
  denyLicenses: ["LGPL-*"]
  audit: { npm: false, cargo: true }   # npm audit asks the registry, so it is off until you turn it on
teams:                           # replaces the preset's teams
  - { id: backend, name: Backend, lead: backend-lead, owns: ["src/server/**"] }
seats:                           # replaces the preset's seats
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: backend-lead, charter: tech-lead, team: backend }
  - { charter: engineer, team: backend, count: 2 }   # engineer-1, engineer-2
  - { id: release, charter: release }
```

An org that fails validation does not run. It needs exactly one head of engineering, at least one
release seat, at least one engineer, and a reviewer other than the author. A team lead must be on the
team and hold a tech-lead charter. Paths are workspace-relative; `..` and absolute paths are refused.

### Running here: checkouts, budget, and preflight

Work happens in fresh git checkouts, so the workspace must be the root of a git repository with a commit, and
its tests must pass in a fresh checkout. Before a run spends any tokens, the Department checks exactly that.
If your tests already fail, it asks whether to start anyway.

```yaml
version: 1
worktree:
  setup: npm run codegen        # run in each fresh checkout, and after a dependency change
  link: [.venv, testdata]       # untracked paths to symlink from your workspace
  linkDependencies: true        # default: mirror node_modules next to each tracked package.json
  trees: git                    # default; checkpoint = no repository needed (see below)
budget:
  epicTokens: 2000000           # default; 0 = no cap
```

Seats and self-proposed changes cannot edit these keys. Links point into your own tree: a tool that writes
inside a linked package changes your copy. If tickets change dependencies, set `worktree.setup` to your
install command.

With `trees: checkpoint` (or **Work without git** in Settings → Department) the folder does not have to be a
git repository: tickets work in byte-exact copies made from the folder as it is, following its `.gitignore`
files. Each copy uses disk space, up to 2 GB per project while tickets are open. It is slower than git on very
large folders, which is why it is not the default. Tickets that are already open keep the kind they started with.

What the Department learns follows your files. Facts the Librarian files about the code are closed when the
change behind them is reverted or you restore an older checkpoint, and reopened if you go forward again.
Lessons stay. With **Reuse verified work** on (`knoxchat.org.recipeReplay`, off by default), a ticket that repeats
a request word for word starts from the bytes that were verified before; review, QA, security, and the merge
queue still run.

Each head of a change is kept as a **round**. The ticket's **History** shows every round with its check and
reviews, the landing, and the difference between rounds. A reviewer sees what moved since the last review,
and a lost checkout gets its last round back. An L2 or L3 ticket that stays red twice is started over once
from a clean checkout, on the same budget. `Knox: Why Is This Here?` shows the Department's history of the
open file. `Knox: Undo Department Epic` takes everything an epic landed off your files and keeps your later
edits; if it cannot, it changes nothing.

One window drives a folder's Department at a time. If Knox stops in the middle of a run,
`Knox: Continue Department Work`, or **Continue work** in the Department view, picks it up. An interrupted land
or revert is settled first, from the files on disk.

### Design review (L3)

An L3 ticket gets a design before any code. The tech lead who owns its paths writes an RFC (problem,
options, recommendation, interfaces). An architect who did not write it approves it or asks for changes;
a rejected RFC goes back to its author with the findings, at most twice per run. An approved RFC gets an
ADR number and waits in your inbox. When you approve it there, the Department picks the epic up again
and the ticket goes to an engineer. Until then nothing in that ticket is built.

### QA

QA runs your test command on the exact diff the tech lead approved. A red run, a bug fix without a new
test, or a QA rejection with reasons sends the change back to its author. A QA "pass" never turns a red
run green.

### Security review and the dependency gate

A change goes to the Security Officer after QA when the ticket is L3, when it touches a security path
(auth, sandbox, command guard, tool or network policy, permissions, secrets, hooks, CI, dependency
manifests and lockfiles, or your `riskyPaths`), or when one of its added lines holds a secret, a new
dependency, process execution, `eval`, or a raw socket. These are rules, not a model.

Code decides what the review means. Any critical or high finding blocks the merge, whatever verdict the
seat gave, and the change goes back to its author with the findings. Fix tickets for issues outside the
change land in the backlog. When a dependency is added or upgraded, the review also gets:

- its license, read from files already on disk (`node_modules`, the cargo registry), judged against the
  allow and deny lists. A denied license blocks. A license that cannot be read is a finding to confirm,
  never "allowed".
- `cargo audit --no-fetch` (local advisory DB), and `npm audit` only when you opt in. A critical or high
  advisory blocks. A tool that is missing or did not run means "not audited", never clean.

The most specific `owns` glob decides who reviews a path. When a team has no lead, the seat that last
landed a green change in that file or directory reviews it instead.

### Role charters

A charter is a markdown file with frontmatter, a superset of a custom agent file:

```markdown
---
name: backend-lead
description: Owns the server
role: tech-lead                  # one of the 13 roles
tier: top                        # low | mid | top
authority: [pr.approve, pr.request_changes]
outputSchema: review
budgetDefault: { tokens: 60000, maxSteps: 16 }
---
You are the backend tech lead...
```

A charter can only narrow. Each role has a fixed ceiling of org actions in code: an override cannot give
an engineer `land` or a reviewer write access, and the dropped claims show as warnings. Read-only roles
(head of engineering, product manager, engineering manager, tech lead, security, scout, librarian)
always run read-only. QA can write only test files and the tech writer only docs. Every write must
also fall inside the ticket's scope and worktree.

A charter can also say `status: candidate`. A candidate is never staffed. It gets no tickets and no
reviews, and if org.yaml names it as a team lead, that team has no lead (with a warning) until it is
promoted.

### How the org changes itself (always through your inbox)

The Department never changes its own structure. After an epic closes, code reads the record and may file
a proposal for you:

- **Reorg.** A directory where one team wrote most of the landed changes, but another team (or nobody)
  owns it, moves to that team. A team whose tickets wait much longer for review than the rest gets a
  second reviewer. The proposal is the edited `org.yaml` with its diff. It is applied only if `org.yaml`
  has not changed since, the new org is valid, and it removes no risky path, changes no dependency
  policy, and changes no seat's role. A proposal you decline is not filed again.
- **Hiring.** When the same kind of change keeps failing (review findings, red QA, bounces, or incidents
  on SQL migrations, Kconfig, build scripts, CI, auth, unsafe Rust, or UI, on at least three tickets in
  two epics), code drafts a specialist reviewer charter that quotes those findings. If you approve, it is
  written as a candidate. `npm run bench:candidate` (from `extensions/knox`, with `KNOX_ORG_WORKSPACE`
  and `KNOX_ORG_CANDIDATE` set) runs the bench with and without it. If it does no worse, a promotion
  waits in your inbox. Approving it adds the specialist's team, which owns those paths, and marks the
  charter active.

### Sharing an org

`Knox: Export Team Bundle` can sign the bundle with a key kept on your machine
(`~/.knoxcoder/org/bundle-key.pem`). `Knox: Import Team Bundle` shows who signed a bundle (a key id),
that nobody did, or that its files were changed after signing, before it writes anything. Every
Department charter in an imported bundle lands as a candidate, whoever signed it. Promote it the same
way as a hire.

Verified recipes can travel too. If the project has recipes that replayed cleanly at least three times
and were never reverted, the export offers to include them as `skills/<name>/SKILL.md`. These are step
lists: paths and commands, redacted, never file contents. A skill already in the checkout with the same
name is kept instead.

### A goal for the quarter (roadmap)

`Knox: Set Department Goal` takes a goal, a period in weeks, and an optional token cap. The Head of
Engineering drafts a roadmap: milestones, each with the epics that deliver it, in dependency order.
Nothing runs until you adopt it in the inbox. After that, while the editor is open and the Department is
idle, a tick every 15 minutes works the roadmap. It continues started epics that can move, or starts the
next item once the items it depends on are done. It starts one item at a time, nothing after the period
ends, and nothing while you have paused the Department. Once a week you get a report memo: what shipped,
progress, and spend against the cap. When the cap is reached, one budget decision asks whether to raise
it.

### People in seats

A seat in org.yaml can be held by a person: `{ id: ui-lead, charter: tech-lead, team: ui, holder:
human, slaHours: 8 }`. When the review rule picks that seat, no model reviews the change. The ticket
waits in review, the inbox shows a review item with the seat's SLA as its deadline, and you review as
that seat from the inbox. The same rules apply as for an agent reviewer: only the seat the rule picked,
never the author, and bound to the diff you saw. Past the SLA, a reminder memo goes to the seat, at most
once per SLA period. The `ReviewRequested` hook (match: the seat id) can forward requests and reminders
to chat or email. People hold review seats only. They are never staffed as engineers.

### Pull requests on GitHub (git-hosted mode)

With `knoxchat.org.gitHosted` on, every change head that passed review gets one push decision in the
inbox. Approving it pushes only that change's patch, committed on a branch made from the remote's base
branch, so your uncommitted local work never leaves the machine. Then it opens or updates the pull request
with `gh` and comments the local reviews and QA results. A new head asks again, and a declined head is not
asked again. Turning the setting off refuses pushes that are already proposed. The local merge queue still
decides what lands. GitHub reviews are not read back.

### Building from a PRD

`Knox: Build from PRD` takes a Markdown PRD: a `# Title`, a Requirements (or Features, Scope) list, and
optionally Interfaces, Non-goals, and Success criteria. Requirements are numbered `R1`, `R2`, and so on.
Every ticket must cite the requirements it delivers. If the plan misses one, the PM gets one more round,
and anything still uncovered is reported, never dropped silently. A ticket that touches a listed interface
gets an RFC first, and the approved RFC lands interface stubs before the rest. The run ends with a
`Spec:` memo that traces each requirement to its tickets, RFCs, contracts, tests, docs, and the release
proposal.

### Several repos

In a multi-root workspace the first folder is the primary repo: the Department's state, org.yaml, and
board live there. Every other folder is a repo the org spans, named after the folder. Tickets name their
repo, and each repo has its own worktrees, verify command, and merge queue. A contract ticket lands in the
repo that provides the interface, and tickets in other repos wait for it and get the landed contract as
input. Tickets the PM marks to land together (`landWith`) are checked on every repo first, then landed in
order. If one still fails, the ones already landed are undone, an incident records it, and a redo ticket
takes their place. Ownership globs apply in every repo.
