# Work Through a Set of Issues

## Establish Scope

1. Read the owner's goal, repository, numbers and decoded filter. Distinguish issues from PRs using both the URL and the query. If the owner asks for issues and links to PRs, report the mismatch and ask which set to use before assigning changes. A PR review stays in [review](review.md). Never silently replace a filter or expand an empty set.
2. Follow the [issue tracker](../../docs/agents/issue-tracker.md). Page through the search, deduplicate by repository and number, and record the query, snapshot time and IDs in the thread. Check the count. If results are truncated, split the search into disjoint ranges and reconcile them, or report the missing coverage. Keep the initial set fixed unless asked to refresh.
3. For each issue check its state, reproduction, comments, [triage labels](../../docs/agents/triage-labels.md), blockers and ledger entries. Check assignments, branch names and linked PRs for existing work. Record a reason for each deferred issue, including missing decisions and dependency cycles. For an active PR record its link and remaining scope. Avoid duplicate work. Leave issues unchanged unless requested.

## Schedule and Verify

[Plan](plan.md) by behavior and writable files. Map every issue to a check, even when one fix covers duplicates. For planning alone stop with the table. Otherwise maintain it in the thread.

| Issue | Dependencies | Owner and paths | Branch and revision | Stage | Evidence or blocker | PR and CI | Next action |
|---|---|---|---|---|---|---|---|

1. Schedule ready assignments within capacity, leaving room for independent checks. Recheck claims, PRs and blockers before dispatch. Defer issues with open GitHub blockers until those blockers close, even when their PRs pass CI. Continue unrelated work.
2. [Implement](implement.md) each ready group, reusing its plan. For separate PRs give each independent fix its own isolated branch with its own ledger and generated changes. Serialize overlapping code edits. Release a shared file after acceptance if the next fix is independent. Check the interaction before claiming combined readiness. Keep actual dependents blocked or use a stack when authorized.
3. When PRs are requested, follow the [PR skill](../skills/pr/SKILL.md) for each reviewed branch. Keep branches separate unless integration was requested. Follow the runner's linking and watching rules. For requested CI follow-up, compare the live head with the reviewed commit. Route a regression to the writer, independently check the fix and update the same PR. Report infrastructure blockers and pending checks. A green run on a prior head cannot accept a newer change. Never infer merge permission.
4. Reconcile all original IDs against the requested outcome. Report completed, pending, blocked and already covered issues with evidence or the next action. Use [handoff](resume.md) when pausing.
