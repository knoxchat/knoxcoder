---
name: port-crew
description: Brief and land worker sessions on the port. Use when starting a session or subagent on a port task in its own worktree, or when merging a worker's branch into main.
---

# Port crew

The director assigns each isolated worker its own worktree and branch. Use the briefing section for separate PRs. Use the landing section only when the owner requests landing.

## Brief a worker

A brief is the task, then the contract.

The task names each ledger row with the `rg` command that finds it (`rg -n '^\| workbench/contrib/scm ' port/ledger/units`), each gap by its words in the gaps cell and its `path:line`, the upstream files it follows, and the check that proves it (a `port/tools/checks/cargo-test` filter, a ui-pair fixture). Name the files another worker owns.

Then the contract, verbatim with the placeholders filled. If the runner assigns the worktree at launch, replace the path and branch with instructions to confirm them using `git rev-parse --show-toplevel` and `git branch --show-current` before editing. Refer to other worktrees by branch, without disclosing local paths.

```
Read AGENTS.md first and follow it. Work only in this worktree (<path>, branch <branch>). Other sessions work in <worktrees>: leave those checkouts alone and keep your diff to the files this task needs, so the merges stay clean. Commit in small commits; do not push, merge or open a PR. A closed gap leaves its ledger cell and the row's status changes in the commit that closes it; `bun port/tools/ledger/ledger-check.ts` passes. Done when every gap named above is closed with its check passing, or written back to its ledger cell with why it stays open. Final answer: per gap, closed with the command and its real result, or open and why; then the branch and its commits.
```

Done when every gap in the brief has its check and the contract has no placeholder left. Require the worker to return the base, branch, tip SHA and clean or dirty status before independent review.

## Land a worker's branch

1. Start a fresh worktree at the main branch and rebase the worker's commits onto it.
2. Resolve conflicts. `docs/coverage.md`'s coverage block is generated: take either side, then `bun port/tools/ledger/readme-coverage.ts`. A ledger row both sides changed keeps only the gaps neither side closed, with the status those gaps allow.
3. Run `bun port/tools/ledger/ledger-check.ts`, `bun test port/tools`, `port/tools/checks/cargo-test -p app` and `port/tools/checks/cargo-test -p exthost`, where AGENTS.md says tests run.
4. Push to main only when the owner asked for it. Clean up only the director's own temporary landing worktree after confirming the commits are retained and the checkout is clean. Leave worker worktrees to their owning sessions or runner.

Done when the checks pass and the branch is on main, or the report names the check that fails.
