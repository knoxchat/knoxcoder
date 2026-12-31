---
name: rscode-team
description: Coordinate an RSCode team for a batch of GitHub issues, a multi-unit change, independent reviews by multiple models, a security-sensitive change, named roles, or resuming team work. Use for a GitHub search, a list of issue numbers, or an explicit team request.
---

# RSCode Team

Read [AGENTS.md](../../../AGENTS.md). Lead the work in this thread as the [director](../../profiles/director.md). If you are an assigned worker, follow only your brief and profile and report to the director.

## Select the Outcome

Preserve the owner's scope, excluded actions, model choices and stopping point. Read the director's dispatch rules and follow the matching workflow once. If a delegated model becomes unavailable, use the director's [model fallback](../../profiles/director.md#model-fallback) rules.

| Request | Action |
|---|---|
| Issue numbers, an issue search URL or a GitHub query | Use [batch](../../workflows/batch.md). A bare selection means a read-only plan. Keep the original filters, including item type. |
| Plan, split, estimate or investigate a change | Use [plan](../../workflows/plan.md). Return dependencies, ownership and proposed checks. For an uplift also use [vscode-uplift](../vscode-uplift/SKILL.md). |
| Fix, port, optimize or implement | Use [implementation](../../workflows/implement.md) for each ready assignment. For a batch, let the batch workflow schedule the assignments. |
| Review, audit, test or check security | Use [review](../../workflows/review.md). For independent opinions on a diff, design or instructions give each requested model the same question and version. Report which models completed, which findings hold and where they disagree. Apply fixes only when requested. |
| Status or continuation | Use [resume](../../workflows/resume.md). Keep the original selection and permissions. Status alone ends with a report. |

If no target is given, use the unambiguous active task or ask for the missing target. A bare PR filter selects PRs for inspection. Resolve any conflict between the requested item type and the filter before assigning work.

## Delivery

For local fixes stop after verification. Open PRs only when requested, using the [project PR skill](../pr/SKILL.md). When the owner asks for green CI, follow each reviewed head through its checks and report unresolved failures. Keep merging separate from PR creation. Return one report accounting for every item, including existing work and blockers.
