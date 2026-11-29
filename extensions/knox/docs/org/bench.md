<!-- Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License. -->

# Department bench

The bench measures whether the Department is worth its overhead. It runs ten epics, each a
different path through the org, and scores the record with code. A model never scores the bench.

| # | Epic | Level | What it exercises |
| --- | --- | --- | --- |
| 1 | feature | L1 | One ticket, clean path |
| 2 | bug with repro | L1 | A seeded bug that review must catch |
| 3 | refactor across modules | L2 | Two tickets in dependency order, PM acceptance |
| 4 | dependency bump | L3 | RFC, architect and CEO approval, security review with license evidence |
| 5 | flaky test | L1 | A seeded "add retries" fix that QA must reject |
| 6 | security-sensitive change | L3 | RFC and CEO approval, a seeded timing leak that Security must block |
| 7 | docs | L1 | A docs ticket with no product code |
| 8 | Rust borrow fix | L1 | `rust` preset (rust-reviewer as tech lead), a bug fix that needs a test |
| 9 | kernel Kconfig change | L3 | `systems` preset, Kconfig is a risky path |
| 10 | conflicting parallel work | L1 | Two lanes at once and a user edit, so one conflict, one bounce, one redo |

The specs are in `src/core/eval/org/benchEpics.ts`. Each one has a test suite written as a check over
the files. Seeded bugs pass that suite on purpose, so only review, QA, or Security can catch them.

## Metrics

From `org/benchMetrics.ts`, over the org record:

- **Landed green**: the ticket landed and no incident names it as the cause.
- **Reopen**: the ticket landed, then went back to work.
- **Seeded-bug catch**: a seeded bug counts once a change-request head adds it. It is caught if the
  landed patch does not add it.
- **SoD violations** (must be 0): an approval by the author or assignee, a land by a seat other than
  Release, or an RFC approved by its author.
- **Tokens, cost, wall time** come from the ledger and the event log.
- **CEO interrupts**: decision requests that block one of the epic's tickets. Approving an L3 RFC in
  the inbox is the expected CEO action and does not count as an interrupt.

## Scripted run (CI)

`npx vitest run --config src/core/vitest.config.ts src/core/eval/org/bench.test.ts`, from `extensions/knox`.
A scripted model answers each seat from what it is shown, so the run is deterministic. Every epic must
land green with zero SoD violations, and every seeded bug must be caught. Set `KNOX_ORG_BENCH_OUT=<file>`
to write the table below.

| Run | Epics | Landed green | Reopen | Seeded-bug catch | SoD violations | Tokens / epic | Cost / epic | Wall (median) | CEO interrupts / epic |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Scripted (CI) | 10 | 100% | 0% | 100% | 0 | 5334 | $0.0000 | 103 s | 0 |

Tokens are the scripted model's estimates. Wall time is a synthetic clock (one second per store
write), so it shows how much each epic does, not how long it takes. Neither number says anything about
a real model.

## Live run (manual)

Sign in to Knox in the editor, then from `extensions/knox`:

```
npm run test:live:org                       # every epic
KNOX_ORG_LIVE_EPICS=feature,bug npm run test:live:org
KNOX_LIVE_MODEL=<model> npm run test:live:org
```

Each epic runs twice on the same model. One run goes through the Department, with every seat on the live
model and the CEO doing nothing except approving L3 RFCs from the inbox. The other is today's single
agent with the same task text. Code judges both on the final tree: the epic's suite must pass and every
file the epic has to change must have changed. Results go to `src/core/eval/results/org-live-<model>.json`
and a `.md` table to paste below.

The gate (P6b "Done when"): on L2 and L3 epics, the Department's done rate and seeded-bug catch rate
are at least the single agent's, at no more than its cost, with zero SoD violations. L0 requests run
today's single turn in both modes, so the L0 latency gate holds by construction.

No live run has been published yet.
